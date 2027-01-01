//! Asynchronous download manager streaming responses directly to `.part` files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use browsr_net::{
    NetworkClient, StreamingResponse, extract_download_filename, sanitize_filename,
    with_type_extension,
};
use browsr_proto::{DownloadProgressEvent, DownloadState, HostEvent};
use tokio::sync::{Mutex, Semaphore, mpsc, watch};

use super::fs::{
    allocate_unique_part_path, check_chosen_path, ensure_download_dir_safe,
    remove_part_file_if_present, reserve_part_path, resolve_default_download_dir,
    verify_path_not_symlink,
};
use super::request::{DownloadRequest, RequestContext};
use super::store::{DownloadStore, StoredDownload};
use super::worker::run_download_task;
use crate::error::HostError;
use crate::profile_registry::ProfileRegistry;

/// Default maximum permitted size for a single download (4 GiB).
pub const DEFAULT_MAX_DOWNLOAD_BYTES: u64 = 4 * 1024 * 1024 * 1024;

const MIN_CONCURRENT_DOWNLOADS: u8 = 1;
const MAX_CONCURRENT_DOWNLOADS: u8 = 8;
const DEFAULT_CONCURRENT_DOWNLOADS: u8 = 4;
const STATE_EVENT_SEND_TIMEOUT: Duration = Duration::from_secs(2);

/// Configuration governing [`DownloadManager`] paths, concurrency, and size limits.
#[derive(Debug, Clone)]
pub struct DownloadManagerConfig {
    /// Directory where completed downloads and `.part` staging files are written.
    pub download_dir: PathBuf,
    /// Maximum concurrent active downloads (clamped to `1..=8`).
    pub max_concurrent: u8,
    /// Maximum permitted byte length for any single download.
    pub max_download_bytes: u64,
}

impl Default for DownloadManagerConfig {
    fn default() -> Self {
        Self {
            download_dir: resolve_default_download_dir(None),
            max_concurrent: DEFAULT_CONCURRENT_DOWNLOADS,
            max_download_bytes: DEFAULT_MAX_DOWNLOAD_BYTES,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ControlSignal {
    Run,
    Pause,
    Cancel,
}

pub(super) struct DownloadEntry {
    pub(super) record: StoredDownload,
    pub(super) speed_bps: u64,
    pub(super) has_suggested_filename: bool,
    pub(super) context: RequestContext,
    /// Answer for the first attempt.
    pub(super) answer: Option<StreamingResponse>,
    /// Place that the person chooses. `None` means that nobody asks.
    pub(super) place: Option<watch::Sender<Option<PathBuf>>>,
    control_tx: watch::Sender<ControlSignal>,
}

pub(super) struct TaskContext {
    pub(super) id: u64,
    pub(super) max_download_bytes: u64,
    pub(super) store: Arc<DownloadStore>,
    pub(super) client: Arc<NetworkClient>,
    pub(super) event_tx: mpsc::Sender<HostEvent>,
    pub(super) semaphore: Arc<Semaphore>,
    pub(super) entries: Arc<Mutex<BTreeMap<u64, DownloadEntry>>>,
    pub(super) control_rx: watch::Receiver<ControlSignal>,
    pub(super) profiles: Option<Arc<ProfileRegistry>>,
    pub(super) permit: std::sync::Mutex<Option<tokio::sync::OwnedSemaphorePermit>>,
}

/// Manages concurrent streaming downloads with pause/resume, throttling, and `redb` persistence.
pub struct DownloadManager {
    config: DownloadManagerConfig,
    store: Arc<DownloadStore>,
    client: Arc<NetworkClient>,
    event_tx: mpsc::Sender<HostEvent>,
    semaphore: Arc<Semaphore>,
    /// Permits that `semaphore` has now.
    permits: usize,
    /// Directory for the next downloads.
    download_dir: PathBuf,
    entries: Arc<Mutex<BTreeMap<u64, DownloadEntry>>>,
    profiles: Option<Arc<ProfileRegistry>>,
}

impl DownloadManager {
    /// Create a new [`DownloadManager`] loading existing history records from `store`.
    #[must_use]
    pub fn new(
        mut config: DownloadManagerConfig,
        store: DownloadStore,
        client: Arc<NetworkClient>,
        event_tx: mpsc::Sender<HostEvent>,
    ) -> Self {
        config.max_concurrent = config
            .max_concurrent
            .clamp(MIN_CONCURRENT_DOWNLOADS, MAX_CONCURRENT_DOWNLOADS);
        let permits = usize::from(config.max_concurrent);
        let mut initial_entries = BTreeMap::new();
        if let Ok(records) = store.list() {
            for mut record in records {
                if matches!(
                    record.state,
                    DownloadState::Queued | DownloadState::InProgress
                ) {
                    record.state = DownloadState::Paused;
                }
                let (control_tx, _rx) = watch::channel(ControlSignal::Pause);
                initial_entries.insert(
                    record.id,
                    DownloadEntry {
                        record,
                        speed_bps: 0,
                        has_suggested_filename: false,
                        context: RequestContext::default(),
                        answer: None,
                        place: None,
                        control_tx,
                    },
                );
            }
        }
        Self {
            download_dir: config.download_dir.clone(),
            permits,
            config,
            store: Arc::new(store),
            client,
            event_tx,
            semaphore: Arc::new(Semaphore::new(permits)),
            entries: Arc::new(Mutex::new(initial_entries)),
            profiles: None,
        }
    }

    /// Send the cookies of the profiles in `profiles` with every request.
    #[must_use]
    pub fn with_profiles(mut self, profiles: Option<Arc<ProfileRegistry>>) -> Self {
        self.profiles = profiles;
        self
    }

    /// Use the config of the person for the next downloads.
    ///
    /// Without a usable `dir`, files go to the directory that this manager started with.
    pub fn apply_config(&mut self, dir: Option<&str>, max_concurrent: u8) {
        self.download_dir = dir
            .map(|dir| PathBuf::from(dir.trim()))
            .filter(|dir| dir.is_absolute())
            .unwrap_or_else(|| self.config.download_dir.clone());
        let wanted =
            usize::from(max_concurrent.clamp(MIN_CONCURRENT_DOWNLOADS, MAX_CONCURRENT_DOWNLOADS));
        if wanted > self.permits {
            self.semaphore.add_permits(wanted - self.permits);
            self.permits = wanted;
        } else {
            // Permits in use stay until a later call finds them free.
            self.permits -= self.semaphore.forget_permits(self.permits - wanted);
        }
    }

    /// Put the download `id`, which waits for its place, at `dest`. A file there is replaced.
    pub async fn place(&self, id: u64, dest: PathBuf) -> Result<(), HostError> {
        let dest =
            spawn_blocking_res(move || check_chosen_path(&dest).map(|_| dest.clone())).await?;
        let entries = self.entries.lock().await;
        let entry = entries.get(&id).ok_or_else(|| unknown_id(id))?;
        let place = entry.place.as_ref().ok_or_else(|| {
            HostError::InvalidInput(format!("download {id} does not wait for a place"))
        })?;
        place.send_replace(Some(dest));
        Ok(())
    }

    /// Start a new streaming download from `url` and return its assigned identifier.
    pub async fn start_download(
        &self,
        url: &str,
        suggested_filename: Option<&str>,
    ) -> Result<u64, HostError> {
        self.start(DownloadRequest {
            filename: suggested_filename.map(str::to_owned),
            ..DownloadRequest::get(url)
        })
        .await
    }

    /// Start `request` and return the identifier of the download.
    pub async fn start(&self, request: DownloadRequest) -> Result<u64, HostError> {
        let DownloadRequest {
            url,
            filename: chosen_name,
            proposed_name,
            destination,
            asks_place,
            profile_id,
            referrer,
            initiator_origin,
            answer,
            is_one_time,
        } = request;
        if !is_one_time {
            validate_download_url(&url)?;
        }
        // An answer that is already here gave its name already.
        let has_suggested_filename =
            chosen_name.is_some() || destination.is_some() || answer.is_some();
        let filename = initial_filename(
            &url,
            chosen_name.as_deref().or(proposed_name.as_deref()),
            answer.as_ref(),
        );
        let dir = self.download_dir.clone();
        let alloc_name = filename.clone();
        let (dest_path, part_path) = spawn_blocking_res(move || match destination {
            Some(dest) => reserve_part_path(&dest).map(|part| (dest, part)),
            None => {
                ensure_download_dir_safe(&dir)?;
                allocate_unique_part_path(&dir, &alloc_name)
            }
        })
        .await?;
        let now_ms = now_epoch_ms();
        let display_name = dest_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&filename)
            .to_owned();
        let record = StoredDownload {
            id: 0,
            url,
            final_url: None,
            filename: display_name,
            dest_path: dest_path.display().to_string(),
            part_path: part_path.display().to_string(),
            bytes_received: 0,
            total_bytes: None,
            etag: None,
            last_modified: None,
            state: DownloadState::Queued,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            profile_id,
            is_one_time,
        };
        let record = persist_insert_new(&self.store, record).await?;
        let id = record.id;
        let (control_tx, control_rx) = watch::channel(ControlSignal::Run);
        let event = record.to_progress_event(0);
        self.entries.lock().await.insert(
            id,
            DownloadEntry {
                record,
                speed_bps: 0,
                has_suggested_filename,
                context: RequestContext {
                    referrer,
                    initiator_origin,
                },
                answer,
                place: asks_place.then(|| watch::channel(None).0),
                control_tx,
            },
        );
        emit_state_event(&self.event_tx, event).await;
        self.spawn_task(id, control_rx);
        Ok(id)
    }

    /// Request pausing an active or queued download.
    pub async fn pause(&self, id: u64) -> Result<(), HostError> {
        let entries = self.entries.lock().await;
        let entry = entries
            .get(&id)
            .ok_or_else(|| HostError::InvalidInput(format!("unknown download id: {id}")))?;
        match entry.record.state {
            DownloadState::Queued | DownloadState::InProgress => {
                let _ = entry.control_tx.send(ControlSignal::Pause);
                Ok(())
            }
            DownloadState::Paused => Ok(()),
            _ => Err(HostError::InvalidInput(format!(
                "download {id} cannot be paused in its current state"
            ))),
        }
    }

    /// Resume a paused download from its saved byte offset using HTTP Range when supported.
    pub async fn resume(&self, id: u64) -> Result<(), HostError> {
        self.restart_download(id, false).await
    }

    /// Retry a failed or canceled download from byte 0.
    pub async fn retry(&self, id: u64) -> Result<(), HostError> {
        self.restart_download(id, true).await
    }

    async fn restart_download(&self, id: u64, is_retry: bool) -> Result<(), HostError> {
        let Some((dest_path, part_path)) = ({
            let entries = self.entries.lock().await;
            let e = entries.get(&id).ok_or_else(|| unknown_id(id))?;
            if e.record.is_one_time {
                return Err(HostError::InvalidInput(format!(
                    "download {id} came from a page that made the file; start it in the page again"
                )));
            }
            can_restart_state(&e.record.state, id, is_retry)?.then(|| {
                (
                    PathBuf::from(&e.record.dest_path),
                    PathBuf::from(&e.record.part_path),
                )
            })
        }) else {
            return Ok(());
        };
        spawn_blocking_res(move || {
            let _ = verify_path_not_symlink(&dest_path)?;
            let _ = verify_path_not_symlink(&part_path)?;
            if is_retry {
                remove_part_file_if_present(&part_path);
            }
            Ok(())
        })
        .await?;
        let (control_rx, record, event) = {
            let mut entries = self.entries.lock().await;
            let e = entries.get_mut(&id).ok_or_else(|| unknown_id(id))?;
            if !can_restart_state(&e.record.state, id, is_retry)? {
                return Ok(());
            }
            let (tx, rx) = watch::channel(ControlSignal::Run);
            e.control_tx = tx;
            if is_retry {
                e.record.bytes_received = 0;
                e.record.total_bytes = None;
                e.record.etag = None;
                e.record.last_modified = None;
            }
            e.record.state = DownloadState::Queued;
            e.record.updated_at_ms = now_epoch_ms();
            e.speed_bps = 0;
            (rx, e.record.clone(), e.record.to_progress_event(0))
        };
        persist_upsert(&self.store, record).await?;
        emit_state_event(&self.event_tx, event).await;
        self.spawn_task(id, control_rx);
        Ok(())
    }

    /// Cancel an active, queued, paused, or failed download and remove its `.part` file.
    pub async fn cancel(&self, id: u64) -> Result<(), HostError> {
        let (part_path, record, event) = {
            let mut entries = self.entries.lock().await;
            let entry = entries
                .get_mut(&id)
                .ok_or_else(|| HostError::InvalidInput(format!("unknown download id: {id}")))?;
            match entry.record.state {
                DownloadState::Completed => {
                    return Err(HostError::InvalidInput(format!(
                        "download {id} is already completed"
                    )));
                }
                DownloadState::Canceled => return Ok(()),
                DownloadState::Queued | DownloadState::InProgress => {
                    let _ = entry.control_tx.send(ControlSignal::Cancel);
                    return Ok(());
                }
                DownloadState::Paused | DownloadState::Failed { .. } => {
                    entry.record.state = DownloadState::Canceled;
                    entry.record.updated_at_ms = now_epoch_ms();
                    entry.speed_bps = 0;
                    (
                        PathBuf::from(&entry.record.part_path),
                        entry.record.clone(),
                        entry.record.to_progress_event(0),
                    )
                }
            }
        };
        persist_upsert(&self.store, record).await?;
        remove_part_async(part_path).await;
        emit_state_event(&self.event_tx, event).await;
        Ok(())
    }

    /// Remove all finished (`Completed`, `Canceled`, `Failed`) downloads from memory and storage.
    pub async fn clear_finished(&self) -> Result<(), HostError> {
        let _ = persist_clear_finished(&self.store).await?;
        let mut entries = self.entries.lock().await;
        entries.retain(|_, entry| !entry.record.is_terminal());
        Ok(())
    }

    /// Return a snapshot of all tracked downloads ordered by ascending identifier.
    pub async fn list(&self) -> Vec<DownloadProgressEvent> {
        let entries = self.entries.lock().await;
        entries
            .values()
            .map(|entry| entry.record.to_progress_event(entry.speed_bps))
            .collect()
    }

    fn spawn_task(&self, id: u64, control_rx: watch::Receiver<ControlSignal>) {
        let ctx = TaskContext {
            id,
            max_download_bytes: self.config.max_download_bytes,
            store: Arc::clone(&self.store),
            client: Arc::clone(&self.client),
            event_tx: self.event_tx.clone(),
            semaphore: Arc::clone(&self.semaphore),
            entries: Arc::clone(&self.entries),
            control_rx,
            profiles: self.profiles.clone(),
            permit: std::sync::Mutex::new(None),
        };
        let _handle = tokio::spawn(run_download_task(ctx));
    }

    #[cfg(test)]
    pub(crate) fn store_write_count(&self) -> u64 {
        self.store.write_count()
    }
}

fn can_restart_state(state: &DownloadState, id: u64, is_retry: bool) -> Result<bool, HostError> {
    if is_retry {
        return match state {
            DownloadState::Failed { .. } | DownloadState::Canceled => Ok(true),
            _ => Err(HostError::InvalidInput(format!(
                "download {id} can only be retried from failed or canceled state"
            ))),
        };
    }
    match state {
        DownloadState::Queued | DownloadState::InProgress => Ok(false),
        DownloadState::Paused => Ok(true),
        _ => Err(HostError::InvalidInput(format!(
            "download {id} cannot be resumed in its current state"
        ))),
    }
}

/// Return the name of a new file: `wanted`, else the one of its answer or address.
fn initial_filename(url: &str, wanted: Option<&str>, answer: Option<&StreamingResponse>) -> String {
    let content_type = answer.and_then(|answer| answer.header("content-type"));
    let name = wanted
        .and_then(|name| sanitize_filename(name).ok())
        .unwrap_or_else(|| {
            let header = answer.and_then(|answer| answer.header("content-disposition"));
            extract_download_filename(header, url)
        });
    with_type_extension(&name, content_type)
}

fn validate_download_url(raw: &str) -> Result<(), HostError> {
    let parsed = url::Url::parse(raw)
        .map_err(|err| HostError::InvalidInput(format!("invalid url: {err}")))?;
    match parsed.scheme() {
        "http" | "https" => Ok(()),
        other => Err(HostError::InvalidInput(format!(
            "unsupported download scheme: {other}"
        ))),
    }
}

fn unknown_id(id: u64) -> HostError {
    HostError::InvalidInput(format!("unknown download id: {id}"))
}

pub(super) async fn spawn_blocking_res<
    T: Send + 'static,
    F: FnOnce() -> Result<T, HostError> + Send + 'static,
>(
    f: F,
) -> Result<T, HostError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|err| HostError::Storage(format!("download blocking task failed: {err}")))?
}

async fn persist_insert_new(
    store: &Arc<DownloadStore>,
    mut record: StoredDownload,
) -> Result<StoredDownload, HostError> {
    let store = Arc::clone(store);
    spawn_blocking_res(move || {
        let _ = store.insert_new(&mut record)?;
        Ok(record)
    })
    .await
}

pub(super) async fn persist_upsert(
    store: &Arc<DownloadStore>,
    record: StoredDownload,
) -> Result<(), HostError> {
    let store = Arc::clone(store);
    spawn_blocking_res(move || store.upsert(&record)).await
}

async fn persist_clear_finished(store: &Arc<DownloadStore>) -> Result<usize, HostError> {
    let store = Arc::clone(store);
    spawn_blocking_res(move || store.clear_finished()).await
}

pub(super) async fn remove_part_async(part_path: PathBuf) {
    let _ = tokio::task::spawn_blocking(move || remove_part_file_if_present(&part_path)).await;
}

pub(super) async fn emit_state_event(tx: &mpsc::Sender<HostEvent>, event: DownloadProgressEvent) {
    let _ = tokio::time::timeout(
        STATE_EVENT_SEND_TIMEOUT,
        tx.send(HostEvent::DownloadUpdated(event)),
    )
    .await;
}

/// Ask the person where the download `id` goes. `path` is the proposal.
pub(super) async fn emit_place_question(tx: &mpsc::Sender<HostEvent>, id: u64, path: &Path) {
    let path = path.display().to_string();
    let question = tx.send(HostEvent::DownloadNeedsPlace { id, path });
    let _ = tokio::time::timeout(STATE_EVENT_SEND_TIMEOUT, question).await;
}

pub(super) fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    use browsr_net::{IpFilterPolicy, NetworkClientConfig, sha256_hex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "browsr-dl-mgr-{label}-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn loopback_client() -> Arc<NetworkClient> {
        let cfg = NetworkClientConfig {
            ip_policy: IpFilterPolicy::AllowLoopback,
            request_timeout: Duration::from_secs(15),
            ..NetworkClientConfig::default()
        };
        Arc::new(NetworkClient::new(cfg).expect("loopback client"))
    }

    #[tokio::test]
    async fn a_file_that_a_page_made_is_not_fetched_again() {
        let dir = temp_dir("one-time");
        let (event_tx, _events) = mpsc::channel(64);
        let config = DownloadManagerConfig {
            download_dir: dir.clone(),
            ..DownloadManagerConfig::default()
        };
        let store = DownloadStore::in_memory().expect("store");
        let manager = DownloadManager::new(config, store, loopback_client(), event_tx);
        let (parts, received) = mpsc::channel(2);
        parts.send(Ok("half".into())).await.expect("part");
        parts
            .send(Err("the page is gone".to_owned()))
            .await
            .expect("part");
        let url = "blob:https://a.example/1";
        let request = DownloadRequest {
            answer: Some(StreamingResponse::from_parts(
                url.to_owned(),
                vec![("content-type".to_owned(), "image/png".to_owned())],
                8,
                received,
            )),
            is_one_time: true,
            ..DownloadRequest::get(url)
        };
        let id = manager.start(request).await.expect("start");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut state = DownloadState::Queued;
        while !matches!(state, DownloadState::Failed { .. }) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
            state = manager.list().await[0].state.clone();
        }
        assert!(matches!(state, DownloadState::Failed { .. }), "{state:?}");
        assert!(manager.retry(id).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn made_by_a_page(body: &'static str) -> DownloadRequest {
        let url = "blob:https://a.example/2".to_owned();
        let headers = vec![("content-type".to_owned(), "text/plain".to_owned())];
        DownloadRequest {
            answer: Some(StreamingResponse::from_bytes(
                url.clone(),
                headers,
                body.into(),
            )),
            proposed_name: Some("note.txt".to_owned()),
            is_one_time: true,
            ..DownloadRequest::get(url)
        }
    }

    async fn next_question(events: &mut mpsc::Receiver<HostEvent>) -> (u64, String) {
        let wait = async {
            loop {
                let event = events.recv().await.expect("event");
                if let HostEvent::DownloadNeedsPlace { id, path } = event {
                    return (id, path);
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(10), wait)
            .await
            .expect("question")
    }

    async fn finished(manager: &DownloadManager, id: u64) -> DownloadProgressEvent {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let files = manager.list().await;
            let file = files.iter().find(|file| file.id == id).expect("download");
            let is_active = matches!(
                file.state,
                DownloadState::Queued | DownloadState::InProgress
            );
            if !is_active || Instant::now() > deadline {
                return file.clone();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn the_person_chooses_the_place_while_the_file_arrives() {
        let dir = temp_dir("place");
        let (event_tx, mut events) = mpsc::channel(64);
        let config = DownloadManagerConfig {
            download_dir: dir.join("usual"),
            ..DownloadManagerConfig::default()
        };
        let store = DownloadStore::in_memory().expect("store");
        let manager = DownloadManager::new(config, store, loopback_client(), event_tx);
        let asks = |body| DownloadRequest {
            asks_place: true,
            ..made_by_a_page(body)
        };
        let id = manager.start(asks("one")).await.expect("start");
        let (asked, proposed) = next_question(&mut events).await;
        assert_eq!(asked, id);
        assert_eq!(proposed, dir.join("usual/note.txt").display().to_string());
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!dir.join("usual/note.txt").exists(), "nobody answered yet");
        assert!(manager.place(id, dir.join("no/x")).await.is_err());
        std::fs::write(dir.join("mine.txt"), "old").expect("old file");
        manager
            .place(id, dir.join("mine.txt"))
            .await
            .expect("place");
        let file = finished(&manager, id).await;
        assert_eq!(file.state, DownloadState::Completed);
        assert_eq!(file.filename, "mine.txt");
        let saved = std::fs::read_to_string(dir.join("mine.txt")).expect("file");
        assert_eq!(saved, "one");

        let id = manager.start(asks("two")).await.expect("start");
        let _ = next_question(&mut events).await;
        manager.cancel(id).await.expect("cancel");
        assert_eq!(finished(&manager, id).await.state, DownloadState::Canceled);
        let left = std::fs::read_dir(dir.join("usual")).expect("directory");
        assert_eq!(left.count(), 0, "a canceled file leaves nothing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_config_of_the_person_applies_to_the_next_download() {
        let dir = temp_dir("config");
        let (event_tx, _events) = mpsc::channel(64);
        let config = DownloadManagerConfig {
            download_dir: dir.join("usual"),
            ..DownloadManagerConfig::default()
        };
        let store = DownloadStore::in_memory().expect("store");
        let mut manager = DownloadManager::new(config, store, loopback_client(), event_tx);
        let other = dir.join("other").display().to_string();
        for (chosen, expected) in [
            (Some(other.as_str()), "other"),
            (None, "usual"),
            (Some("relative"), "usual"),
        ] {
            manager.apply_config(chosen, 8);
            let id = manager.start(made_by_a_page("x")).await.expect("start");
            let file = finished(&manager, id).await;
            assert!(Path::new(&file.dest_path).starts_with(dir.join(expected)));
        }
        assert_eq!(manager.semaphore.available_permits(), 8);
        let in_use = Arc::clone(&manager.semaphore).acquire_many_owned(8).await;
        manager.apply_config(None, 2);
        drop(in_use);
        manager.apply_config(None, 2);
        assert_eq!(manager.semaphore.available_permits(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn deterministic_payload(len: usize) -> Vec<u8> {
        (0..len)
            .map(|i| u8::try_from((i * 31 + 17) % 251).unwrap_or(0))
            .collect()
    }

    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> String {
        let mut buf = vec![0u8; 4096];
        let mut total = 0usize;
        loop {
            let n = stream.read(&mut buf[total..]).await.expect("read req");
            if n == 0 {
                break;
            }
            total += n;
            if buf[..total].windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        String::from_utf8_lossy(&buf[..total]).to_string()
    }

    fn parse_range_start(req: &str) -> Option<usize> {
        for line in req.lines() {
            if let Some((name, val)) = line.split_once(':')
                && name.trim().eq_ignore_ascii_case("range")
                && let Some(rest) = val.trim().strip_prefix("bytes=")
                && let Some((start, _)) = rest.split_once('-')
            {
                return start.trim().parse::<usize>().ok();
            }
        }
        None
    }

    async fn wait_for_state(
        mgr: &DownloadManager,
        id: u64,
        predicate: impl Fn(&DownloadState) -> bool,
    ) -> DownloadProgressEvent {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(ev) = mgr.list().await.into_iter().find(|e| e.id == id)
                && predicate(&ev.state)
            {
                return ev;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for download state"
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }

    #[tokio::test]
    async fn streams_loopback_and_verifies_sha256() {
        let payload = deterministic_payload(512 * 1024);
        let expected_sha = sha256_hex(&payload);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let body = payload.clone();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let _req = read_http_request(&mut stream).await;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream
                .write_all(header.as_bytes())
                .await
                .expect("write hdr");
            for chunk in body.chunks(32 * 1024) {
                stream.write_all(chunk).await.expect("write chunk");
            }
        });

        let dir = temp_dir("stream-sha");
        let (tx, _rx) = mpsc::channel(64);
        let mgr = DownloadManager::new(
            DownloadManagerConfig {
                download_dir: dir.clone(),
                max_concurrent: 2,
                max_download_bytes: 16 * 1024 * 1024,
            },
            DownloadStore::in_memory().expect("store"),
            loopback_client(),
            tx,
        );
        let url = format!("http://{addr}/payload.bin");
        let id = mgr
            .start_download(&url, Some("payload.bin"))
            .await
            .expect("start");
        let done = wait_for_state(&mgr, id, |s| matches!(s, DownloadState::Completed)).await;
        assert_eq!(done.bytes_received, payload.len() as u64);
        let saved = std::fs::read(&done.dest_path).expect("read saved");
        assert_eq!(sha256_hex(&saved), expected_sha);
        // Only Queued + InProgress + Completed writes (plus 0 periodic writes <5s).
        assert!(mgr.store_write_count() <= 4);

        server.await.expect("server");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn pause_and_resume_with_http_206_partial_content() {
        let payload = deterministic_payload(256 * 1024);
        let expected_sha = sha256_hex(&payload);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let body = payload.clone();
        let saw_range = Arc::new(AtomicBool::new(false));
        let saw_range_srv = Arc::clone(&saw_range);

        let server = tokio::spawn(async move {
            // First request: slow stream so caller can pause mid-transfer.
            let (mut s1, _) = listener.accept().await.expect("accept 1");
            let _r1 = read_http_request(&mut s1).await;
            let h1 = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"resume-v1\"\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = s1.write_all(h1.as_bytes()).await;
            for chunk in body.chunks(16 * 1024) {
                if s1.write_all(chunk).await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            drop(s1);

            // Second request: serve 206 Partial Content from Range offset.
            let (mut s2, _) = listener.accept().await.expect("accept 2");
            let r2 = read_http_request(&mut s2).await;
            let start = parse_range_start(&r2).unwrap_or(0);
            if start > 0 && r2.to_ascii_lowercase().contains("if-range: \"resume-v1\"") {
                saw_range_srv.store(true, Ordering::SeqCst);
            }
            let slice = &body[start..];
            let end = body.len().saturating_sub(1);
            let h2 = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{}\r\nETag: \"resume-v1\"\r\nConnection: close\r\n\r\n",
                slice.len(),
                body.len()
            );
            s2.write_all(h2.as_bytes()).await.expect("write h2");
            s2.write_all(slice).await.expect("write slice");
        });

        let dir = temp_dir("resume-206");
        let (tx, _rx) = mpsc::channel(64);
        let mgr = DownloadManager::new(
            DownloadManagerConfig {
                download_dir: dir.clone(),
                max_concurrent: 1,
                max_download_bytes: 16 * 1024 * 1024,
            },
            DownloadStore::in_memory().expect("store"),
            loopback_client(),
            tx,
        );
        let id = mgr
            .start_download(&format!("http://{addr}/big.bin"), Some("big.bin"))
            .await
            .expect("start");
        wait_for_state(&mgr, id, |s| matches!(s, DownloadState::InProgress)).await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        mgr.pause(id).await.expect("pause");
        let paused = wait_for_state(&mgr, id, |s| matches!(s, DownloadState::Paused)).await;
        assert!(paused.bytes_received > 0 && paused.bytes_received < payload.len() as u64);

        mgr.resume(id).await.expect("resume");
        let done = wait_for_state(&mgr, id, |s| matches!(s, DownloadState::Completed)).await;
        assert!(saw_range.load(Ordering::SeqCst));
        let saved = std::fs::read(&done.dest_path).expect("read saved");
        assert_eq!(sha256_hex(&saved), expected_sha);

        server.await.expect("server");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn resume_falls_back_to_200_truncate_and_restarts() {
        let payload = deterministic_payload(192 * 1024);
        let expected_sha = sha256_hex(&payload);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let body = payload.clone();

        let server = tokio::spawn(async move {
            let (mut s1, _) = listener.accept().await.expect("accept 1");
            let _r1 = read_http_request(&mut s1).await;
            let h1 = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"old\"\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = s1.write_all(h1.as_bytes()).await;
            for chunk in body.chunks(16 * 1024) {
                if s1.write_all(chunk).await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            drop(s1);

            // Second request ignores Range and returns 200 OK full body.
            let (mut s2, _) = listener.accept().await.expect("accept 2");
            let _r2 = read_http_request(&mut s2).await;
            let h2 = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"new\"\r\nConnection: close\r\n\r\n",
                body.len()
            );
            s2.write_all(h2.as_bytes()).await.expect("write h2");
            s2.write_all(&body).await.expect("write full body");
        });

        let dir = temp_dir("resume-200");
        let (tx, _rx) = mpsc::channel(64);
        let mgr = DownloadManager::new(
            DownloadManagerConfig {
                download_dir: dir.clone(),
                max_concurrent: 1,
                max_download_bytes: 16 * 1024 * 1024,
            },
            DownloadStore::in_memory().expect("store"),
            loopback_client(),
            tx,
        );
        let id = mgr
            .start_download(&format!("http://{addr}/fallback.bin"), Some("fallback.bin"))
            .await
            .expect("start");
        wait_for_state(&mgr, id, |s| matches!(s, DownloadState::InProgress)).await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        mgr.pause(id).await.expect("pause");
        let paused = wait_for_state(&mgr, id, |s| matches!(s, DownloadState::Paused)).await;
        assert!(paused.bytes_received > 0);

        mgr.resume(id).await.expect("resume");
        let done = wait_for_state(&mgr, id, |s| matches!(s, DownloadState::Completed)).await;
        let saved = std::fs::read(&done.dest_path).expect("read saved");
        assert_eq!(saved.len(), payload.len());
        assert_eq!(sha256_hex(&saved), expected_sha);

        server.await.expect("server");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn content_disposition_overrides_url_filename() {
        let payload = b"invoice-pdf-bytes".to_vec();
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let body = payload.clone();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let _req = read_http_request(&mut stream).await;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Disposition: attachment; filename=\"invoice.pdf\"\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream
                .write_all(header.as_bytes())
                .await
                .expect("write hdr");
            stream.write_all(&body).await.expect("write body");
        });

        let dir = temp_dir("cd-override");
        let (tx, _rx) = mpsc::channel(64);
        let mgr = DownloadManager::new(
            DownloadManagerConfig {
                download_dir: dir.clone(),
                max_concurrent: 1,
                max_download_bytes: 16 * 1024 * 1024,
            },
            DownloadStore::in_memory().expect("store"),
            loopback_client(),
            tx,
        );
        let url = format!("http://{addr}/download");
        let id = mgr.start_download(&url, None).await.expect("start");
        let done = wait_for_state(&mgr, id, |s| matches!(s, DownloadState::Completed)).await;
        assert_eq!(done.filename, "invoice.pdf");
        assert_eq!(
            Path::new(&done.dest_path)
                .file_name()
                .and_then(|n| n.to_str()),
            Some("invoice.pdf")
        );
        assert_eq!(std::fs::read(&done.dest_path).expect("read saved"), payload);
        assert!(!dir.join("Unfinished download.part").exists());

        server.await.expect("server");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
