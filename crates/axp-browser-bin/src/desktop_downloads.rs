//! Download manager wiring for the live desktop shell host.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axp_browser_host::{
    DownloadManager, ProfileContext, ProfileKind, ProfileRegistry, RELEASE_PUBLIC_KEYS,
    ReceiptLedger, UpdateClient, UpdateClientConfig,
};
use axp_browser_net::{TransferBroker, TransferLimits};
use axp_browser_proto::{BrowserSettings, HostEvent, ShellControlCommand};
use tokio::sync::{Mutex, mpsc};

use crate::profile_storage::ProfileStorageLayout;

/// Active host-backed download manager handle and outbound host-event stream for a desktop session.
pub struct DesktopDownloads {
    /// Authoritative host download manager handling lifecycle commands.
    pub manager: Arc<Mutex<DownloadManager>>,
    /// Outbound [`HostEvent`] sender cloned for background subsystems (e.g. updater, crashes).
    pub event_tx: mpsc::Sender<HostEvent>,
    /// Outbound [`HostEvent`] stream forwarded to the viewer.
    pub event_rx: mpsc::Receiver<HostEvent>,
}

/// Return the default browser data directory of the current user.
pub(crate) fn default_desktop_data_dir() -> PathBuf {
    let crashes_dir = crate::panic_hook::default_crashes_dir(None);
    crashes_dir
        .parent()
        .map_or_else(|| crashes_dir.clone(), Path::to_path_buf)
}

/// Resolve the profile layout and persisted [`BrowserSettings`] for `profile_id` in `data_dir`.
pub(crate) fn load_desktop_profile_and_settings(
    data_dir: &Path,
    profile_id: &str,
) -> (Option<ProfileStorageLayout>, BrowserSettings) {
    let layout = match crate::profile_storage::prepare_profile_storage(data_dir, profile_id) {
        Ok(layout) => Some(layout),
        Err(err) => {
            eprintln!(
                "axp-browser desktop: profile `{profile_id}` is not writable: {err}; \
                 this session keeps no data"
            );
            None
        }
    };
    (
        layout,
        axp_browser_proto::load_settings(data_dir).unwrap_or_default(),
    )
}

/// Open the profile registry that owns cookies and web storage of the desktop session.
pub(crate) fn open_desktop_profile_registry(
    data_dir: &Path,
    layout: Option<&ProfileStorageLayout>,
    profile_id: &str,
) -> Result<Arc<ProfileRegistry>, String> {
    let Some(layout) = layout else {
        return ProfileRegistry::in_memory(profile_id)
            .map(Arc::new)
            .map_err(|err| err.to_string());
    };
    let (cookie_jar, web_storage) = open_desktop_cookie_and_storage(layout, profile_id);
    let receipts = ReceiptLedger::in_memory().map_err(|err| err.to_string())?;
    let transfers = TransferBroker::new(layout.transfers_dir.clone(), TransferLimits::default())
        .map_err(|err| format!("failed to open transfer directory: {err}"))?;
    let context = ProfileContext::from_parts(
        profile_id.to_owned(),
        ProfileKind::Persistent,
        cookie_jar,
        web_storage,
        Arc::new(receipts),
        Arc::new(Mutex::new(transfers)),
        layout.transfers_dir.join("uploads"),
        Some(layout.profile_dir.clone()),
    );
    Ok(Arc::new(ProfileRegistry::with_default_context(
        Some(data_dir.to_path_buf()),
        Arc::new(context),
    )))
}

/// Construct a [`DesktopDownloads`] handle sharing the host's authoritative [`DownloadManager`].
#[cfg(test)]
pub(crate) fn create_host_backed_downloads(
    manager: Arc<Mutex<DownloadManager>>,
) -> DesktopDownloads {
    let (event_tx, event_rx) = mpsc::channel(64);
    DesktopDownloads {
        manager,
        event_tx,
        event_rx,
    }
}

/// Dispatch download lifecycle [`ShellControlCommand`] variants to `manager`.
///
/// Returns `true` when `cmd` was a download control command (whether it succeeded or logged an
/// error), or `false` if the caller should handle `cmd` otherwise.
pub(crate) async fn handle_download_control(
    cmd: &ShellControlCommand,
    manager: &Arc<Mutex<DownloadManager>>,
) -> bool {
    if !matches!(
        cmd,
        ShellControlCommand::PauseDownload { .. }
            | ShellControlCommand::ResumeDownload { .. }
            | ShellControlCommand::CancelDownload { .. }
            | ShellControlCommand::RetryDownload { .. }
            | ShellControlCommand::PlaceDownload { .. }
            | ShellControlCommand::ClearDownloads
            | ShellControlCommand::OpenDownloadFolder { .. }
    ) {
        return false;
    }
    if let ShellControlCommand::OpenDownloadFolder { id } = cmd {
        open_download_folder(*id, manager).await;
        return true;
    }
    let guard = manager.lock().await;
    let res = match cmd {
        ShellControlCommand::PauseDownload { id } => guard.pause(*id).await,
        ShellControlCommand::ResumeDownload { id } => guard.resume(*id).await,
        ShellControlCommand::CancelDownload { id } => guard.cancel(*id).await,
        ShellControlCommand::RetryDownload { id } => guard.retry(*id).await,
        ShellControlCommand::PlaceDownload { id, path } => {
            let placed = guard.place(*id, path.into()).await;
            if placed.is_err() {
                // The person sees a canceled download, not one that waits forever.
                let _ = guard.cancel(*id).await;
            }
            placed
        }
        ShellControlCommand::ClearDownloads => guard.clear_finished().await,
        _ => return false,
    };
    drop(guard);
    if let Err(err) = res {
        eprintln!("axp-browser desktop: download command {cmd:?} failed: {err}");
    }
    true
}

async fn open_download_folder(id: u64, manager: &Arc<Mutex<DownloadManager>>) {
    let items = manager.lock().await.list().await;
    let Some(item) = items.into_iter().find(|d| d.id == id) else {
        return;
    };
    let dest = PathBuf::from(&item.dest_path);
    let Some(parent) = dest.parent() else {
        return;
    };
    if axp_browser_proto::check_path_not_symlink(parent).is_err() || !parent.is_dir() {
        return;
    }
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(target_os = "windows") {
        "explorer"
    } else {
        "xdg-open"
    };
    if let Err(err) = std::process::Command::new(opener).arg(parent).spawn() {
        eprintln!("axp-browser desktop: open download folder failed: {err}");
    }
}

/// Apply the staged update archive when `requested` is `true` and an archive is present.
pub(crate) async fn apply_pending_update_if_staged(requested: bool, profile_dir: Option<&Path>) {
    if !requested {
        return;
    }
    let updates_dir = profile_dir
        .map(|d| d.join("updates"))
        .unwrap_or_else(|| std::env::temp_dir().join("axp-browser-updates"));
    let res = tokio::task::spawn_blocking(move || apply_staged_update_sync(&updates_dir)).await;
    match res {
        Ok(Ok(true)) => eprintln!("axp-browser desktop: staged update applied"),
        Ok(Ok(false)) => {}
        Ok(Err(err)) => eprintln!("axp-browser desktop: staged update apply failed: {err}"),
        Err(err) => eprintln!("axp-browser desktop: staged update task failed: {err}"),
    }
}

fn apply_staged_update_sync(updates_dir: &Path) -> Result<bool, String> {
    let Ok(entries) = std::fs::read_dir(updates_dir) else {
        return Ok(false);
    };
    let Some(archive) = entries.flatten().map(|e| e.path()).find(|p| {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        p.is_file() && (name.ends_with(".tar.gz") || name.ends_with(".zip"))
    }) else {
        return Ok(false);
    };
    let staging = updates_dir.join("extracted");
    let _ = std::fs::remove_dir_all(&staging);
    const MAX_BYTES: u64 = 512 * 1024 * 1024;
    const MAX_FILES: usize = 64;
    let is_zip = archive
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with(".zip"));
    let extracted = if is_zip {
        axp_browser_host::extract_zip_safe(&archive, &staging, MAX_BYTES, MAX_FILES)
    } else {
        axp_browser_host::extract_tar_gz_safe(&archive, &staging, MAX_BYTES, MAX_FILES)
    }
    .map_err(|err| err.to_string())?;
    let bin_name = if cfg!(target_os = "windows") {
        "axp-browser.exe"
    } else {
        "axp-browser"
    };
    let Some(extracted_bin) = extracted
        .into_iter()
        .find(|p| p.file_name().and_then(|n| n.to_str()) == Some(bin_name))
    else {
        return Err(format!("staged archive missing {bin_name}"));
    };
    let current_exe = std::env::current_exe().map_err(|err| err.to_string())?;
    axp_browser_host::apply_staged_binary(&extracted_bin, &current_exe)
        .map_err(|err| err.to_string())?;
    Ok(true)
}

fn parse_hex_key_32(hex: &str) -> Option<[u8; 32]> {
    let hex = hex.trim();
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let idx = i * 2;
        *slot = u8::from_str_radix(hex.get(idx..idx + 2)?, 16).ok()?;
    }
    Some(out)
}

/// Spawn a background update check task if enabled and configured with a manifest URL and keyring.
///
/// Returns `None` immediately with zero network calls when `settings.check_for_updates` is `false`,
/// when `AXP_UPDATE_MANIFEST_URL` is unset/empty, or when no trusted signing keys are configured.
pub(crate) fn spawn_desktop_update_checker(
    settings: &BrowserSettings,
    profile_dir: Option<&Path>,
    event_tx: mpsc::Sender<HostEvent>,
) -> Option<tokio::task::JoinHandle<()>> {
    if !settings.check_for_updates {
        return None;
    }
    let manifest_url = std::env::var("AXP_UPDATE_MANIFEST_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())?;
    let mut public_keys: Vec<(String, [u8; 32])> = RELEASE_PUBLIC_KEYS
        .iter()
        .map(|(id, key)| ((*id).to_string(), *key))
        .collect();
    if let Ok(hex) = std::env::var("AXP_UPDATE_PUBKEY_HEX")
        && let Some(key) = parse_hex_key_32(&hex)
    {
        public_keys.push(("env".to_string(), key));
    }
    if public_keys.is_empty() {
        return None;
    }
    let updates_dir = profile_dir
        .map(|d| d.join("updates"))
        .unwrap_or_else(|| std::env::temp_dir().join("axp-browser-updates"));
    let config = UpdateClientConfig {
        updates_dir,
        manifest_url,
        public_keys,
    };
    let client = match UpdateClient::new(config) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("axp-browser desktop: update client init failed: {err}");
            return None;
        }
    };
    Some(tokio::spawn(async move {
        if let Err(err) = client
            .check_and_stage(env!("CARGO_PKG_VERSION"), "alpha", true, Some(&event_tx))
            .await
        {
            eprintln!("axp-browser desktop: update check failed: {err}");
        }
    }))
}

fn open_desktop_cookie_and_storage(
    layout: &ProfileStorageLayout,
    profile_id: &str,
) -> (
    Arc<std::sync::Mutex<axp_browser_net::CookieJar>>,
    Option<Arc<axp_browser_net::PartitionedStorage>>,
) {
    let cookies_path = &layout.cookies_path;
    let jar = match axp_browser_net::CookieJar::open_persistent(cookies_path, profile_id) {
        Ok(jar) => jar,
        Err(err) => {
            eprintln!(
                "axp-browser desktop: failed to open persistent cookie jar at {}: {err}; falling back to in-memory",
                cookies_path.display()
            );
            axp_browser_net::CookieJar::new()
        }
    };
    let storage_path = &layout.webstorage_path;
    let storage = match axp_browser_net::PartitionedStorage::open(storage_path) {
        Ok(storage) => Some(Arc::new(storage)),
        Err(err) => {
            eprintln!(
                "axp-browser desktop: failed to open persistent web storage at {}: {err}; web storage disabled",
                storage_path.display()
            );
            None
        }
    };
    (Arc::new(std::sync::Mutex::new(jar)), storage)
}

pub(crate) fn open_desktop_durable_store(
    profile_dir: Option<&Path>,
) -> Option<Arc<axp_browser_host::BrowserStore>> {
    profile_dir.and_then(|dir| {
        let session_store_path = dir.join("session.redb");
        match axp_browser_host::BrowserStore::open(&session_store_path) {
            Ok(store) => Some(Arc::new(store)),
            Err(err) => {
                eprintln!(
                    "axp-browser desktop: failed to open durable session store at {}: {err}; falling back to in-memory",
                    session_store_path.display()
                );
                None
            }
        }
    })
}

pub(crate) fn build_desktop_options(
    profile_dir: Option<&Path>,
    profile_id: &str,
    allow_loopback: bool,
    event_tx: &mpsc::Sender<HostEvent>,
) -> axp_browser_host::BrowserServerOptions {
    axp_browser_host::BrowserServerOptions {
        durable_store: open_desktop_durable_store(profile_dir),
        artifact_dir: profile_dir.map(|dir| dir.join("artifacts")),
        state_dir: profile_dir.map(|dir| dir.join("axp-state")),
        default_profile_id: profile_id.to_owned(),
        allow_loopback_downloads: allow_loopback,
        download_dir: Some(axp_browser_host::resolve_default_download_dir(None)),
        chrome_frame_renderer: Some(crate::shell_chrome_renderer::shell_chrome_frame_renderer()),
        download_event_tx: Some(event_tx.clone()),
        ..axp_browser_host::BrowserServerOptions::default()
    }
}
