//! File dialogs of the window: where to save a page or a download.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axp_browser_proto::ShellControlCommand;

use super::handler::ShellApp;
use crate::app_events::{download_dir, wake_event_loop};
use crate::app_input::{save_as_dialog_request, save_page_dialog_request};
use crate::app_windows::{DirtyFlags, WindowCtx, persist_shell_settings_async};
use crate::file_dialog::{FileDialogRequest, spawn_native_file_dialog, write_saved_page_atomic};
use crate::interaction::PendingFileDialogKind;

impl ShellApp {
    pub(super) fn handle_file_dialog_result(&mut self, request_id: u64, path: Option<PathBuf>) {
        let mut matched_kind = None;
        for ctx in self.windows.values_mut() {
            if ctx.interaction.active_dialog_request == Some(request_id) {
                ctx.interaction.active_dialog_request = None;
                matched_kind = Some(
                    ctx.interaction
                        .active_dialog_kind
                        .take()
                        .unwrap_or(PendingFileDialogKind::ChangeDownloadDir),
                );
                break;
            }
        }
        if matched_kind.is_none() && self.interaction.active_dialog_request == Some(request_id) {
            self.interaction.active_dialog_request = None;
            matched_kind = Some(
                self.interaction
                    .active_dialog_kind
                    .take()
                    .unwrap_or(PendingFileDialogKind::ChangeDownloadDir),
            );
        }
        self.run_file_dialog_result(matched_kind, path);
        self.ask_next_download_place();
    }

    fn run_file_dialog_result(
        &mut self,
        kind: Option<PendingFileDialogKind>,
        path: Option<PathBuf>,
    ) {
        let (kind, chosen_path) = match (kind, path) {
            (Some(kind), Some(path)) => (kind, path),
            (Some(PendingFileDialogKind::PlaceDownload { id }), None) => {
                self.send_control_command(ShellControlCommand::CancelDownload { id });
                return;
            }
            _ => return,
        };
        let is_save = !matches!(kind, PendingFileDialogKind::ChangeDownloadDir);
        if let Some(dir) = chosen_path.parent().filter(|_| is_save) {
            self.last_save_dir = Some(dir.to_path_buf());
        }
        match kind {
            PendingFileDialogKind::ChangeDownloadDir => {
                let value = chosen_path.to_string_lossy().into_owned();
                self.state.settings.download_dir = Some(value.clone());
                persist_shell_settings_async(&self.state, self.settings_writer.as_ref());
                // The host decides where files go.
                self.send_control_command(ShellControlCommand::SettingsUpdate {
                    key: "download_dir".to_owned(),
                    value,
                });
                for ctx in self.windows.values_mut() {
                    ctx.mark_dirty_and_schedule(DirtyFlags::CHROME.union(DirtyFlags::A11Y));
                }
            }
            PendingFileDialogKind::PlaceDownload { id } => {
                self.send_control_command(ShellControlCommand::PlaceDownload {
                    id,
                    path: chosen_path.to_string_lossy().into_owned(),
                });
            }
            PendingFileDialogKind::SavePage => {
                let (title, url) = self
                    .state
                    .active_tab()
                    .map(|tab| (tab.title.clone(), tab.url.clone()))
                    .unwrap_or_else(|| ("Saved Page".to_owned(), "about:blank".to_owned()));
                let html = crate::file_dialog::build_saved_page_html(
                    &title,
                    &url,
                    &self.state.devtools.snapshot,
                );
                let err_sink = Arc::clone(&self.settings_errors);
                let wake = Arc::clone(&self.wake_proxy);
                let _ = std::thread::Builder::new()
                    .name("axp-save-page-write".to_owned())
                    .spawn(move || {
                        if let Err(err) = write_saved_page_atomic(&chosen_path, html.as_bytes()) {
                            err_sink
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .push_back(format!("Save page failed: {err}"));
                            wake_event_loop(&wake);
                        }
                    });
            }
        }
    }

    pub(super) fn spawn_save_page_dialog(&mut self, ctx: &mut WindowCtx) {
        self.spawn_save_dialog(
            ctx,
            PendingFileDialogKind::SavePage,
            save_page_dialog_request(),
        );
    }

    /// Ask for the place of the next download that waits, one dialog at a time.
    pub(super) fn ask_next_download_place(&mut self) {
        let is_focused = |ctx: &&WindowCtx| ctx.window.has_focus();
        let window = self.windows.values().find(is_focused);
        let window = window.or_else(|| self.windows.values().next());
        let Some(window_id) = window.map(|ctx| ctx.window.id()) else {
            return;
        };
        let is_busy = |ctx: &WindowCtx| ctx.interaction.active_dialog_request.is_some();
        if self.windows.values().any(is_busy) {
            return;
        }
        let Some((id, path)) = self.state.unplaced_downloads.pop_front() else {
            return;
        };
        let name = Path::new(&path).file_name().unwrap_or_default();
        let request = save_as_dialog_request(self.save_dir().join(name));
        if let Some(mut ctx) = self.windows.remove(&window_id) {
            self.spawn_save_dialog(
                &mut ctx,
                PendingFileDialogKind::PlaceDownload { id },
                request,
            );
            self.windows.insert(window_id, ctx);
        }
    }

    /// Return the directory that a save dialog opens: the last one, or the one for downloads.
    fn save_dir(&self) -> PathBuf {
        self.last_save_dir
            .clone()
            .unwrap_or_else(|| download_dir(&self.state))
    }

    fn spawn_save_dialog(
        &mut self,
        ctx: &mut WindowCtx,
        kind: PendingFileDialogKind,
        request: FileDialogRequest,
    ) {
        if ctx.interaction.active_dialog_request.is_some() {
            return;
        }
        let Some(proxy) = self.event_loop_proxy.clone() else {
            return;
        };
        let req_id = self.next_dialog_request_id;
        self.next_dialog_request_id = req_id.saturating_add(1);
        ctx.interaction.active_dialog_request = Some(req_id);
        ctx.interaction.active_dialog_kind = Some(kind);
        if let Err(err) = spawn_native_file_dialog(
            req_id,
            request,
            Some(&ctx.window),
            Arc::clone(&self.dialog_cancellation),
            proxy,
        ) {
            ctx.interaction.active_dialog_request = None;
            ctx.interaction.active_dialog_kind = None;
            self.init_error = Some(err);
        }
    }
}
