//! Domain command handlers split from [`crate::HostAppDispatcher`].

use browsr_app::{
    AgentControlAction, AppError, BookmarkCommand, BrowserCommand, CommandContext, DomainEvent,
    ExecutionReceipt, HistoryClearScope, PermissionCommand,
};
use serde_json::json;

use crate::adapter::EngineAdapter;
use crate::app_dispatcher::{
    BOOKMARKS_URI, HISTORY_URI, HostAppDispatcher, PERMISSIONS_URI, TABS_URI, WORKSPACES_URI,
};
use crate::commands::{ActorContext as HostActor, ExecOptions};
use crate::server::state_provider::UI_URI;

impl<A: EngineAdapter + 'static> HostAppDispatcher<A> {
    fn rev_and_uris(
        &self,
        uri: &'static str,
        dry_run: bool,
        prev: u64,
    ) -> (u64, Vec<&'static str>) {
        if dry_run {
            (prev, Vec::new())
        } else {
            (self.state.revision(), vec![uri])
        }
    }

    async fn exec_create_tab(
        &self,
        cmd: &BrowserCommand,
        ctx: &CommandContext,
        window_id: u64,
        url: Option<&str>,
        background: bool,
    ) -> Result<ExecutionReceipt, AppError> {
        let prev = self.check_uri_rev(TABS_URI, ctx)?;
        let target = url.unwrap_or("about:blank");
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
        let tab_id = if background {
            self.state
                .commands()
                .open_background_tab(window_id, None, target)
                .await
        } else {
            self.state
                .commands()
                .open_sleeping_tab(window_id, None, target)
                .await
        }
        .map_err(|e| Self::map_host_error(TABS_URI, 0, e))?;
        let rev = self.state.revision();
        let ev = DomainEvent::StateChanged {
            uri: TABS_URI,
            revision: rev,
            snapshot_json: json!({ "tab_id": tab_id }).to_string(),
        };
        Ok(Self::make_receipt(
            cmd,
            ctx,
            prev,
            rev,
            vec![TABS_URI],
            vec![ev],
        ))
    }

    async fn exec_close_tab(
        &self,
        cmd: &BrowserCommand,
        ctx: &CommandContext,
        actor: &HostActor,
        opts: &ExecOptions,
        tab_id: u64,
    ) -> Result<ExecutionReceipt, AppError> {
        self.check_agent_control(tab_id, ctx).await?;
        let prev = self.state.uri_revision(TABS_URI);
        let res = self
            .state
            .commands()
            .remove_tab(actor, tab_id, opts)
            .await
            .map_err(|e| Self::map_host_error(TABS_URI, tab_id, e))?;
        let events = if ctx.dry_run {
            Vec::new()
        } else {
            vec![DomainEvent::TabClosed {
                tab_id,
                next_active_tab_id: res.next_active_tab_id,
            }]
        };
        let uris = if ctx.dry_run {
            Vec::new()
        } else {
            vec![TABS_URI]
        };
        Ok(Self::make_receipt(
            cmd,
            ctx,
            prev,
            res.revision,
            uris,
            events,
        ))
    }

    pub(super) async fn exec_tab_or_nav(
        &self,
        cmd: &BrowserCommand,
        ctx: &CommandContext,
        actor: &HostActor,
        opts: &ExecOptions,
    ) -> Result<ExecutionReceipt, AppError> {
        match cmd {
            BrowserCommand::CreateTab {
                window_id,
                url,
                background,
            } => {
                self.exec_create_tab(cmd, ctx, *window_id, url.as_deref(), *background)
                    .await
            }
            BrowserCommand::CloseTab { tab_id } => {
                self.exec_close_tab(cmd, ctx, actor, opts, *tab_id).await
            }
            BrowserCommand::ActivateTab { window_id, tab_id } => {
                let prev = self.check_uri_rev(TABS_URI, ctx)?;
                if !ctx.dry_run {
                    self.state
                        .commands()
                        .select_tab(*window_id, *tab_id)
                        .await
                        .map_err(|e| Self::map_host_error(TABS_URI, *tab_id, e))?;
                }
                let (rev, uris) = self.rev_and_uris(TABS_URI, ctx.dry_run, prev);
                Ok(Self::make_receipt(cmd, ctx, prev, rev, uris, Vec::new()))
            }
            BrowserCommand::SetTabMuted { tab_id, muted } => {
                let prev = self.check_uri_rev(TABS_URI, ctx)?;
                if !ctx.dry_run {
                    let next = match muted {
                        Some(b) => *b,
                        None => !self.state.get_tab(*tab_id).await.is_ok_and(|t| t.muted),
                    };
                    let _ = self
                        .state
                        .commands()
                        .set_tab_muted(actor, *tab_id, next, opts)
                        .await
                        .map_err(|e| Self::map_host_error(TABS_URI, *tab_id, e))?;
                }
                let (rev, uris) = self.rev_and_uris(TABS_URI, ctx.dry_run, prev);
                Ok(Self::make_receipt(cmd, ctx, prev, rev, uris, Vec::new()))
            }
            BrowserCommand::Navigate { tab_id, url } => {
                self.check_agent_control(*tab_id, ctx).await?;
                let prev = self.state.uri_revision(TABS_URI);
                let res = self
                    .state
                    .commands()
                    .navigate(actor, *tab_id, url, opts)
                    .await
                    .map_err(|e| Self::map_host_error(TABS_URI, *tab_id, e))?;
                let uris = if ctx.dry_run {
                    Vec::new()
                } else {
                    vec![TABS_URI]
                };
                Ok(Self::make_receipt(
                    cmd,
                    ctx,
                    prev,
                    res.revision,
                    uris,
                    Vec::new(),
                ))
            }
            BrowserCommand::SwitchWorkspace { workspace_id, .. } => {
                let prev = self.state.uri_revision(WORKSPACES_URI);
                self.state
                    .commands()
                    .switch_workspace(actor, workspace_id, opts)
                    .map_err(|e| Self::map_host_error(WORKSPACES_URI, 0, e))?;
                let (rev, uris) = self.rev_and_uris(WORKSPACES_URI, ctx.dry_run, prev);
                Ok(Self::make_receipt(cmd, ctx, prev, rev, uris, Vec::new()))
            }
            _ => Err(AppError::InvalidInput(
                "unexpected tab/nav command".to_owned(),
            )),
        }
    }

    fn exec_bookmark(
        &self,
        cmd: &BrowserCommand,
        ctx: &CommandContext,
        actor: &HostActor,
        opts: &ExecOptions,
        bm: &BookmarkCommand,
    ) -> Result<ExecutionReceipt, AppError> {
        let prev = self.check_uri_rev(BOOKMARKS_URI, ctx)?;
        let cmds = self.state.commands();
        match bm {
            BookmarkCommand::Add { url, title, folder } => {
                let _ = cmds
                    .add_bookmark(actor, url, title.as_deref(), folder.as_deref(), opts)
                    .map_err(|e| Self::map_host_error(BOOKMARKS_URI, 0, e))?;
            }
            BookmarkCommand::Remove { id_or_url } => {
                let removed = cmds
                    .remove_bookmark(actor, id_or_url, opts)
                    .map_err(|e| Self::map_host_error(BOOKMARKS_URI, 0, e))?;
                if !removed.removed
                    && !ctx.dry_run
                    && let Ok(list) = cmds.list_bookmarks(None)
                {
                    for entry in list.into_iter().filter(|b| b.url == *id_or_url) {
                        let _ = cmds.remove_bookmark(actor, &entry.id, opts);
                    }
                }
            }
        }
        let (rev, uris) = self.rev_and_uris(BOOKMARKS_URI, ctx.dry_run, prev);
        Ok(Self::make_receipt(cmd, ctx, prev, rev, uris, Vec::new()))
    }

    fn exec_permission(
        &self,
        cmd: &BrowserCommand,
        ctx: &CommandContext,
        perm: &PermissionCommand,
    ) -> Result<ExecutionReceipt, AppError> {
        let prev = self.check_uri_rev(PERMISSIONS_URI, ctx)?;
        if !ctx.dry_run {
            let profile = self.state.default_profile_id();
            let broker = self
                .state
                .permission_broker()
                .lock()
                .map_err(|_| AppError::Engine("permission broker poisoned".to_owned()))?;
            match perm {
                PermissionCommand::ClearAll => {
                    let _ = broker
                        .clear_profile(profile)
                        .map_err(|e| AppError::Storage(e.to_string()))?;
                }
                PermissionCommand::Revoke {
                    top_site,
                    origin,
                    kind,
                } => {
                    let kind = Self::parse_permission_kind(kind)?;
                    let _ = broker
                        .remove(profile, top_site, origin, kind)
                        .map_err(|e| AppError::Storage(e.to_string()))?;
                }
            }
        }
        let rev = if ctx.dry_run {
            prev
        } else {
            self.state.next_rev()
        };
        let uris = if ctx.dry_run {
            Vec::new()
        } else {
            vec![PERMISSIONS_URI]
        };
        Ok(Self::make_receipt(cmd, ctx, prev, rev, uris, Vec::new()))
    }

    pub(super) fn exec_library_or_perm(
        &self,
        cmd: &BrowserCommand,
        ctx: &CommandContext,
        actor: &HostActor,
        opts: &ExecOptions,
    ) -> Result<ExecutionReceipt, AppError> {
        match cmd {
            BrowserCommand::BookmarkMutate(bm) => self.exec_bookmark(cmd, ctx, actor, opts, bm),
            BrowserCommand::HistoryClear {
                scope: HistoryClearScope::All,
            } => {
                let prev = self.check_uri_rev(HISTORY_URI, ctx)?;
                let res = self
                    .state
                    .commands()
                    .clear_history(actor, opts)
                    .map_err(|e| Self::map_host_error(HISTORY_URI, 0, e))?;
                let uris = if ctx.dry_run {
                    Vec::new()
                } else {
                    vec![HISTORY_URI]
                };
                Ok(Self::make_receipt(
                    cmd,
                    ctx,
                    prev,
                    res.revision,
                    uris,
                    Vec::new(),
                ))
            }
            BrowserCommand::PermissionMutate(perm) => self.exec_permission(cmd, ctx, perm),
            BrowserCommand::ExtensionSetEnabled { id, enabled } => {
                self.exec_extension(cmd, ctx, id, *enabled)
            }
            _ => Err(AppError::InvalidInput(
                "unexpected library command".to_owned(),
            )),
        }
    }

    async fn exec_agent_action(
        &self,
        cmd: &BrowserCommand,
        ctx: &CommandContext,
        tab_id: u64,
        action: AgentControlAction,
    ) -> Result<ExecutionReceipt, AppError> {
        let prev = self.check_uri_rev(TABS_URI, ctx)?;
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
        let next_gen = self
            .state
            .mutate_tab(tab_id, |tab| match action {
                AgentControlAction::Takeover => {
                    let g = tab.arbiter.request_human_control();
                    tab.arbiter.finish_takeover();
                    g
                }
                AgentControlAction::Resume => tab.arbiter.release_human_control(true),
                AgentControlAction::Disconnect => {
                    tab.arbiter.detach();
                    tab.surface_token = None;
                    tab.arbiter.control_generation()
                }
            })
            .await
            .map_err(|e| Self::map_host_error(TABS_URI, tab_id, e))?;
        let rev = self.state.next_rev();
        let ev = DomainEvent::ControlOwnerChanged {
            tab_id,
            generation: next_gen,
        };
        Ok(Self::make_receipt(
            cmd,
            ctx,
            prev,
            rev,
            vec![TABS_URI],
            vec![ev],
        ))
    }

    async fn exec_toggle_split_pane(
        &self,
        cmd: &BrowserCommand,
        ctx: &CommandContext,
        window_id: u64,
    ) -> Result<ExecutionReceipt, AppError> {
        if window_id == 0 {
            return Err(AppError::InvalidInput(
                "non-zero window_id required".to_owned(),
            ));
        }
        let prev = self.check_uri_rev(UI_URI, ctx)?;
        let mut win_tabs: Vec<u64> = self
            .state
            .tabs
            .lock()
            .await
            .values()
            .filter(|t| t.window_id == window_id)
            .map(|t| t.tab_id)
            .collect();
        win_tabs.sort_unstable();
        let next_tree = if self.state.ui_split_tree_for_window(window_id).is_some() {
            None
        } else {
            let active = self.state.active_tab_id(window_id);
            let first = active
                .filter(|id| win_tabs.contains(id))
                .or_else(|| win_tabs.first().copied());
            let second = first.and_then(|f| win_tabs.iter().copied().find(|&id| id != f));
            match (first, second) {
                (Some(f), Some(s)) => Some(browsr_ui::SplitNode::Split {
                    axis: browsr_ui::SplitAxis::Horizontal,
                    ratio_milli: browsr_ui::SplitNode::DEFAULT_RATIO_MILLI,
                    first: Box::new(browsr_ui::SplitNode::Leaf { tab_id: f }),
                    second: Box::new(browsr_ui::SplitNode::Leaf { tab_id: s }),
                }),
                _ => {
                    return Err(AppError::InvalidInput(
                        "split pane requires at least two tabs in the window".to_owned(),
                    ));
                }
            }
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
        let split_open = next_tree.is_some();
        self.state
            .with_ui_state(|ui| ui.set_split_tree_for_window(window_id, next_tree))
            .map_err(|e| AppError::Engine(e.to_string()))?;
        self.state
            .sync_window_pane_viewports(window_id)
            .await
            .map_err(|e| Self::map_host_error(UI_URI, 0, e))?;
        let rev = self.state.next_rev();
        self.state.notify_state_changed(UI_URI, rev);
        let snapshot_json = self
            .state
            .build_state_snapshot(UI_URI)
            .await
            .unwrap_or_else(|| json!({ "split_pane_open": split_open }).to_string());
        let ev = DomainEvent::StateChanged {
            uri: UI_URI,
            revision: rev,
            snapshot_json,
        };
        Ok(Self::make_receipt(
            cmd,
            ctx,
            prev,
            rev,
            vec![UI_URI],
            vec![ev],
        ))
    }

    async fn exec_set_split_ratio(
        &self,
        cmd: &BrowserCommand,
        ctx: &CommandContext,
        window_id: u64,
        ratio_milli: u16,
    ) -> Result<ExecutionReceipt, AppError> {
        if window_id == 0 {
            return Err(AppError::InvalidInput(
                "non-zero window_id required".to_owned(),
            ));
        }
        let prev = self.check_uri_rev(UI_URI, ctx)?;
        let Some(browsr_ui::SplitNode::Split {
            axis,
            first,
            second,
            ..
        }) = self.state.ui_split_tree_for_window(window_id)
        else {
            return Err(AppError::InvalidInput(format!(
                "no active split pane for window {window_id}"
            )));
        };
        let clamped = ratio_milli.clamp(
            browsr_ui::SplitNode::MIN_RATIO_MILLI,
            browsr_ui::SplitNode::MAX_RATIO_MILLI,
        );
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
        let updated = browsr_ui::SplitNode::Split {
            axis,
            ratio_milli: clamped,
            first,
            second,
        };
        self.state
            .with_ui_state(|ui| ui.set_split_tree_for_window(window_id, Some(updated)))
            .map_err(|e| AppError::Engine(e.to_string()))?;
        self.state
            .sync_window_pane_viewports(window_id)
            .await
            .map_err(|e| Self::map_host_error(UI_URI, 0, e))?;
        let rev = self.state.next_rev();
        self.state.notify_state_changed(UI_URI, rev);
        let snapshot_json = self
            .state
            .build_state_snapshot(UI_URI)
            .await
            .unwrap_or_else(|| json!({ "split_pane_open": true }).to_string());
        let ev = DomainEvent::StateChanged {
            uri: UI_URI,
            revision: rev,
            snapshot_json,
        };
        Ok(Self::make_receipt(
            cmd,
            ctx,
            prev,
            rev,
            vec![UI_URI],
            vec![ev],
        ))
    }

    pub(super) async fn exec_agent_or_ui(
        &self,
        cmd: &BrowserCommand,
        ctx: &CommandContext,
    ) -> Result<ExecutionReceipt, AppError> {
        match cmd {
            BrowserCommand::ToggleSplitPane { window_id } => {
                self.exec_toggle_split_pane(cmd, ctx, *window_id).await
            }
            BrowserCommand::SetSplitRatio {
                window_id,
                ratio_milli,
            } => {
                self.exec_set_split_ratio(cmd, ctx, *window_id, *ratio_milli)
                    .await
            }
            BrowserCommand::AgentControl { tab_id, action } => {
                self.exec_agent_action(cmd, ctx, *tab_id, *action).await
            }
            BrowserCommand::SetDevToolsOpen { open, .. } => {
                let prev = self.check_uri_rev(UI_URI, ctx)?;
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
                self.state
                    .with_ui_state(|ui| ui.set_devtools_open(*open))
                    .map_err(|e| AppError::Engine(e.to_string()))?;
                let rev = self.state.next_rev();
                self.state.notify_state_changed(UI_URI, rev);
                Ok(Self::make_receipt(
                    cmd,
                    ctx,
                    prev,
                    rev,
                    vec![UI_URI],
                    Vec::new(),
                ))
            }
            _ => Err(AppError::InvalidInput(
                "unexpected agent/ui command".to_owned(),
            )),
        }
    }
}
