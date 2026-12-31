//! [`ShellApp`] state, multi-window creation, `ApplicationHandler`, and `run_desktop_shell`.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use browsr_present::{DamageRect, ViewerInputEvent, ViewportTransform};
use browsr_proto::ShellControlCommand;
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::ModifiersState;
use winit::window::{CursorIcon, WindowId};

use crate::a11y::{
    ShellA11yActionHandler, ShellA11yActivationHandler, ShellA11yDeactivationHandler,
    build_chrome_a11y_tree_with_size, create_accesskit_adapter_direct,
};
use crate::app_events::{
    UserEventOutcome, apply_user_event, compute_viewport_size, drain_async_feedback,
    flush_sideband_inputs, wake_event_loop,
};
use crate::app_input::save_page_dialog_request;
use crate::app_windows::{
    DirtyFlags, FrameCompositeIo, MAX_SECONDARY_WINDOWS, ShellLaunchConfig, TransportState,
    WindowCtx, build_browsr_window_attributes, composite_and_upload_frame,
    display_refresh_interval, init_window_gpu_surface, render_window_frame,
    resolved_control_endpoint, resolved_sideband_endpoint, sync_window_theme, update_a11y_snapshot,
};
use crate::control::{
    CanceledTargets, ControlCommandOutcome, ControlSender, PendingCommand, PendingCommandTracker,
};
use crate::error::ShellError;
use crate::exceptions::{TOAST_DEFAULT_MS, ToastItem, ToastKind};
use crate::file_dialog::{
    FileDialogBackend, FileDialogCancellation, OsFileDialogBackend, build_fallback_page_html,
    write_saved_page_atomic,
};
use crate::gpu::GpuSharedContext;
use crate::gpu::sdf::SceneDrawList;
use crate::interaction::UiInteractionState;
use crate::model::ShellState;
use crate::shell::layout::ShellLayout;
use crate::sideband_bridge::{ShellUserEvent, SidebandBridgeHandle};
use crate::text_input::SystemClipboard;
use crate::window_manager::{ShellWindowId, WindowManager};

const CARET_BLINK_INTERVAL: Duration = Duration::from_millis(530);

/// Cross-OS `winit` `ApplicationHandler` owning shell state, multi-window contexts, and shared GPU.
pub struct ShellApp {
    pub(super) config: ShellLaunchConfig,
    /// In-memory desktop shell state (`Profile -> Workspace -> Tab`).
    pub state: ShellState,
    pub(super) window_manager: WindowManager,
    file_dialog: Box<dyn FileDialogBackend>,
    pub(super) dialog_cancellation: Arc<FileDialogCancellation>,
    /// Directory of the last file that the person saved with a dialog.
    pub(super) last_save_dir: Option<PathBuf>,
    pub(super) clipboard: SystemClipboard,
    pub(super) shared_gpu: Option<Arc<GpuSharedContext>>,
    pub(super) windows: HashMap<WindowId, WindowCtx>,
    pub(super) primary_window_id: Option<WindowId>,
    pub(super) event_loop_proxy: Option<EventLoopProxy<ShellUserEvent>>,
    pub(super) wake_proxy: Arc<Mutex<Option<EventLoopProxy<ShellUserEvent>>>>,
    pub(super) sideband: Option<SidebandBridgeHandle>,
    pub(super) control_sender: Option<ControlSender>,
    pub(super) canceled_targets: Arc<Mutex<CanceledTargets>>,
    pub(super) pending_commands: PendingCommandTracker,
    pub(super) control_outcomes: Arc<Mutex<VecDeque<ControlCommandOutcome>>>,
    pub(super) settings_errors: Arc<Mutex<VecDeque<String>>>,
    pub(super) a11y_actions: Arc<Mutex<VecDeque<(WindowId, accesskit::ActionRequest)>>>,
    transport_state: TransportState,
    pub(super) modifiers: ModifiersState,
    transform: ViewportTransform,
    pub(super) latest_web_frame: Option<(u32, u32, DamageRect, Arc<[u8]>)>,
    pub(super) pane_frames: HashMap<u64, crate::shell::pane_presentation::PaneFrameEntry>,
    pub(super) web_pane_valid: bool,
    web_pane_generation: u64,
    last_uploaded_generation: Option<u64>,
    last_layout: Option<ShellLayout>,
    dirty: DirtyFlags,
    last_upload_skipped: bool,
    pub(super) interaction: UiInteractionState,
    pub(super) system_dark: bool,
    pub(super) ime_preedit_active: bool,
    pub(super) last_a11y_tree: Option<(u64, accesskit::TreeUpdate)>,
    pub(super) pending_inputs: Vec<ViewerInputEvent>,
    pub(super) page_input: crate::app_input::PageInputState,
    pub(super) page_area: Option<super::page_area::SentPageArea>,
    pub(super) page_focus: super::page_focus::PageFocus,
    pub(super) page_buttons: super::page_mouse::PageButtons,
    pub(super) next_dialog_request_id: u64,
    pub(super) host_revision: u64,
    pub(super) render_pass_count: u64,
    pub(super) skipped_present_retry: bool,
    pub(super) next_caret_blink: Option<Instant>,
    pub(super) init_error: Option<ShellError>,
}

impl ShellApp {
    /// Construct a new [`ShellApp`] from `config`.
    #[must_use]
    pub fn new(config: ShellLaunchConfig) -> Self {
        let host_backed = config.sideband_socket.is_some()
            || config.sideband_endpoint.is_some()
            || config.control_socket.is_some()
            || config.control_endpoint.is_some();
        let mut state = if host_backed {
            ShellState::new_host_backed_for_profile(&config.profile)
        } else {
            ShellState::new(&config.profile, config.initial_url.as_deref())
        };
        state.data_dir = config.data_dir.clone();
        if host_backed && let Some(url) = &config.initial_url {
            state.reconcile_host_tabs(&[(1, "Loading".to_owned(), url.clone())], Some(1));
        }
        let mut window_manager = WindowManager::new();
        window_manager.create_window(&config.profile, config.initial_url.as_deref());
        let interaction = UiInteractionState::settled_for(&state);
        let transform = ViewportTransform {
            viewport_revision: 1,
            scale: 1.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
            width: config.width,
            height: config.height,
        };
        let wake_proxy: Arc<Mutex<Option<EventLoopProxy<ShellUserEvent>>>> =
            Arc::new(Mutex::new(None));
        let settings_errors = Arc::new(Mutex::new(VecDeque::new()));

        Self {
            config,
            state,
            window_manager,
            file_dialog: Box::new(OsFileDialogBackend),
            dialog_cancellation: Arc::new(FileDialogCancellation::new()),
            last_save_dir: None,
            clipboard: SystemClipboard::new_graceful(),
            shared_gpu: None,
            windows: HashMap::new(),
            primary_window_id: None,
            event_loop_proxy: None,
            wake_proxy,
            sideband: None,
            control_sender: None,
            canceled_targets: Arc::new(Mutex::new(CanceledTargets::default())),
            pending_commands: PendingCommandTracker::default(),
            control_outcomes: Arc::new(Mutex::new(VecDeque::new())),
            settings_errors,
            a11y_actions: Arc::new(Mutex::new(VecDeque::new())),
            transport_state: TransportState::Connected,
            modifiers: ModifiersState::empty(),
            transform,
            latest_web_frame: None,
            pane_frames: HashMap::new(),
            web_pane_valid: false,
            web_pane_generation: 0,
            last_uploaded_generation: None,
            last_layout: None,
            dirty: DirtyFlags::ALL,
            last_upload_skipped: false,
            interaction,
            system_dark: true,
            ime_preedit_active: false,
            last_a11y_tree: None,
            pending_inputs: Vec::new(),
            page_input: crate::app_input::PageInputState::default(),
            page_area: None,
            page_focus: Default::default(),
            page_buttons: Default::default(),
            next_dialog_request_id: 1,
            host_revision: 0,
            render_pass_count: 0,
            skipped_present_retry: false,
            next_caret_blink: None,
            init_error: None,
        }
    }

    /// Borrow the latest AccessKit [`accesskit::TreeUpdate`] built from chrome state.
    #[must_use]
    pub fn latest_a11y_tree(&self) -> Option<(u64, &accesskit::TreeUpdate)> {
        self.last_a11y_tree.as_ref().map(|(id, tree)| (*id, tree))
    }

    /// Replace the active [`FileDialogBackend`] (used by tests to inject mocks).
    pub fn set_file_dialog_backend(&mut self, backend: Box<dyn FileDialogBackend>) {
        self.file_dialog = backend;
    }

    /// Borrow the multi-window [`WindowManager`].
    #[must_use]
    pub fn window_manager(&self) -> &WindowManager {
        &self.window_manager
    }

    /// Borrow the current presentation sideband [`TransportState`].
    #[must_use]
    pub fn transport_state(&self) -> &TransportState {
        &self.transport_state
    }

    /// Borrow the current coalesced [`DirtyFlags`] for headless/unit inspection.
    #[must_use]
    pub const fn dirty_flags(&self) -> DirtyFlags {
        self.dirty
    }

    /// Return the total number of frame render/composite passes executed.
    #[must_use]
    pub const fn render_pass_count(&self) -> u64 {
        self.render_pass_count
    }

    /// Open a new independent window entry in [`WindowManager`] for the active profile.
    pub fn open_new_window(&mut self) -> ShellWindowId {
        let profile = self.state.active_profile_id.clone();
        self.window_manager.create_window(&profile, None)
    }

    /// Present the save-page file picker and atomically persist the active page snapshot.
    pub fn trigger_save_page_dialog(&mut self) -> Result<Option<PathBuf>, ShellError> {
        let req = save_page_dialog_request();
        let Some(path) = self.file_dialog.pick(&req)? else {
            return Ok(None);
        };
        let (title, url) = self
            .state
            .active_tab()
            .map(|tab| (tab.title.as_str(), tab.url.as_str()))
            .unwrap_or(("Saved Page", "about:blank"));
        let html = build_fallback_page_html(title, url);
        write_saved_page_atomic(&path, html.as_bytes())?;
        Ok(Some(path))
    }

    /// Return `true` when the most recent `composite_and_upload` skipped upload.
    #[must_use]
    pub fn last_upload_skipped(&self) -> bool {
        self.last_upload_skipped
    }

    /// Run a headless frame composite check, skipping rasterization when nothing is dirty.
    pub fn composite_and_upload(&mut self) -> Result<(), ShellError> {
        let web_dirty = self.last_uploaded_generation != Some(self.web_pane_generation);
        let chrome_dirty = self.dirty.contains(DirtyFlags::CHROME)
            || self.dirty.contains(DirtyFlags::OVERLAY)
            || self.dirty.contains(DirtyFlags::SURFACE_RESIZE);
        if !chrome_dirty && !web_dirty && self.last_layout.is_some() {
            self.last_upload_skipped = true;
            return Ok(());
        }
        let web_pane_only = !chrome_dirty && self.last_layout.is_some() && web_dirty;
        let web_slice = self
            .latest_web_frame
            .as_ref()
            .map(|(w, h, _, rgba)| (*w, *h, rgba.as_ref()));
        let web_panes: Vec<(u64, u32, u32, &[u8])> = self
            .pane_frames
            .iter()
            .map(|(&id, e)| (id, e.width, e.height, e.rgba.as_ref()))
            .collect();
        let mut frame_io = FrameCompositeIo {
            state: &mut self.state,
            interaction: &mut self.interaction,
            transform: &self.transform,
            layout_revision: 1,
            system_dark: self.system_dark,
            latest_web_frame: web_slice,
            web_panes: &web_panes,
            last_layout: &mut self.last_layout,
            gpu: None,
            web_pane_only,
        };
        let uploaded = composite_and_upload_frame(&mut frame_io)?;
        self.dirty.remove(
            DirtyFlags::CHROME
                .union(DirtyFlags::OVERLAY)
                .union(DirtyFlags::CONTENT)
                .union(DirtyFlags::SURFACE_RESIZE),
        );
        if self.dirty.contains(DirtyFlags::A11Y) {
            update_a11y_snapshot(&self.state, None, &self.transform, &mut self.last_a11y_tree);
            self.dirty.remove(DirtyFlags::A11Y);
        }
        self.last_uploaded_generation = Some(self.web_pane_generation);
        self.last_upload_skipped = !uploaded;
        self.render_pass_count = self.render_pass_count.saturating_add(1);
        Ok(())
    }

    /// Attach an [`EventLoopProxy`] used to receive frames from a background sideband bridge.
    pub fn set_event_loop_proxy(&mut self, proxy: EventLoopProxy<ShellUserEvent>) {
        *self
            .wake_proxy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(proxy.clone());
        self.event_loop_proxy = Some(proxy);
    }

    /// Drain queued [`ViewerInputEvent`] items translated from window events.
    pub fn drain_inputs(&mut self) -> Vec<ViewerInputEvent> {
        std::mem::take(&mut self.pending_inputs)
    }

    /// Return and clear any fatal initialization error captured inside event callbacks.
    pub fn take_init_error(&mut self) -> Option<ShellError> {
        self.init_error.take()
    }

    /// Apply a headless pointer move (coalescing hover state without rasterizing or setting `A11Y`).
    pub fn record_headless_pointer_move(&mut self, css_x: f32, css_y: f32) -> bool {
        let changed = self.interaction.update_hover_from_hit_map((css_x, css_y));
        if changed {
            self.dirty.insert(DirtyFlags::CHROME);
        }
        changed
    }

    pub(super) fn flush_inputs_to_sideband(&mut self) {
        for cmd in self.state.drain_control_commands() {
            self.send_control_command(cmd);
        }
        self.queue_page_focus();
        flush_sideband_inputs(self.sideband.as_ref(), &mut self.pending_inputs);
    }

    fn spawn_sideband_if_configured(&mut self) {
        if self.sideband.is_some() {
            return;
        }
        let (Some(endpoint), Some(token), Some(proxy)) = (
            resolved_sideband_endpoint(&self.config),
            self.config.surface_token.clone(),
            self.event_loop_proxy.clone(),
        ) else {
            return;
        };
        match SidebandBridgeHandle::spawn_endpoint(endpoint, token, proxy) {
            Ok(handle) => {
                self.transport_state = TransportState::Connected;
                self.sideband = Some(handle);
            }
            Err(err) => self.init_error = Some(err),
        }
    }

    pub(super) fn record_pane_frame(&mut self, event: &ShellUserEvent) {
        if let ShellUserEvent::Frame {
            tab_id,
            width,
            height,
            damage,
            rgba,
            ..
        } = event
            && !rgba.is_empty()
        {
            let key = if *tab_id == 0 {
                self.state.active_tab().map_or(0, |t| t.tab_id)
            } else {
                *tab_id
            };
            crate::shell::pane_presentation::record_pane_frame_entry(
                &mut self.pane_frames,
                key,
                *width,
                *height,
                *damage,
                Arc::clone(rgba),
            );
        }
    }

    pub(super) fn prune_pane_frames(&mut self) {
        if let Some(ws) = self.state.active_workspace() {
            let live: std::collections::HashSet<u64> = ws.tabs.iter().map(|t| t.tab_id).collect();
            self.pane_frames
                .retain(|id, _| *id == 0 || live.contains(id));
        }
    }

    pub(super) fn send_control_command(&mut self, command: ShellControlCommand) {
        match &command {
            ShellControlCommand::CloseTab { tab_id } => {
                self.canceled_targets
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .cancel_tab(*tab_id);
                if self.state.active_tab().is_some_and(|t| t.tab_id == *tab_id) {
                    self.latest_web_frame = None;
                    self.web_pane_valid = false;
                }
            }
            ShellControlCommand::ActivateTab { tab_id }
                if self.state.active_tab().is_none_or(|t| t.tab_id != *tab_id) =>
            {
                self.latest_web_frame = None;
                self.web_pane_valid = false;
            }
            _ => {}
        }
        let kind = command.kind_name();
        if self.control_sender.is_none() {
            let endpoint = resolved_control_endpoint(&self.config);
            let token = self.config.control_token.clone();
            let outcomes = Arc::clone(&self.control_outcomes);
            let wake = Arc::clone(&self.wake_proxy);
            self.control_sender = ControlSender::spawn_with_callbacks(
                endpoint,
                token,
                Arc::clone(&self.canceled_targets),
                Some(Arc::new(move |outcome| {
                    outcomes
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push_back(outcome);
                    wake_event_loop(&wake);
                })),
            );
        }
        if let Some(sender) = self.control_sender.as_ref() {
            let command_id = sender.send(command);
            self.pending_commands.record(PendingCommand {
                command_id,
                command_kind: kind,
                expected_uri: None,
                base_revision: self.host_revision,
                sent_at: Instant::now(),
            });
        }
    }

    pub(super) fn create_window_ctx(
        &mut self,
        event_loop: &ActiveEventLoop,
        shell_window_id: ShellWindowId,
    ) -> Result<WindowId, ShellError> {
        let attrs = build_browsr_window_attributes(self.config.width, self.config.height);
        let window = Arc::new(
            event_loop
                .create_window(attrs)
                .map_err(|err| ShellError::WindowInit(err.to_string()))?,
        );
        let win_id = window.id();
        sync_window_theme(&window, &self.state, self.system_dark);

        let scale = window.scale_factor() as f32;
        let phys = window.inner_size();
        let valid_scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let (css_w, css_h) = compute_viewport_size(phys.width, phys.height, valid_scale);
        let transform = ViewportTransform {
            viewport_revision: 1,
            scale: valid_scale,
            scroll_x: 0.0,
            scroll_y: 0.0,
            width: css_w.max(1),
            height: css_h.max(1),
        };
        let init_tree = build_chrome_a11y_tree_with_size(
            &self.state,
            "Browsr",
            transform.width,
            transform.height,
        );
        let actions_sink = Arc::clone(&self.a11y_actions);
        let a11y_wake = Arc::clone(&self.wake_proxy);
        let accesskit = create_accesskit_adapter_direct(
            event_loop,
            &window,
            ShellA11yActivationHandler::new(move || Some(init_tree.clone())),
            ShellA11yActionHandler::new(move |req| {
                actions_sink
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push_back((win_id, req));
                wake_event_loop(&a11y_wake);
            }),
            ShellA11yDeactivationHandler::new(|| {}),
        )
        .ok();

        let gpu = init_window_gpu_surface(&mut self.shared_gpu, Arc::clone(&window));
        let mut ctx = WindowCtx {
            shell_window_id,
            gpu,
            accesskit,
            interaction: UiInteractionState::settled_for(&self.state),
            dirty: DirtyFlags::ALL,
            transform,
            layout_revision: 1,
            last_layout: None,
            last_cursor: CursorIcon::Default,
            hides_cursor: false,
            last_pointer_phys: (0.0, 0.0),
            redraw_scheduled: false,
            visible: false,
            occluded: false,
            focused: true,
            pending_physical_size: None,
            last_ime_allowed: false,
            last_ime_area: None,
            last_titlebar_click: None,
            last_omnibox_click: None,
            omnibox_dragging: false,
            last_home_search_click: None,
            home_search_dragging: false,
            split_dragging: false,
            split_drag: crate::shell::pane_presentation::DividerDragCoalescer::default(),
            pane_input: crate::shell::pane_presentation::PaneInputState::default(),
            pinch_delta_accum: 0.0,
            cached_scene: SceneDrawList::new(phys.width.max(1), phys.height.max(1)),
            window,
        };
        let _ = render_window_frame(
            &mut self.state,
            &mut ctx,
            self.system_dark,
            self.latest_web_frame.as_ref(),
            &mut self.pane_frames,
            &mut self.web_pane_valid,
            self.sideband.as_ref(),
            &mut self.last_a11y_tree,
            &mut self.render_pass_count,
            &mut self.skipped_present_retry,
        );
        self.sync_page_area(&ctx);
        ctx.window.set_visible(true);
        ctx.visible = true;
        ctx.schedule_redraw();
        self.windows.insert(win_id, ctx);
        Ok(win_id)
    }

    pub(super) fn spawn_secondary_window(&mut self, event_loop: &ActiveEventLoop) {
        if self.windows.len() > MAX_SECONDARY_WINDOWS {
            self.init_error = Some(ShellError::WindowInit(format!(
                "secondary window limit reached (max {MAX_SECONDARY_WINDOWS})"
            )));
            return;
        }
        let sw_id = self.open_new_window();
        if let Err(err) = self.create_window_ctx(event_loop, sw_id) {
            self.window_manager.close_window(sw_id);
            self.init_error = Some(err);
        }
    }
}

impl ApplicationHandler<ShellUserEvent> for ShellApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if !self.windows.is_empty() {
            return;
        }
        let primary_sw = self
            .window_manager
            .active_window_id()
            .unwrap_or(ShellWindowId(1));
        match self.create_window_ctx(event_loop, primary_sw) {
            Ok(win_id) => {
                self.primary_window_id = Some(win_id);
                self.spawn_sideband_if_configured();
                if self.init_error.is_some() {
                    event_loop.exit();
                }
            }
            Err(err) => {
                self.init_error = Some(err);
                event_loop.exit();
            }
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: ShellUserEvent) {
        if let ShellUserEvent::FileDialogResult { request_id, path } = event {
            self.handle_file_dialog_result(request_id, path);
            return;
        }
        self.record_pane_frame(&event);
        let mut chrome_dirty = false;
        let has_layout = self.windows.values().any(|c| c.last_layout.is_some());
        let outcome = apply_user_event(
            event,
            &mut self.latest_web_frame,
            &mut self.web_pane_generation,
            &mut self.web_pane_valid,
            &mut self.state,
            has_layout,
            &mut chrome_dirty,
            &mut self.interaction.active_dialog_request,
            &mut self.pending_commands,
            &mut self.host_revision,
        );
        self.prune_pane_frames();
        self.flush_inputs_to_sideband();
        match outcome {
            UserEventOutcome::None => {}
            UserEventOutcome::CloseWindow => {
                self.windows.clear();
                self.sideband = None;
                self.control_sender = None;
                event_loop.exit();
            }
            UserEventOutcome::Redraw { a11y_dirty } => {
                let mut flags = DirtyFlags::CONTENT;
                if chrome_dirty {
                    flags.insert(DirtyFlags::CHROME.union(DirtyFlags::OVERLAY));
                }
                if a11y_dirty {
                    flags.insert(DirtyFlags::A11Y);
                }
                for ctx in self.windows.values_mut() {
                    ctx.mark_dirty_and_schedule(flags);
                }
            }
            UserEventOutcome::CopyText { text, is_selection } => {
                self.keep_copied_text(&text, is_selection);
            }
            UserEventOutcome::PasteSelection => self.paste_selection(),
            UserEventOutcome::AskDownloadPlace => self.ask_next_download_place(),
            UserEventOutcome::PageMenu(menu) => self.show_page_menu(&menu),
            UserEventOutcome::CursorChanged(cursor) => {
                for ctx in self.windows.values_mut() {
                    ctx.interaction.renderer_cursor = cursor;
                    ctx.refresh_cursor();
                }
            }
            UserEventOutcome::WakeAsyncFeedback => {
                let (dirty, cmds) = drain_async_feedback(
                    &mut self.state,
                    &mut self.pending_commands,
                    &self.control_outcomes,
                    &self.settings_errors,
                    &self.a11y_actions,
                );
                for cmd in cmds {
                    self.send_control_command(cmd);
                }
                if dirty {
                    for ctx in self.windows.values_mut() {
                        ctx.mark_dirty_and_schedule(
                            DirtyFlags::CHROME
                                .union(DirtyFlags::OVERLAY)
                                .union(DirtyFlags::A11Y),
                        );
                    }
                }
            }
            UserEventOutcome::Disconnected(reason) => {
                self.sideband = None;
                self.transport_state = TransportState::Disconnected(reason.clone());
                self.state.toasts.push(ToastItem {
                    kind: ToastKind::Notification,
                    message: format!("Host disconnected: {reason}"),
                    action_label: None,
                    action_route: None,
                    remaining_ms: TOAST_DEFAULT_MS,
                });
                for ctx in self.windows.values_mut() {
                    ctx.mark_dirty_and_schedule(DirtyFlags::OVERLAY.union(DirtyFlags::A11Y));
                }
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        if let Some(ctx) = self.windows.get_mut(&window_id)
            && let Some(adapter) = ctx.accesskit.as_mut()
        {
            adapter.process_event(&ctx.window, &event);
        }
        if !self.handle_lifecycle_event(event_loop, window_id, &event) {
            self.handle_input_event(event_loop, window_id, event);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.sync_page_focus();
        if self.skipped_present_retry {
            self.skipped_present_retry = false;
            let interval = self
                .primary_window_id
                .and_then(|id| self.windows.get(&id))
                .map_or(Duration::from_millis(16), |c| {
                    display_refresh_interval(&c.window)
                });
            event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + interval));
            for ctx in self.windows.values_mut() {
                if ctx.visible {
                    ctx.schedule_redraw();
                }
            }
        } else if (self.state.omnibox.focused || self.state.home_search.focused)
            && self.windows.values().any(|c| c.focused)
        {
            let now = Instant::now();
            let deadline = match self.next_caret_blink {
                Some(dl) if now >= dl => {
                    for ctx in self.windows.values_mut() {
                        if ctx.focused && ctx.visible {
                            ctx.interaction.caret_visible = !ctx.interaction.caret_visible;
                            ctx.mark_dirty_and_schedule(DirtyFlags::CHROME);
                        }
                    }
                    let next = now + CARET_BLINK_INTERVAL;
                    self.next_caret_blink = Some(next);
                    next
                }
                Some(dl) => dl,
                None => {
                    let next = now + CARET_BLINK_INTERVAL;
                    self.next_caret_blink = Some(next);
                    next
                }
            };
            event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
        } else {
            self.next_caret_blink = None;
            for ctx in self.windows.values_mut() {
                ctx.interaction.caret_visible = true;
            }
            event_loop.set_control_flow(ControlFlow::Wait);
        }
        self.schedule_drag_step(event_loop);
    }
}

/// Launch the cross-OS desktop shell window and run its event loop until closed.
pub fn run_desktop_shell(config: ShellLaunchConfig) -> Result<(), ShellError> {
    let event_loop = EventLoop::<ShellUserEvent>::with_user_event()
        .build()
        .map_err(|err| ShellError::WindowInit(err.to_string()))?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();
    let mut app = ShellApp::new(config);
    app.set_event_loop_proxy(proxy);
    event_loop
        .run_app(&mut app)
        .map_err(|err| ShellError::WindowInit(err.to_string()))?;
    if let Some(err) = app.take_init_error() {
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_config_debug_redacts_tokens() {
        let cfg = ShellLaunchConfig {
            surface_token: Some("secret-surface".to_owned()),
            control_token: Some("secret-control".to_owned()),
            ..ShellLaunchConfig::default()
        };
        let dbg = format!("{cfg:?}");
        assert!(!dbg.contains("secret-surface"));
        assert!(!dbg.contains("secret-control"));
        assert!(dbg.contains("[REDACTED]"));
    }

    #[test]
    fn record_pane_frame_shares_arc_pointer_with_latest_web_frame() {
        let mut app = ShellApp::new(ShellLaunchConfig::default());
        app.state.reconcile_host_tabs(
            &[(1, "Example".to_owned(), "https://example.com".to_owned())],
            Some(1),
        );
        let shared: Arc<[u8]> = Arc::from(vec![0xAAu8; 4 * 4 * 4]);
        let ev = ShellUserEvent::Frame {
            tab_id: 1,
            width: 4,
            height: 4,
            damage: DamageRect {
                x: 0,
                y: 0,
                width: 4,
                height: 4,
            },
            rgba: Arc::clone(&shared),
            devtools: None,
        };
        app.record_pane_frame(&ev);
        let mut chrome_dirty = false;
        let _ = apply_user_event(
            ev,
            &mut app.latest_web_frame,
            &mut app.web_pane_generation,
            &mut app.web_pane_valid,
            &mut app.state,
            true,
            &mut chrome_dirty,
            &mut app.interaction.active_dialog_request,
            &mut app.pending_commands,
            &mut app.host_revision,
        );
        let pane_rgba = &app.pane_frames.get(&1).expect("pane frame").rgba;
        let latest_rgba = &app.latest_web_frame.as_ref().expect("latest frame").3;
        assert!(Arc::ptr_eq(&shared, pane_rgba));
        assert!(Arc::ptr_eq(pane_rgba, latest_rgba));
    }
}
