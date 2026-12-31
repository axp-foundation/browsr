//! `SocketPairAdapter` multiplexing `EngineAdapter` calls over framed Unix IPC.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};

use browsr_ipc::{
    FramedTransport, FramedWriter, HostToRenderer, MAX_IDB_OPS_PER_REPLY, MAX_LOCAL_STORAGE_WRITES,
    MAX_SUBRESOURCE_CHUNK_BYTES, RendererToHost, WireObservation, WireRealtimeCommand,
    WireRealtimeEvent, WireRequest,
};
use browsr_net::{CookieJar, NetworkClient, PartitionedStorage};
use tokio::sync::{Mutex, oneshot};

use super::document_fetch::{DocumentHeaders, fetch_document_request};
use super::net_bridge::{
    OriginTuple, build_network_client_with_options, check_same_origin_post, parse_origin,
    require_network_client, should_fetch_url,
};
pub use super::wire_codec::serve_renderer_loop;
use super::wire_codec::{
    check_subresource_ack_with_idb, expect_navigated, map_ipc, run_mux_reader,
};
use crate::adapter::NavigatedState;
use crate::cache::ObservationCache;
use crate::error::HostError;
use crate::held_commands::{HeldCommands, PageCommands};
use crate::media_file::MediaNetwork;
use crate::media_player::{MediaPage, MediaRequest, is_media_command};
use crate::spawn::ChildRendererConfig;
use crate::validity::NodeValidityTable;
use crate::window_context::WindowContexts;

#[derive(Debug, Default)]
pub(super) struct PendingState {
    pub(super) closed: Option<String>,
    pub(super) waiters: HashMap<u64, oneshot::Sender<Result<RendererToHost, HostError>>>,
}

struct PendingGuard {
    pending: Arc<Mutex<PendingState>>,
    request_id: u64,
    armed: bool,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(mut pending) = self.pending.try_lock() {
            pending.waiters.remove(&self.request_id);
        } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let pending = Arc::clone(&self.pending);
            let request_id = self.request_id;
            handle.spawn(async move {
                pending.lock().await.waiters.remove(&request_id);
            });
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct FrameMeta {
    pub(super) tab_id: u64,
    pub(super) origin_id: u64,
    pub(super) document_epoch: u64,
    pub(super) url: String,
    pub(super) origin: Option<OriginTuple>,
    pub(super) committed_origins: std::collections::HashSet<String>,
    /// URL of the top-level page for a child frame in its own process.
    pub(super) top_url: Option<String>,
}

#[derive(Debug, Default)]
pub(super) struct AdapterState {
    pub(super) frames: HashMap<u64, FrameMeta>,
    /// Iframes of other processes that take part in the input of a document.
    pub(super) child_inputs: HashMap<u64, super::input::ChildInput>,
    validity: NodeValidityTable,
    pub(super) cache: ObservationCache,
}

pub(super) const LOCAL_STORAGE_KEY: &str = "__axp_local_storage_v1";

/// Host-side `EngineAdapter` backed by a connected `FramedTransport` `socketpair`.
#[derive(Clone)]
pub struct SocketPairAdapter {
    next_request_id: Arc<AtomicU64>,
    pub(super) next_stream_id: Arc<AtomicU64>,
    pub(super) subresource_errors: Arc<AtomicU64>,
    pub(super) storage_errors: Arc<AtomicU64>,
    pub(super) last_http_status: Arc<AtomicU16>,
    pub(super) bench_mode: Arc<AtomicBool>,
    writer: Arc<Mutex<FramedWriter>>,
    pending: Arc<Mutex<PendingState>>,
    pub(super) state: Arc<Mutex<AdapterState>>,
    pub(super) net_client: Result<NetworkClient, String>,
    pub(super) cookie_jar: Option<Arc<std::sync::Mutex<CookieJar>>>,
    pub(super) fetch_https: bool,
    pub(super) profile_id: String,
    pub(super) web_storage: Option<Arc<PartitionedStorage>>,
    /// Launch config for media processes. `None` when the renderer is not a child process.
    media_child: Option<ChildRendererConfig>,
    /// Commands of turns that ran before the live loop knew the page.
    held_commands: HeldCommands,
    /// Opener and opener policy of each tab, when no [`crate::MultiProcessEngine`] keeps them.
    pub(super) windows: Arc<std::sync::Mutex<WindowContexts>>,
    pub(crate) oopif_bridge: Option<Arc<crate::oopif_bridge::OopifProcessPoolBridge>>,
    pub(super) in_flight_fetches:
        Arc<std::sync::Mutex<HashMap<(u64, u64), tokio::task::AbortHandle>>>,
    pub(super) frame_fetch_limiters:
        Arc<std::sync::Mutex<HashMap<u64, super::url_util::TabFetchLimiter>>>,
}

impl SocketPairAdapter {
    /// Construct a fail-closed `SocketPairAdapter` with the default `PublicOnly` `NetworkClient`.
    ///
    /// Fetches both `http://` and `https://` document URLs through the strict SSRF-filtered client.
    #[must_use]
    pub fn new(transport: FramedTransport) -> Self {
        let jar = Arc::new(std::sync::Mutex::new(CookieJar::new()));
        let client = build_network_client_with_options(false, None, false, Arc::clone(&jar));
        Self::build_with_net_client(transport, client, Some(jar), true)
    }

    /// Construct a `SocketPairAdapter` allowing loopback HTTP for local fixtures and tests.
    ///
    /// Fetches `http://` document URLs through an `AllowLoopback` client and passes `html: None`
    /// for `https://` URLs so synthetic test domains do not trigger DNS lookups.
    #[must_use]
    pub fn for_loopback(transport: FramedTransport) -> Self {
        let jar = Arc::new(std::sync::Mutex::new(CookieJar::new()));
        let client = build_network_client_with_options(true, None, false, Arc::clone(&jar));
        Self::build_with_net_client(transport, client, Some(jar), false)
    }

    /// Construct a `SocketPairAdapter` with an explicit caller-supplied `NetworkClient`.
    ///
    /// Fetches both `http://` and `https://` document URLs through `net_client`.
    #[must_use]
    pub fn with_network_client(transport: FramedTransport, net_client: NetworkClient) -> Self {
        Self::build_with_net_client(transport, Ok(net_client), None, true)
    }

    /// Construct a `SocketPairAdapter` sharing a caller-owned `CookieJar`.
    #[must_use]
    pub fn with_cookie_jar(
        transport: FramedTransport,
        allow_loopback: bool,
        cookie_jar: Arc<std::sync::Mutex<CookieJar>>,
    ) -> Self {
        Self::with_cookie_jar_and_options(transport, allow_loopback, cookie_jar, None, false)
    }

    /// Construct a `SocketPairAdapter` sharing a `CookieJar` with explicit proxy and browser-header options.
    #[must_use]
    pub fn with_cookie_jar_and_options(
        transport: FramedTransport,
        allow_loopback: bool,
        cookie_jar: Arc<std::sync::Mutex<CookieJar>>,
        proxy_url: Option<&str>,
        browser_headers: bool,
    ) -> Self {
        let client = build_network_client_with_options(
            allow_loopback,
            proxy_url,
            browser_headers,
            Arc::clone(&cookie_jar),
        );
        Self::build_with_net_client(transport, client, Some(cookie_jar), true)
    }

    /// Set the ephemeral profile ID used for cookie partitioning when no persistent
    /// `CookieJar` profile is attached.
    #[must_use]
    pub fn with_profile_id(mut self, profile_id: impl Into<String>) -> Self {
        self.profile_id = profile_id.into();
        self
    }

    /// Let pages play media in processes started like the renderer itself.
    #[must_use]
    pub(crate) fn with_media_child(mut self, config: ChildRendererConfig) -> Self {
        self.media_child = Some(config);
        self
    }

    /// Number that differs between renderers that are alive at the same time.
    pub(crate) fn renderer_key(&self) -> usize {
        Arc::as_ptr(&self.pending).addr()
    }

    /// Return `true` while `frame_id` still shows the document `document_epoch`.
    pub(crate) async fn has_document(&self, frame_id: u64, document_epoch: u64) -> bool {
        self.pending.lock().await.closed.is_none()
            && self
                .state
                .lock()
                .await
                .frames
                .get(&frame_id)
                .is_some_and(|frame| frame.document_epoch == document_epoch)
    }

    /// Keep commands of a turn that ran outside the live loop for the next turn of `frame_id`.
    pub(super) async fn hold_commands(&self, frame_id: u64, commands: PageCommands) {
        if let Some(epoch) = self.document_epoch(frame_id).await {
            self.held_commands.hold(frame_id, epoch, commands);
        }
    }

    /// Put waiting commands of `frame_id` before those of this turn.
    pub(super) async fn release_commands(&self, frame_id: u64, next: &mut PageCommands) {
        if let Some(epoch) = self.document_epoch(frame_id).await {
            self.held_commands.release_into(frame_id, epoch, next);
        }
    }

    async fn document_epoch(&self, frame_id: u64) -> Option<u64> {
        let state = self.state.lock().await;
        state
            .frames
            .get(&frame_id)
            .map(|frame| frame.document_epoch)
    }

    /// Move the media commands of `frame_id` out of `commands`.
    pub(super) async fn take_media_requests(
        &self,
        frame_id: u64,
        commands: &mut Vec<WireRealtimeCommand>,
    ) -> Vec<MediaRequest> {
        let media: Vec<_> = commands
            .extract_if(.., |command| is_media_command(command))
            .collect();
        if media.is_empty() {
            return Vec::new();
        }
        let state = self.state.lock().await;
        let Some(frame) = state.frames.get(&frame_id) else {
            return Vec::new();
        };
        let network = self.net_client.as_ref().ok().map(|client| MediaNetwork {
            client: client.clone(),
            cookie_context: (
                super::net_bridge::active_profile(client, &self.profile_id),
                frame
                    .origin
                    .as_ref()
                    .map_or_else(|| "default".to_owned(), super::url_util::format_origin),
            ),
        });
        let page = MediaPage {
            adapter: self.clone(),
            frame_id,
            document_epoch: frame.document_epoch,
            network,
            child: self.media_child.clone(),
        };
        vec![MediaRequest::new(page, media)]
    }

    /// Attach a persistent [`PartitionedStorage`] store for per-origin `localStorage`.
    #[must_use]
    pub fn with_web_storage(mut self, storage: Arc<PartitionedStorage>) -> Self {
        self.web_storage = Some(storage);
        self
    }

    /// Attach an offline [`browsr_net::HarReplayStore`] to this adapter's network client.
    #[cfg(feature = "site-replay")]
    #[must_use]
    pub fn with_har_replay(mut self, store: Arc<browsr_net::HarReplayStore>) -> Self {
        if let Ok(client) = self.net_client {
            self.net_client = Ok(client.with_har_replay(store));
        }
        self
    }

    /// Override the default `User-Agent` header on this adapter's network client.
    #[cfg(feature = "site-replay")]
    #[must_use]
    pub fn with_user_agent(mut self, user_agent: impl Into<String>) -> Self {
        if let Ok(client) = self.net_client {
            self.net_client = Ok(client.with_user_agent(user_agent));
        }
        self
    }

    fn build_with_net_client(
        transport: FramedTransport,
        net_client: Result<NetworkClient, String>,
        cookie_jar: Option<Arc<std::sync::Mutex<CookieJar>>>,
        fetch_https: bool,
    ) -> Self {
        let (reader, writer) = transport.into_split();
        let pending: Arc<Mutex<PendingState>> = Arc::new(Mutex::new(PendingState::default()));
        let pending_bg = Arc::clone(&pending);
        tokio::spawn(async move {
            run_mux_reader(reader, pending_bg).await;
        });
        Self {
            next_request_id: Arc::new(AtomicU64::new(1)),
            next_stream_id: Arc::new(AtomicU64::new(1)),
            subresource_errors: Arc::new(AtomicU64::new(0)),
            storage_errors: Arc::new(AtomicU64::new(0)),
            last_http_status: Arc::new(AtomicU16::new(0)),
            bench_mode: Arc::new(AtomicBool::new(false)),
            writer: Arc::new(Mutex::new(writer)),
            pending,
            state: Arc::new(Mutex::new(AdapterState::default())),
            net_client,
            cookie_jar,
            fetch_https,
            profile_id: "default".to_owned(),
            web_storage: None,
            media_child: None,
            held_commands: HeldCommands::default(),
            windows: Arc::default(),
            oopif_bridge: None,
            in_flight_fetches: Arc::new(std::sync::Mutex::new(HashMap::new())),
            frame_fetch_limiters: Arc::new(std::sync::Mutex::new(HashMap::new())),
        }
    }

    /// Perform the host handshake and return a fail-closed `PublicOnly` `SocketPairAdapter`.
    pub async fn connect(
        mut transport: FramedTransport,
        build_id: &str,
    ) -> Result<Self, HostError> {
        transport.handshake_host(build_id).await.map_err(map_ipc)?;
        Ok(Self::new(transport))
    }

    /// Perform the host handshake and return a loopback-enabled `SocketPairAdapter` for tests.
    pub async fn connect_loopback(
        mut transport: FramedTransport,
        build_id: &str,
    ) -> Result<Self, HostError> {
        transport.handshake_host(build_id).await.map_err(map_ipc)?;
        Ok(Self::for_loopback(transport))
    }

    /// Perform the host handshake and return a `SocketPairAdapter` sharing `cookie_jar`.
    pub async fn connect_with_cookie_jar(
        mut transport: FramedTransport,
        build_id: &str,
        allow_loopback: bool,
        cookie_jar: Arc<std::sync::Mutex<CookieJar>>,
    ) -> Result<Self, HostError> {
        transport.handshake_host(build_id).await.map_err(map_ipc)?;
        Ok(Self::with_cookie_jar(transport, allow_loopback, cookie_jar))
    }

    /// Perform the host handshake and return a `SocketPairAdapter` sharing `cookie_jar`
    /// with explicit proxy and browser-header options.
    pub async fn connect_with_cookie_jar_and_options(
        mut transport: FramedTransport,
        build_id: &str,
        allow_loopback: bool,
        cookie_jar: Arc<std::sync::Mutex<CookieJar>>,
        proxy_url: Option<&str>,
        browser_headers: bool,
    ) -> Result<Self, HostError> {
        transport.handshake_host(build_id).await.map_err(map_ipc)?;
        Ok(Self::with_cookie_jar_and_options(
            transport,
            allow_loopback,
            cookie_jar,
            proxy_url,
            browser_headers,
        ))
    }

    /// Wrap an already-handshaked Unix stream in non-blocking mode and start the mux reader.
    #[cfg(unix)]
    pub fn from_stream(stream: std::os::unix::net::UnixStream) -> Result<Self, HostError> {
        stream
            .set_nonblocking(true)
            .map_err(|err| HostError::Ipc(err.to_string()))?;
        let tokio_stream = tokio::net::UnixStream::from_std(stream)
            .map_err(|err| HostError::Ipc(err.to_string()))?;
        Ok(Self::new(FramedTransport::new(tokio_stream)))
    }

    /// Register expected frame identity metadata before observing a pre-existing frame.
    pub async fn register_frame(
        &self,
        tab_id: u64,
        frame_id: u64,
        origin_id: u64,
        document_epoch: u64,
    ) {
        let mut state = self.state.lock().await;
        state.frames.insert(
            frame_id,
            FrameMeta {
                tab_id,
                origin_id,
                document_epoch,
                url: String::new(),
                origin: None,
                committed_origins: HashSet::new(),
                top_url: None,
            },
        );
    }

    /// Return the number of live entries stored in the host `NodeValidityTable` for `frame_id`.
    pub async fn validity_len(&self, frame_id: u64) -> usize {
        self.state.lock().await.validity.frame_len(frame_id)
    }

    /// Return the number of subresource fetch or IPC push attempts that failed.
    #[must_use]
    pub fn subresource_error_count(&self) -> u64 {
        self.subresource_errors.load(Ordering::Relaxed)
    }

    /// Return the number of `localStorage` persistence or deserialization errors encountered.
    #[must_use]
    pub fn storage_error_count(&self) -> u64 {
        self.storage_errors.load(Ordering::Relaxed)
    }

    /// Return the HTTP status code of the most recent document fetch, if any.
    #[must_use]
    pub fn last_http_status(&self) -> Option<u16> {
        let status = self.last_http_status.load(Ordering::Relaxed);
        (status != 0).then_some(status)
    }

    /// Push a host-fetched subresource response over the live IPC transport in bounded chunks.
    pub async fn push_subresource(
        &self,
        stream_id: u64,
        url: &str,
        content_type: &str,
        bytes: &[u8],
    ) -> Result<(), HostError> {
        let headers = vec![
            ("x-axp-url".to_owned(), url.to_owned()),
            ("content-type".to_owned(), content_type.to_owned()),
        ];
        let _ = self
            .push_subresource_with_headers(stream_id, 200, headers, bytes)
            .await?;
        Ok(())
    }

    pub(super) async fn frame_url(&self, frame_id: u64) -> Option<String> {
        self.state
            .lock()
            .await
            .frames
            .get(&frame_id)
            .map(|m| m.url.clone())
    }

    pub(super) async fn push_subresource_with_headers(
        &self,
        stream_id: u64,
        status: u16,
        headers: Vec<(String, String)>,
        bytes: &[u8],
    ) -> Result<super::wire_codec::SubresourceWrites, HostError> {
        let reply = self
            .call(HostToRenderer::SubresourceHeaders {
                stream_id,
                status,
                headers,
                total_len: Some(bytes.len() as u64),
            })
            .await?;
        let (hdr_credits, mut writes, mut child_writes, mut idb_ops) =
            check_subresource_ack_with_idb(reply, stream_id)?;
        writes.truncate(MAX_LOCAL_STORAGE_WRITES);
        child_writes.truncate(MAX_LOCAL_STORAGE_WRITES);
        idb_ops.truncate(MAX_IDB_OPS_PER_REPLY);

        let mut remaining_credits = hdr_credits;
        let chunks: Vec<&[u8]> = if bytes.is_empty() {
            vec![&[]]
        } else {
            bytes.chunks(MAX_SUBRESOURCE_CHUNK_BYTES).collect()
        };
        let last_idx = chunks.len().saturating_sub(1);
        for (idx, chunk) in chunks.into_iter().enumerate() {
            if remaining_credits == 0 {
                return Err(HostError::Ipc(
                    "renderer granted zero subresource credits".to_owned(),
                ));
            }
            remaining_credits -= 1;
            let seq = u32::try_from(idx)
                .map_err(|_| HostError::InvalidParams("subresource chunk index overflow".into()))?;
            let reply = self
                .call(HostToRenderer::SubresourceChunk {
                    stream_id,
                    seq,
                    bytes: chunk.to_vec(),
                    eof: idx == last_idx,
                })
                .await?;
            let (chunk_credits, ack, child_ack, chunk_idb_ops) =
                check_subresource_ack_with_idb(reply, stream_id)?;
            remaining_credits = remaining_credits.saturating_add(chunk_credits);
            let cap = MAX_LOCAL_STORAGE_WRITES.saturating_sub(writes.len());
            writes.extend(ack.into_iter().take(cap));
            let child_cap = MAX_LOCAL_STORAGE_WRITES.saturating_sub(child_writes.len());
            child_writes.extend(child_ack.into_iter().take(child_cap));
            let idb_cap = MAX_IDB_OPS_PER_REPLY.saturating_sub(idb_ops.len());
            idb_ops.extend(chunk_idb_ops.into_iter().take(idb_cap));
        }
        Ok((writes, child_writes, idb_ops))
    }

    /// Deliver a host-managed realtime/WebSocket event into `frame_id`.
    pub async fn send_realtime_event(
        &self,
        frame_id: u64,
        event: WireRealtimeEvent,
    ) -> Result<(), HostError> {
        let _ = self
            .call(HostToRenderer::RealtimeEvent { frame_id, event })
            .await?;
        Ok(())
    }

    pub(super) async fn fetch_html_for(
        &self,
        request: &browsr_ipc::WireNavigation,
    ) -> Result<(String, Option<String>, DocumentHeaders), HostError> {
        let url = request.url.as_str();
        if !url.eq_ignore_ascii_case("about:blank")
            && !super::url_util::is_internal_browsr_url(url)
            && !super::url_util::is_data_html_url(url)
            && !should_fetch_url(url, self.fetch_https)
        {
            self.last_http_status.store(0, Ordering::Relaxed);
            return Ok((url.to_owned(), None, DocumentHeaders::default()));
        }
        let client = require_network_client(&self.net_client)?;
        let Some(doc) =
            fetch_document_request(client, request, self.fetch_https, &self.profile_id).await?
        else {
            self.last_http_status.store(0, Ordering::Relaxed);
            return Ok((url.to_owned(), None, DocumentHeaders::default()));
        };
        self.last_http_status.store(doc.status, Ordering::Relaxed);
        let final_url = if doc.final_url.is_empty() {
            url.to_owned()
        } else {
            doc.final_url
        };
        Ok((final_url, Some(doc.html), doc.headers))
    }

    pub(super) async fn call(&self, command: HostToRenderer) -> Result<RendererToHost, HostError> {
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.pending.lock().await;
            if pending.closed.is_some() {
                return Err(HostError::TransportClosed);
            }
            pending.waiters.insert(request_id, tx);
        }
        let mut guard = PendingGuard {
            pending: Arc::clone(&self.pending),
            request_id,
            armed: true,
        };

        let request = WireRequest {
            request_id,
            command,
        };
        if let Err(err) = self.writer.lock().await.send_request(&request).await {
            self.pending.lock().await.waiters.remove(&request_id);
            guard.armed = false;
            return Err(map_ipc(err));
        }
        let result = rx.await;
        guard.armed = false;
        result.map_err(|_| HostError::TransportClosed)?
    }

    pub(super) async fn cleanup_tab(&self, tab_id: u64) {
        let removed = self.forget_tab_frames(tab_id).await;
        if let Some(bridge) = self.oopif_bridge.as_ref() {
            for frame_id in removed {
                bridge.release_root_frame(tab_id, frame_id).await;
            }
        }
    }

    /// Drop the host records of `frame_id` and cancel its fetches.
    pub(super) async fn forget_frame(&self, frame_id: u64) {
        self.cancel_all_fetches_sync(frame_id);
        let mut state = self.state.lock().await;
        state.frames.remove(&frame_id);
        state.child_inputs.remove(&frame_id);
        state.validity.remove_frame(frame_id);
    }

    /// Drop host records of all frames of `tab_id` and return the frame IDs.
    pub(super) async fn forget_tab_frames(&self, tab_id: u64) -> Vec<u64> {
        let mut state = self.state.lock().await;
        state.cache.invalidate_tab(tab_id);
        let removed: Vec<u64> = state
            .frames
            .iter()
            .filter_map(|(&fid, meta)| (meta.tab_id == tab_id).then_some(fid))
            .collect();
        for &fid in &removed {
            self.cancel_all_fetches_sync(fid);
            state.frames.remove(&fid);
            state.child_inputs.remove(&fid);
            state.validity.remove_frame(fid);
        }
        removed
    }

    pub(super) async fn record_frame_nav(&self, nav: &NavigatedState) {
        self.cancel_all_fetches_sync(nav.frame_id);
        let origin = parse_origin(&nav.url);
        let mut committed_origins = std::collections::HashSet::new();
        if let Some(ref o) = origin {
            committed_origins.insert(super::net_bridge::format_origin(o));
        }
        let mut state = self.state.lock().await;
        state.child_inputs.remove(&nav.frame_id);
        state.frames.insert(
            nav.frame_id,
            FrameMeta {
                tab_id: nav.tab_id,
                origin_id: nav.origin_id,
                document_epoch: nav.document_epoch,
                url: nav.url.clone(),
                origin,
                committed_origins,
                top_url: None,
            },
        );
        state.cache.invalidate_frame(nav.frame_id);
    }

    pub(super) async fn validate_and_cache_observation(
        &self,
        frame_id: u64,
        observation: WireObservation,
        max_nodes: u32,
    ) -> Result<WireObservation, HostError> {
        if let WireObservation::Patch(ref patch) = observation {
            let mut state = self.state.lock().await;
            let meta = state
                .frames
                .get(&frame_id)
                .ok_or(HostError::UnknownFrame(frame_id))?;
            let (origin_id, document_epoch, tab_id) =
                (meta.origin_id, meta.document_epoch, meta.tab_id);
            state
                .validity
                .apply_and_check_patch(frame_id, origin_id, document_epoch, patch)?;
            if patch.is_snapshot {
                state
                    .cache
                    .insert_with_max_nodes(tab_id, patch.clone(), max_nodes);
            }
        }
        Ok(observation)
    }

    pub(super) async fn check_post_same_origin(
        &self,
        frame_id: u64,
        url: &str,
    ) -> Result<String, HostError> {
        let state = self.state.lock().await;
        let origin = state.frames.get(&frame_id).and_then(|m| m.origin.as_ref());
        check_same_origin_post(frame_id, origin, url)
    }

    pub(super) async fn finish_navigation(
        &self,
        reply: RendererToHost,
    ) -> Result<NavigatedState, HostError> {
        let navigated = expect_navigated(reply)?;
        let nav = navigated.state;
        let mut subresources = navigated.subresources;
        self.record_frame_nav(&nav).await;
        self.persist_local_storage_writes(&nav.url, navigated.local_storage_writes);
        self.persist_idb_ops(&nav.url, &navigated.idb_ops);
        if subresources.is_empty() {
            return Ok(nav);
        }
        subresources.truncate(self.max_subresource_hints());
        self.finish_nav_subresources(nav.frame_id, subresources)
            .await;
        Ok(nav)
    }
}

#[cfg(test)]
#[path = "adapter_tests.rs"]
mod tests;
