//! Authoritative [`browsr_app::AppDispatcher`] implementation backed by [`BrowserServerState`].

use std::sync::Arc;

use browsr_app::{
    ActorContext as AppActor, AppDispatcher, AppError, AppFuture, BrowserCommand, BrowserQuery,
    CommandContext, DomainEvent, DownloadCommand, ExecutionReceipt, QueryResponse,
    ZOOM_DEFAULT_MILLI, step_zoom_milli,
};
use browsr_proto::PermissionKind;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::commands::{ActorContext as HostActor, ExecOptions};
use crate::error::HostError;
use crate::server::state::BrowserServerState;
use crate::server::state_provider::{SETTINGS_URI, UI_URI};

pub(super) const BOOKMARKS_URI: &str = "state://browser/bookmarks";
pub(super) const HISTORY_URI: &str = "state://browser/history";
const DOWNLOADS_URI: &str = "state://browser/downloads";
pub(super) const PERMISSIONS_URI: &str = "state://browser/permissions";
const EXTENSIONS_URI: &str = "state://browser/extensions";
pub(super) const TABS_URI: &str = "state://browser/tabs";
pub(super) const WORKSPACES_URI: &str = "state://browser/workspaces";

/// Host-owned [`AppDispatcher`] executing typed commands against [`BrowserServerState`].
pub struct HostAppDispatcher<A: EngineAdapter + 'static> {
    pub(super) state: Arc<BrowserServerState<A>>,
}

impl<A: EngineAdapter + 'static> HostAppDispatcher<A> {
    /// Construct a new [`HostAppDispatcher`] bound to `state`.
    #[must_use]
    pub fn new(state: Arc<BrowserServerState<A>>) -> Self {
        Self { state }
    }

    /// Borrow the underlying authoritative [`BrowserServerState`].
    #[must_use]
    pub fn state(&self) -> &Arc<BrowserServerState<A>> {
        &self.state
    }

    fn host_actor(actor: &AppActor) -> HostActor {
        match actor {
            AppActor::Human => HostActor::Human,
            AppActor::Agent { session_id } => HostActor::Agent {
                session_id: *session_id,
            },
            AppActor::System => HostActor::System,
        }
    }

    fn exec_opts(ctx: &CommandContext) -> ExecOptions {
        ExecOptions {
            dry_run: ctx.dry_run,
            expected_revision: ctx.expected_revision,
            idempotency_key: ctx.idempotency_key.clone(),
        }
    }

    pub(super) fn map_host_error(uri: &'static str, tab_id: u64, err: HostError) -> AppError {
        match err {
            HostError::InvalidParams(msg) => AppError::InvalidInput(msg),
            HostError::RevisionConflict { expected, actual } => AppError::RevisionConflict {
                uri,
                expected,
                actual,
            },
            HostError::HumanControlActive { generation } => {
                AppError::HumanControlActive { tab_id, generation }
            }
            HostError::Storage(msg) => AppError::Storage(msg),
            other => AppError::Engine(other.to_string()),
        }
    }

    pub(super) fn check_uri_rev(
        &self,
        uri: &'static str,
        ctx: &CommandContext,
    ) -> Result<u64, AppError> {
        let actual = self.state.uri_revision(uri);
        if let Some(expected) = ctx.expected_revision
            && expected != actual
        {
            return Err(AppError::RevisionConflict {
                uri,
                expected,
                actual,
            });
        }
        Ok(actual)
    }

    pub(super) fn parse_permission_kind(raw: &str) -> Result<PermissionKind, AppError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "camera" => Ok(PermissionKind::Camera),
            "microphone" => Ok(PermissionKind::Microphone),
            "geolocation" => Ok(PermissionKind::Geolocation),
            "notifications" => Ok(PermissionKind::Notifications),
            "clipboard" => Ok(PermissionKind::ClipboardRead),
            other => Err(AppError::InvalidInput(format!(
                "unsupported permission kind `{other}`"
            ))),
        }
    }

    pub(super) async fn check_agent_control(
        &self,
        tab_id: u64,
        ctx: &CommandContext,
    ) -> Result<(), AppError> {
        if !matches!(ctx.actor, AppActor::Agent { .. }) {
            return Ok(());
        }
        let tab = self
            .state
            .get_tab(tab_id)
            .await
            .map_err(|e| Self::map_host_error(TABS_URI, tab_id, e))?;
        if tab.arbiter.owner() == browsr_proto::ControlOwner::Human {
            return Err(AppError::HumanControlActive {
                tab_id,
                generation: tab.arbiter.control_generation(),
            });
        }
        Ok(())
    }

    pub(super) fn make_receipt(
        cmd: &BrowserCommand,
        ctx: &CommandContext,
        prev: u64,
        new_rev: u64,
        changed_uris: Vec<&'static str>,
        events: Vec<DomainEvent>,
    ) -> ExecutionReceipt {
        ExecutionReceipt {
            command_name: cmd.command_name(),
            actor: ctx.actor.clone(),
            previous_revision: prev,
            new_revision: new_rev,
            changed_uris,
            events,
            dry_run: ctx.dry_run,
        }
    }

    async fn exec_setting(
        &self,
        cmd: &BrowserCommand,
        ctx: &CommandContext,
        key: &str,
        value: &Value,
    ) -> Result<ExecutionReceipt, AppError> {
        let prev = self.state.uri_revision(SETTINGS_URI);
        let res = self
            .state
            .commands()
            .set_setting(
                &Self::host_actor(&ctx.actor),
                key,
                value.clone(),
                &Self::exec_opts(ctx),
            )
            .map_err(|e| Self::map_host_error(SETTINGS_URI, 0, e))?;
        let mut events = Vec::new();
        let mut uris = Vec::new();
        if !ctx.dry_run {
            let snap = self
                .state
                .build_state_snapshot(SETTINGS_URI)
                .await
                .unwrap_or_else(|| "{}".to_owned());
            events.push(DomainEvent::SettingsUpdated {
                key: res.key,
                value: res.value,
            });
            events.push(DomainEvent::StateChanged {
                uri: SETTINGS_URI,
                revision: res.revision,
                snapshot_json: snap,
            });
            uris.push(SETTINGS_URI);
        }
        Ok(Self::make_receipt(
            cmd,
            ctx,
            prev,
            res.revision,
            uris,
            events,
        ))
    }

    async fn exec_zoom(
        &self,
        cmd: &BrowserCommand,
        ctx: &CommandContext,
        tab_id: u64,
        delta: Option<i32>,
    ) -> Result<ExecutionReceipt, AppError> {
        if tab_id == 0 {
            return Err(AppError::InvalidInput(
                "zoom requires non-zero tab_id".to_owned(),
            ));
        }
        let prev = self.check_uri_rev(UI_URI, ctx)?;
        let tab = self
            .state
            .get_tab(tab_id)
            .await
            .map_err(|e| Self::map_host_error(UI_URI, tab_id, e))?;
        let cur = self
            .state
            .with_ui_state(|ui| ui.tab_zoom_milli(tab_id))
            .map_err(|e| AppError::Engine(e.to_string()))?
            .unwrap_or(ZOOM_DEFAULT_MILLI);
        let next = match delta {
            Some(d) => step_zoom_milli(cur, d)?,
            None => ZOOM_DEFAULT_MILLI,
        };
        if ctx.dry_run {
            return Ok(Self::make_receipt(
                cmd,
                ctx,
                prev,
                prev,
                Vec::new(),
                Vec::new(),
            ));
        }
        if tab.root_frame_id != 0 && next != cur {
            self.state
                .adapter()
                .set_page_zoom(tab.root_frame_id, next)
                .await
                .map_err(|e| Self::map_host_error(UI_URI, tab_id, e))?;
            self.state.touch_tab(tab_id);
        }
        let is_active = self.state.active_tab_id(tab.window_id) == Some(tab_id);
        let zoom_map = self
            .state
            .with_ui_state(|ui| {
                let map = ui.set_tab_zoom_milli(tab_id, next);
                if is_active {
                    ui.set_zoom_milli(next);
                }
                map
            })
            .map_err(|e| AppError::Engine(e.to_string()))?;
        let snapshot_json = serde_json::to_string(&json!({
            "tab_id": tab_id,
            "zoom_milli": next,
            "tab_zoom_milli": zoom_map,
        }))
        .unwrap_or_else(|_| "{}".to_owned());
        let rev = self.state.next_rev();
        self.state.notify_state_changed(UI_URI, rev);
        let events = vec![
            DomainEvent::TabZoomChanged {
                tab_id,
                zoom_milli: next,
            },
            DomainEvent::StateChanged {
                uri: UI_URI,
                revision: rev,
                snapshot_json,
            },
        ];
        Ok(Self::make_receipt(
            cmd,
            ctx,
            prev,
            rev,
            vec![UI_URI],
            events,
        ))
    }

    pub(super) fn exec_extension(
        &self,
        cmd: &BrowserCommand,
        ctx: &CommandContext,
        id: &str,
        enabled: bool,
    ) -> Result<ExecutionReceipt, AppError> {
        let prev = self.check_uri_rev(EXTENSIONS_URI, ctx)?;
        let store = self
            .state
            .durable_store()
            .ok_or_else(|| AppError::Storage("no durable store configured".to_owned()))?;
        let mut record = store
            .get_extension(id)
            .map_err(|e| AppError::Storage(e.to_string()))?
            .ok_or_else(|| AppError::NotFound(format!("extension `{id}`")))?;
        if ctx.dry_run {
            return Ok(Self::make_receipt(
                cmd,
                ctx,
                prev,
                prev,
                Vec::new(),
                Vec::new(),
            ));
        }
        record.enabled = enabled;
        store
            .put_extension(&record)
            .map_err(|e| AppError::Storage(e.to_string()))?;
        let rev = self.state.next_rev();
        self.state.notify_state_changed(EXTENSIONS_URI, rev);
        let payload = serde_json::to_string(&json!({
            "revision": rev,
            "extensions": store.list_extensions().unwrap_or_default(),
        }))
        .unwrap_or_else(|_| "{}".to_owned());
        let ev = DomainEvent::StateChanged {
            uri: EXTENSIONS_URI,
            revision: rev,
            snapshot_json: payload,
        };
        Ok(Self::make_receipt(
            cmd,
            ctx,
            prev,
            rev,
            vec![EXTENSIONS_URI],
            vec![ev],
        ))
    }

    async fn exec_inner(
        &self,
        cmd: BrowserCommand,
        ctx: CommandContext,
    ) -> Result<ExecutionReceipt, AppError> {
        let actor = Self::host_actor(&ctx.actor);
        let opts = Self::exec_opts(&ctx);
        match &cmd {
            BrowserCommand::SetSetting { key, value } => {
                self.exec_setting(&cmd, &ctx, key, value).await
            }
            BrowserCommand::ResetSettings => {
                let prev = self.state.uri_revision(SETTINGS_URI);
                let snap = self
                    .state
                    .commands()
                    .reset_settings(&actor, &opts)
                    .map_err(|e| Self::map_host_error(SETTINGS_URI, 0, e))?;
                let uris = if ctx.dry_run {
                    vec![]
                } else {
                    vec![SETTINGS_URI]
                };
                Ok(Self::make_receipt(
                    &cmd,
                    &ctx,
                    prev,
                    snap.revision,
                    uris,
                    Vec::new(),
                ))
            }
            BrowserCommand::SetTabZoom {
                tab_id,
                delta_milli,
            } => {
                self.check_agent_control(*tab_id, &ctx).await?;
                self.exec_zoom(&cmd, &ctx, *tab_id, Some(*delta_milli))
                    .await
            }
            BrowserCommand::ResetTabZoom { tab_id } => {
                self.check_agent_control(*tab_id, &ctx).await?;
                self.exec_zoom(&cmd, &ctx, *tab_id, None).await
            }
            BrowserCommand::CreateTab { .. }
            | BrowserCommand::CloseTab { .. }
            | BrowserCommand::ActivateTab { .. }
            | BrowserCommand::SetTabMuted { .. }
            | BrowserCommand::Navigate { .. }
            | BrowserCommand::SwitchWorkspace { .. } => {
                self.exec_tab_or_nav(&cmd, &ctx, &actor, &opts).await
            }
            BrowserCommand::BookmarkMutate(_)
            | BrowserCommand::HistoryClear { .. }
            | BrowserCommand::PermissionMutate(_)
            | BrowserCommand::ExtensionSetEnabled { .. } => {
                self.exec_library_or_perm(&cmd, &ctx, &actor, &opts)
            }
            BrowserCommand::ToggleSplitPane { .. }
            | BrowserCommand::SetSplitRatio { .. }
            | BrowserCommand::AgentControl { .. }
            | BrowserCommand::SetDevToolsOpen { .. } => self.exec_agent_or_ui(&cmd, &ctx).await,
            BrowserCommand::HistoryNav { .. }
            | BrowserCommand::DownloadMutate(
                DownloadCommand::Pause { .. }
                | DownloadCommand::Resume { .. }
                | DownloadCommand::Cancel { .. }
                | DownloadCommand::Retry { .. }
                | DownloadCommand::ClearFinished,
            ) => {
                let prev = self.state.revision();
                let ev = DomainEvent::StateChanged {
                    uri: DOWNLOADS_URI,
                    revision: prev,
                    snapshot_json: "{}".to_owned(),
                };
                Ok(Self::make_receipt(
                    &cmd,
                    &ctx,
                    prev,
                    prev,
                    Vec::new(),
                    vec![ev],
                ))
            }
        }
    }
}

impl<A: EngineAdapter + 'static> AppDispatcher for HostAppDispatcher<A> {
    fn execute<'a>(
        &'a self,
        cmd: BrowserCommand,
        ctx: CommandContext,
    ) -> AppFuture<'a, ExecutionReceipt> {
        Box::pin(self.exec_inner(cmd, ctx))
    }

    fn query<'a>(&'a self, q: BrowserQuery) -> AppFuture<'a, QueryResponse> {
        Box::pin(async move {
            match q {
                BrowserQuery::GetSettings => {
                    let payload = self
                        .state
                        .build_state_snapshot(SETTINGS_URI)
                        .await
                        .ok_or_else(|| AppError::Engine("settings snapshot failed".to_owned()))?;
                    let value = serde_json::from_str(&payload)
                        .map_err(|e| AppError::Engine(e.to_string()))?;
                    Ok(QueryResponse::JsonSnapshot {
                        uri: SETTINGS_URI.to_owned(),
                        revision: self.state.uri_revision(SETTINGS_URI),
                        payload: value,
                    })
                }
                BrowserQuery::ReadStateSnapshot { uri } => {
                    let payload = self
                        .state
                        .build_state_snapshot(&uri)
                        .await
                        .ok_or_else(|| AppError::NotFound(format!("state uri `{uri}`")))?;
                    let value = serde_json::from_str(&payload)
                        .map_err(|e| AppError::Engine(e.to_string()))?;
                    Ok(QueryResponse::JsonSnapshot {
                        uri: uri.clone(),
                        revision: self.state.uri_revision(&uri),
                        payload: value,
                    })
                }
                BrowserQuery::GetTabZoom { tab_id } => {
                    let zoom_milli = self
                        .state
                        .with_ui_state(|ui| ui.tab_zoom_milli(tab_id))
                        .map_err(|e| AppError::Engine(e.to_string()))?
                        .unwrap_or(ZOOM_DEFAULT_MILLI);
                    Ok(QueryResponse::TabZoom { tab_id, zoom_milli })
                }
                BrowserQuery::Inspect(req) => {
                    let resp = self
                        .state
                        .adapter()
                        .inspect(req)
                        .await
                        .map_err(|e| AppError::Engine(e.to_string()))?;
                    Ok(QueryResponse::Inspect(Box::new(resp)))
                }
            }
        })
    }
}
