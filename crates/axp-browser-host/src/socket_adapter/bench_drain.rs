//! Multi-round subresource draining and streaming push helpers for [`SocketPairAdapter`].

use std::collections::HashSet;
use std::sync::atomic::Ordering;

use axp_browser_ipc::{
    WireCrossProcessMessage, WireNavigation, WireSubresourceHint, WireSubresourceKind,
    WireWindowMessage,
};

use super::adapter::SocketPairAdapter;
use super::bench::{MAX_SUBRESOURCE_ROUNDS, TickFrameOutcome};
use super::net_bridge::{
    FetchedSubresource, build_subresource_headers, failed_document_subresource,
    failed_fetch_subresource, failed_image_subresource, fetch_page_subresources_streaming,
};
use crate::downloads::PendingDownload;
use crate::error::HostError;
use crate::held_commands::PageCommands;
use crate::window_message::WindowMessage;

/// Release order for one batch of completed fetches.
struct OrderedRelease<T> {
    /// Per hint: whether it waits for earlier ordered hints.
    ordered: Vec<bool>,
    waiting: std::collections::HashMap<usize, Option<T>>,
    next: usize,
}

impl<T> OrderedRelease<T> {
    fn new(kinds: impl Iterator<Item = WireSubresourceKind>) -> Self {
        Self {
            ordered: kinds
                .map(|kind| {
                    matches!(
                        kind,
                        WireSubresourceKind::Script
                            | WireSubresourceKind::Stylesheet
                            | WireSubresourceKind::Document
                    )
                })
                .collect(),
            waiting: std::collections::HashMap::new(),
            next: 0,
        }
    }

    /// Record that hint `idx` completed and return every item that is now deliverable.
    ///
    /// `None` marks a hint that produced nothing, so later ordered hints stop waiting for it.
    fn complete(&mut self, idx: usize, item: Option<T>) -> Vec<T> {
        if !self.ordered.get(idx).copied().unwrap_or(false) {
            return item.into_iter().collect();
        }
        self.waiting.insert(idx, item);
        let mut ready = Vec::new();
        while let Some(&ordered) = self.ordered.get(self.next) {
            if ordered {
                let Some(done) = self.waiting.remove(&self.next) else {
                    break;
                };
                ready.extend(done);
            }
            self.next = self.next.saturating_add(1);
        }
        ready
    }

    /// Return items still waiting behind a hint that never completed, in batch order.
    fn into_remaining(self) -> Vec<T> {
        let mut rest: Vec<_> = self.waiting.into_iter().collect();
        rest.sort_by_key(|(idx, _)| *idx);
        rest.into_iter().filter_map(|(_, item)| item).collect()
    }
}

impl SocketPairAdapter {
    pub(super) async fn finish_nav_subresources(
        &self,
        frame_id: u64,
        subresources: Vec<WireSubresourceHint>,
    ) {
        let (fetches, non_fetches): (Vec<_>, Vec<_>) = subresources
            .into_iter()
            .partition(|h| h.kind == WireSubresourceKind::Fetch);
        if !non_fetches.is_empty() {
            let _ = self
                .fetch_and_push_subresources_batch(frame_id, non_fetches)
                .await;
        }
        if !fetches.is_empty() {
            let done_notify = self.spawn_background_fetches(frame_id, fetches).await;
            let _ =
                tokio::time::timeout(std::time::Duration::from_millis(50), done_notify.notified())
                    .await;
        }
    }

    async fn record_and_prepare_document_headers(
        &self,
        frame_id: u64,
        base_url: &str,
        item: &FetchedSubresource,
        headers: &mut Vec<(String, String)>,
    ) -> bool {
        let has_document = (200..300).contains(&item.status) && item.status != 204;
        if item.kind != WireSubresourceKind::Document || !has_document {
            return false;
        }
        if item.sandboxed {
            self.record_committed_opaque_origin(frame_id).await;
            return false;
        }
        let effective = item
            .final_url
            .as_deref()
            .filter(|u| !u.is_empty())
            .map(str::to_owned)
            .or_else(|| super::net_bridge::resolve_subresource_url(base_url, &item.raw_url));
        let Some(child_url) = effective else {
            return false;
        };
        self.record_committed_frame_origin(frame_id, &child_url)
            .await;
        if let Some(bridge) = self.oopif_bridge.as_ref() {
            bridge.register_parent_adapter(frame_id, self.clone()).await;
            let tab_id = self.frame_tab_id(frame_id).await;
            let html = std::str::from_utf8(&item.body).unwrap_or("");
            let iframe_slot = item.iframe_slot.unwrap_or(0);
            match Box::pin(bridge.route_and_commit_child_with_placeholder(
                tab_id,
                frame_id,
                iframe_slot,
                item.iframe_size,
                base_url,
                &item.raw_url,
                &child_url,
                html,
                item,
            ))
            .await
            {
                Ok(Some(_binding)) => {
                    return true;
                }
                Ok(None) => {
                    // The parent process hosts this document, so a cross-site one in its place ends.
                    if let Some(slot) = item.iframe_slot {
                        bridge.release_child_at(frame_id, slot).await;
                    }
                }
                Err(_) => {
                    bridge.release_child_at(frame_id, iframe_slot).await;
                    let sid = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
                    let mut h = build_subresource_headers(item, frame_id);
                    h.push(("content-type".to_owned(), "text/html".to_owned()));
                    h.push(("x-axp-replace-crashed".to_owned(), "1".to_owned()));
                    let body = crate::oopif_bridge::CRASHED_SITE_ERROR_HTML.as_bytes();
                    let _ = self.push_subresource_with_headers(sid, 200, h, body).await;
                    return true;
                }
            }
        }
        let top_url = self.storage_top_url(frame_id, base_url).await;
        let child_seed = self.load_child_local_storage_seed(&top_url, &child_url);
        if !child_seed.is_empty()
            && let Ok(encoded) = serde_json::to_string(&child_seed)
            && encoded.len() <= 32 * 1024
        {
            headers.push(("x-axp-child-storage".to_owned(), encoded));
        }
        false
    }

    /// Hand `file`, which an `<iframe>` of the page at `base_url` loaded, to the downloads.
    async fn hold_file(&self, frame_id: u64, base_url: &str, file: PendingDownload) {
        let download = WireWindowMessage::Download {
            navigation: WireNavigation::get(""),
            name: None,
        };
        let commands = PageCommands {
            windows: vec![WindowMessage {
                source_url: Some(base_url.to_owned()),
                file: Some(file),
                ..WindowMessage::of_page(WireCrossProcessMessage::Window(download))
            }],
            ..PageCommands::default()
        };
        self.hold_commands(frame_id, commands).await;
    }

    pub(super) async fn push_fetched_subresource(
        &self,
        frame_id: u64,
        base_url: &str,
        item: &FetchedSubresource,
    ) -> bool {
        let stream_id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
        if let Some(file) = &item.file {
            self.hold_file(frame_id, base_url, file.clone()).await;
        }
        let mut headers = build_subresource_headers(item, frame_id);
        if self
            .record_and_prepare_document_headers(frame_id, base_url, item, &mut headers)
            .await
        {
            return true;
        }
        self.append_cookie_sync_headers(frame_id, base_url, &mut headers)
            .await;
        match self
            .push_subresource_with_headers(stream_id, item.status, headers, &item.body)
            .await
        {
            Ok((writes, child_writes, idb_ops)) => {
                self.persist_frame_storage(frame_id, base_url, writes, child_writes, &idb_ops)
                    .await;
                true
            }
            Err(_) => {
                self.subresource_errors.fetch_add(1, Ordering::Relaxed);
                if item.request_id.is_some() && item.status != 0 {
                    let fallback = failed_fetch_subresource(
                        item.request_id,
                        item.raw_url.clone(),
                        item.method.clone().unwrap_or_else(|| "GET".to_owned()),
                        item.body_hash.clone(),
                        item.credentials.unwrap_or_default(),
                        false,
                    );
                    let fb_stream = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
                    let fb_headers = build_subresource_headers(&fallback, frame_id);
                    let _ = self
                        .push_subresource_with_headers(fb_stream, 0, fb_headers, &[])
                        .await;
                }
                false
            }
        }
    }

    pub(super) async fn push_failed_fetch_hints(
        &self,
        frame_id: u64,
        hints: &[WireSubresourceHint],
    ) {
        for hint in hints {
            let item = match hint.kind {
                WireSubresourceKind::Fetch if hint.request_id.is_some() => {
                    failed_fetch_subresource(
                        hint.request_id,
                        hint.raw_url.clone(),
                        hint.method
                            .as_deref()
                            .map(str::to_ascii_uppercase)
                            .unwrap_or_else(|| "GET".to_owned()),
                        None,
                        hint.credentials,
                        false,
                    )
                }
                WireSubresourceKind::Image => failed_image_subresource(hint.raw_url.clone(), 0),
                WireSubresourceKind::Document => FetchedSubresource {
                    iframe_slot: hint.iframe_slot,
                    ..failed_document_subresource(hint.raw_url.clone(), 0)
                },
                _ => continue,
            };
            let stream_id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
            let headers = build_subresource_headers(&item, frame_id);
            let _ = self
                .push_subresource_with_headers(stream_id, 0, headers, &[])
                .await;
        }
    }

    /// Fetch and push a single batch of subresources for `frame_id` without ticking the event loop.
    ///
    /// Fonts, images, and fetches reach the renderer as soon as they finish. Scripts, stylesheets,
    /// and documents keep their batch order, so a slow font never delays the script behind it.
    pub async fn fetch_and_push_subresources_batch(
        &self,
        frame_id: u64,
        hints: Vec<WireSubresourceHint>,
    ) -> Result<u64, HostError> {
        if hints.is_empty() {
            return Ok(0);
        }
        let base_url = self.frame_url(frame_id).await.unwrap_or_default();
        let Ok(client) = self.net_client.clone() else {
            self.push_failed_fetch_hints(frame_id, &hints).await;
            return Ok(0);
        };
        let max_bytes = self.max_subresource_bytes();
        let committed_origins = self.frame_committed_origins(frame_id).await;
        let fetch_https = self.fetch_https;
        let profile_id = self.profile_id.clone();
        let base_for_task = base_url.clone();
        let mut release = OrderedRelease::new(hints.iter().map(|h| h.kind));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let fetch_task = tokio::spawn(async move {
            fetch_page_subresources_streaming(
                &client,
                &base_for_task,
                &committed_origins,
                hints,
                fetch_https,
                &profile_id,
                max_bytes,
                tx,
            )
            .await
        });
        let mut total_pushed = 0u64;
        while let Some((idx, item)) = rx.recv().await {
            for item in release.complete(idx, item) {
                let pushed = self
                    .push_fetched_subresource(frame_id, &base_url, &item)
                    .await;
                total_pushed = total_pushed.saturating_add(u64::from(pushed));
            }
        }
        for item in release.into_remaining() {
            let pushed = self
                .push_fetched_subresource(frame_id, &base_url, &item)
                .await;
            total_pushed = total_pushed.saturating_add(u64::from(pushed));
        }
        if let Ok(fetch_failures) = fetch_task.await {
            self.subresource_errors
                .fetch_add(fetch_failures, Ordering::Relaxed);
        }
        Ok(total_pushed)
    }

    /// Run one turn and keep its commands for the live loop.
    async fn tick_while_loading(&self, frame_id: u64) -> Result<TickFrameOutcome, HostError> {
        let mut tick = self.tick_frame(frame_id, 0).await?;
        let commands = PageCommands {
            realtime: std::mem::take(&mut tick.realtime_commands),
            media: std::mem::take(&mut tick.media_requests),
            windows: std::mem::take(&mut tick.window_messages),
        };
        self.hold_commands(frame_id, commands).await;
        Ok(tick)
    }

    /// Repeatedly fetch and push subresources up to [`MAX_SUBRESOURCE_ROUNDS`] rounds,
    /// returning `(pushed_count, optional_script_navigation, remaining_hints)` so callers
    /// never lose queued hints when a page chains more than 32 rounds.
    pub async fn drain_subresources_step(
        &self,
        frame_id: u64,
        initial_hints: Vec<WireSubresourceHint>,
    ) -> Result<
        (
            u64,
            Option<axp_browser_ipc::WireNavigation>,
            Vec<WireSubresourceHint>,
        ),
        HostError,
    > {
        let base_url = self.frame_url(frame_id).await.unwrap_or_default();
        let mut seen: HashSet<(std::mem::Discriminant<WireSubresourceKind>, String, String)> =
            HashSet::new();
        let mut queue = initial_hints;
        let mut total_pushed = 0u64;
        let mut pending_nav: Option<axp_browser_ipc::WireNavigation> = None;

        for _ in 0..MAX_SUBRESOURCE_ROUNDS {
            if queue.is_empty() {
                let tick = self.tick_while_loading(frame_id).await?;
                if tick.navigation.is_some() {
                    pending_nav = tick.navigation;
                    break;
                }
                queue = tick.pending_subresources;
            }
            let max_hints = self.max_subresource_hints();
            let mut batch = Vec::new();
            let mut remaining = Vec::new();
            for hint in queue.drain(..) {
                if batch.len() >= max_hints {
                    remaining.push(hint);
                    continue;
                }
                let is_uncached_kind = matches!(
                    hint.kind,
                    WireSubresourceKind::Document
                        | WireSubresourceKind::Fetch
                        | WireSubresourceKind::Script
                );
                let method = hint.method.as_deref().unwrap_or("GET").to_ascii_uppercase();
                let resolved = super::net_bridge::resolve_subresource_url(&base_url, &hint.raw_url)
                    .unwrap_or_else(|| hint.raw_url.clone());
                if is_uncached_kind
                    || seen.insert((std::mem::discriminant(&hint.kind), method, resolved))
                {
                    batch.push(hint);
                }
            }
            queue = remaining;
            if batch.is_empty() {
                break;
            }
            let (fetches, non_fetches): (Vec<_>, Vec<_>) = batch
                .into_iter()
                .partition(|h| h.kind == WireSubresourceKind::Fetch);
            if !non_fetches.is_empty() {
                let pushed = self
                    .fetch_and_push_subresources_batch(frame_id, non_fetches)
                    .await?;
                total_pushed = total_pushed.saturating_add(pushed);
            }
            if !fetches.is_empty() {
                let done_notify = self.spawn_background_fetches(frame_id, fetches).await;
                let _ = tokio::time::timeout(
                    std::time::Duration::from_millis(50),
                    done_notify.notified(),
                )
                .await;
            }
            let tick = self.tick_while_loading(frame_id).await?;
            if !tick.cancelled_fetch_ids.is_empty() {
                self.cancel_fetches_sync(frame_id, &tick.cancelled_fetch_ids);
            }
            if tick.navigation.is_some() {
                pending_nav = tick.navigation;
                break;
            }
            queue.extend(tick.pending_subresources);
            if queue.is_empty() {
                break;
            }
        }
        Ok((total_pushed, pending_nav, queue))
    }

    /// Repeatedly fetch and push subresources until no new `pending_subresources`
    /// are discovered or the safety round cap is reached.
    pub async fn drain_subresources_or_nav(
        &self,
        frame_id: u64,
        initial_hints: Vec<WireSubresourceHint>,
    ) -> Result<(u64, Option<axp_browser_ipc::WireNavigation>), HostError> {
        const MAX_DRAIN_CONTINUATIONS: usize = 16;
        let mut total_pushed = 0u64;
        let mut queue = initial_hints;
        for _ in 0..MAX_DRAIN_CONTINUATIONS {
            let (pushed, nav, remaining) = self.drain_subresources_step(frame_id, queue).await?;
            total_pushed = total_pushed.saturating_add(pushed);
            if nav.is_some() || remaining.is_empty() {
                return Ok((total_pushed, nav));
            }
            queue = remaining;
        }
        Ok((total_pushed, None))
    }

    /// Repeatedly fetch and push subresources until no new `pending_subresources`
    /// are discovered or [`MAX_SUBRESOURCE_ROUNDS`] rounds complete.
    ///
    /// Returns the total number of subresources fetched and pushed across all rounds.
    pub async fn drain_subresources(
        &self,
        frame_id: u64,
        initial_hints: Vec<WireSubresourceHint>,
    ) -> Result<u64, HostError> {
        let (pushed, _) = self
            .drain_subresources_or_nav(frame_id, initial_hints)
            .await?;
        Ok(pushed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_font_never_delays_scripts_and_scripts_keep_order() {
        use WireSubresourceKind::{Font, Script, Stylesheet};
        let kinds = [Font, Stylesheet, Font, Script, Script, Script];
        let mut release = OrderedRelease::new(kinds.into_iter());
        assert_eq!(release.complete(4, Some("b.js")), Vec::<&str>::new());
        assert_eq!(release.complete(2, Some("fast.woff2")), ["fast.woff2"]);
        assert_eq!(release.complete(3, Some("a.js")), Vec::<&str>::new());
        assert_eq!(release.complete(1, None), ["a.js", "b.js"]);
        assert_eq!(release.complete(5, Some("c.js")), ["c.js"]);
        assert_eq!(release.complete(0, Some("slow.woff2")), ["slow.woff2"]);

        let mut stalled = OrderedRelease::new([Script, Script].into_iter());
        assert_eq!(stalled.complete(1, Some("b.js")), Vec::<&str>::new());
        assert_eq!(stalled.into_remaining(), ["b.js"]);
    }
}
