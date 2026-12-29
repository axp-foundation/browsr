//! Pure-Rust cross-OS browser chrome layout and hit-testing.

use crate::model::ShellState;

pub use browsr_ui::{
    ChromeHitTarget as ShellHitTarget, ChromeLayout as ShellLayout, LayoutInput, PixelRect,
    ProfileRowInput, SpaceLayoutItem, TabLayoutItem, command_palette_rects, devtools_header_rects,
    hit_test_chrome as hit_test_shell,
};

fn to_ui_devtools_dock(dock: crate::devtools_suite::DevToolsDock) -> browsr_ui::DevToolsDock {
    match dock {
        crate::devtools_suite::DevToolsDock::Bottom => browsr_ui::DevToolsDock::Bottom,
        crate::devtools_suite::DevToolsDock::Right => browsr_ui::DevToolsDock::Right,
        crate::devtools_suite::DevToolsDock::Detached => browsr_ui::DevToolsDock::Detached,
    }
}

fn to_ui_split_node(node: &crate::model::SplitNode) -> browsr_ui::SplitNode {
    match node {
        crate::model::SplitNode::Leaf { tab_id } => browsr_ui::SplitNode::Leaf { tab_id: *tab_id },
        crate::model::SplitNode::Split {
            axis,
            ratio,
            first,
            second,
        } => browsr_ui::SplitNode::Split {
            axis: match axis {
                crate::model::SplitAxis::Horizontal => browsr_ui::SplitAxis::Horizontal,
                crate::model::SplitAxis::Vertical => browsr_ui::SplitAxis::Vertical,
            },
            ratio_milli: browsr_ui::SplitNode::clamp_ratio_milli(*ratio),
            first: Box::new(to_ui_split_node(first)),
            second: Box::new(to_ui_split_node(second)),
        },
    }
}

/// Build a window-independent [`LayoutInput`] snapshot from [`ShellState`].
#[must_use]
pub fn layout_input_from_shell(state: &ShellState) -> LayoutInput {
    let tabs = state
        .active_workspace()
        .map(|ws| {
            ws.tabs
                .iter()
                .map(|tab| TabLayoutItem {
                    tab_id: tab.tab_id,
                    title: tab.title.clone(),
                    url: tab.url.clone(),
                    active: ws.active_tab_id == Some(tab.tab_id),
                    agent_active: tab.agent_active,
                })
                .collect()
        })
        .unwrap_or_default();

    let active_profile_name = state
        .active_profile()
        .map_or_else(|| "Default".to_owned(), |p| p.meta.display_name.clone());

    let profile_rows = state
        .filtered_profiles()
        .into_iter()
        .map(|meta| ProfileRowInput {
            id: meta.id.clone(),
            name: meta.display_name.clone(),
        })
        .collect();

    let split_tree = state
        .active_workspace()
        .and_then(|ws| ws.split_layout.as_ref())
        .map(to_ui_split_node);
    let (spaces, active_workspace_id) = state.active_profile().map_or_else(
        || (Vec::new(), "main".to_owned()),
        |profile| {
            let items = profile
                .workspaces
                .iter()
                .map(|ws| SpaceLayoutItem {
                    id: ws.id.clone(),
                    name: ws.name.clone(),
                })
                .collect();
            (items, profile.active_workspace_id.clone())
        },
    );

    LayoutInput {
        window_id: 1,
        sidebar_mode: state.sidebar_mode,
        tabs,
        split_tree,
        split_panes: None,
        spaces,
        active_workspace_id,
        command_palette_open: state.command_palette.open,
        command_palette_entries: state.command_palette.matching_entries(state).len(),
        show_home_button: state.settings.show_home_button,
        can_go_back: state.back_command().is_some(),
        can_go_forward: state.forward_command().is_some(),
        omnibox_text: state.omnibox.text.clone(),
        omnibox_focused: state.omnibox.focused,
        active_profile_name,
        profile_switcher_open: state.profile_switcher.open,
        profile_rows,
        profile_scroll_offset: state.profile_switcher.scroll_offset,
        devtools_open: state.devtools.open,
        devtools_dock: to_ui_devtools_dock(state.devtools.dock),
        devtools_active_tab: state.devtools.active_tab,
        theme_dark: state.settings.theme == browsr_proto::ThemePreference::Dark,
        revision: 0,
    }
}

/// Compute non-overlapping shell and pane rectangles directly via `browsr-ui` (zero overrides).
#[must_use]
pub fn compute_shell_layout(state: &ShellState, width: u32, height: u32) -> ShellLayout {
    let input = layout_input_from_shell(state);
    browsr_ui::compute_chrome_layout(&input, width, height)
}

pub(crate) use super::control_hit::{
    ChromeControlOutcome, apply_chrome_control_click, apply_modal_dialog_left_click,
    apply_popover_left_click, hit_test_shell_control,
};
#[cfg(test)]
use super::control_hit::{
    POPOVER_HEADER_H_PX, POPOVER_PAD_PX, POPOVER_ROW_H_PX, POPOVER_SEP_H_PX, ShellControlHit,
    active_popover_rect_for_state, toolbar_control_rects,
};
#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ShellError;
    use crate::model::{SidebarMode, SplitAxis, SplitNode};
    use crate::shell::paint::render_browser_frame;

    fn rects_overlap(a: PixelRect, b: PixelRect) -> bool {
        let a_r = a.x.saturating_add(a.width);
        let a_b = a.y.saturating_add(a.height);
        let b_r = b.x.saturating_add(b.width);
        let b_b = b.y.saturating_add(b.height);
        a.x < b_r && b.x < a_r && a.y < b_b && b.y < a_b
    }

    fn sample_pixel(buf: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let idx = ((y * width + x) * 4) as usize;
        [buf[idx], buf[idx + 1], buf[idx + 2], buf[idx + 3]]
    }

    fn assert_sidebar_mode_layout(state: &mut ShellState, mode: SidebarMode) {
        state.sidebar_mode = mode;
        let layout = compute_shell_layout(state, 1024, 700);
        assert!(!rects_overlap(layout.accent_rail, layout.omnibox));
        assert!(!rects_overlap(layout.accent_rail, layout.content));
        assert!(!rects_overlap(layout.omnibox, layout.content));
        if let Some(sb) = layout.sidebar {
            assert!(!rects_overlap(layout.accent_rail, sb));
            assert!(!rects_overlap(sb, layout.omnibox));
            assert!(!rects_overlap(sb, layout.content));
        }
        for (_, tab_rect) in &layout.tab_rects {
            assert!(!rects_overlap(*tab_rect, layout.omnibox));
            assert!(!rects_overlap(*tab_rect, layout.content));
        }
        match mode {
            SidebarMode::AutoHide => {
                assert!(layout.sidebar.is_none());
                assert!(layout.top_tab_strip.is_none());
                assert!(layout.tab_rects.is_empty());
            }
            SidebarMode::TopTabStrip => {
                assert!(layout.sidebar.is_none());
                assert!(layout.top_tab_strip.is_some());
                assert_eq!(layout.accent_rail.width, 0);
                assert_eq!(layout.content.x, browsr_ui::CANVAS_INSET_PX);
                assert_eq!(layout.content.y, layout.omnibox.y + layout.omnibox.height);
                assert_eq!(layout.content.width, 1024 - browsr_ui::CANVAS_INSET_PX * 2);
                assert_eq!(layout.tab_rects.len(), 2);
            }
            SidebarMode::VerticalExpanded | SidebarMode::VerticalCompact => {
                assert!(layout.sidebar.is_some());
                assert_eq!(layout.tab_rects.len(), 2);
            }
        }
    }

    #[test]
    fn all_sidebar_modes_compute_non_overlapping_regions() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.apply_host_tab_sync(
            &[
                (10, "Example".to_owned(), "https://example.com".to_owned()),
                (11, "Docs".to_owned(), "https://docs.example.com".to_owned()),
            ],
            Some(11),
        );

        for mode in [
            SidebarMode::VerticalExpanded,
            SidebarMode::VerticalCompact,
            SidebarMode::TopTabStrip,
            SidebarMode::AutoHide,
        ] {
            assert_sidebar_mode_layout(&mut state, mode);
        }
    }

    #[test]
    fn hit_test_chrome_reports_tabs_omnibox_banner_and_pane_local_coords() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        let second = 20u64;
        let right = 21u64;
        state.apply_host_tab_sync(
            &[
                (10, "Example".to_owned(), "https://example.com".to_owned()),
                (
                    second,
                    "Second".to_owned(),
                    "https://second.example.com".to_owned(),
                ),
                (
                    right,
                    "Right".to_owned(),
                    "https://right.example.com".to_owned(),
                ),
            ],
            Some(second),
        );
        if let Some(ws) = state.active_workspace_mut() {
            ws.split_layout = Some(SplitNode::Split {
                axis: SplitAxis::Horizontal,
                ratio: 0.5,
                first: Box::new(SplitNode::Leaf { tab_id: second }),
                second: Box::new(SplitNode::Leaf { tab_id: right }),
            });
            if let Some(tab) = ws.tabs.iter_mut().find(|t| t.tab_id == second) {
                tab.agent_active = true;
            }
        }

        let layout = compute_shell_layout(&state, 1000, 600);
        let (tab_id, tab_rect) = layout.tab_rects[0];
        assert_eq!(
            hit_test_shell(&layout, tab_rect.x as f32 + 2.0, tab_rect.y as f32 + 2.0),
            ShellHitTarget::Tab(tab_id)
        );
        assert_eq!(
            hit_test_shell(
                &layout,
                layout.omnibox.x as f32 + 10.0,
                layout.omnibox.y as f32 + 10.0
            ),
            ShellHitTarget::Omnibox
        );
        let banner = layout.takeover_banner.expect("banner");
        assert_eq!(
            hit_test_shell(&layout, banner.x as f32 + 5.0, banner.y as f32 + 5.0),
            ShellHitTarget::TakeoverBanner
        );

        let (pane_id, pane_rect) = layout.panes[1];
        assert_eq!(
            hit_test_shell(
                &layout,
                pane_rect.x as f32 + 15.0,
                pane_rect.y as f32 + 25.0
            ),
            ShellHitTarget::ContentPane {
                tab_id: pane_id,
                local_x: 15.0,
                local_y: 25.0,
            }
        );
        assert_eq!(
            hit_test_shell(&layout, -5.0, 10.0),
            ShellHitTarget::ChromeBackground
        );
    }

    #[test]
    fn render_browser_frame_paints_accent_banner_web_pane_and_checks_budget() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.apply_host_tab_sync(
            &[(10, "Example".to_owned(), "https://example.com".to_owned())],
            Some(10),
        );
        if let Some(p) = state.active_profile_mut() {
            p.meta.accent_rgb = [20, 180, 90];
        }
        if let Some(ws) = state.active_workspace_mut()
            && let Some(t) = ws.tabs.first_mut()
        {
            t.agent_active = true;
        }
        state.command_palette.open = true;
        state.find_bar.open = true;

        let pane_w = 64u32;
        let pane_h = 48u32;
        let mut pane = vec![0u8; (pane_w * pane_h * 4) as usize];
        for px in pane.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[200, 40, 220, 255]);
        }

        let (layout, rgba) =
            render_browser_frame(&state, 640, 400, Some((pane_w, pane_h, &pane))).expect("render");
        assert_eq!(layout.accent_rail.width, 0);
        let banner = layout.takeover_banner.expect("banner");
        let banner_mid = sample_pixel(
            &rgba,
            640,
            banner.x + banner.width / 2,
            banner.y + banner.height / 2,
        );
        // Inset mint-tinted agent banner differs from outer chrome shell.
        assert_ne!(banner_mid, crate::tokens::DARK_TOKENS.shell);
        // Web pane outside the command palette card remains untinted.
        assert_eq!(
            sample_pixel(&rgba, 640, layout.content.x + 20, layout.content.y + 20),
            [200, 40, 220, 255]
        );

        let err = render_browser_frame(&state, 20_000, 20_000, None);
        assert!(matches!(err, Err(ShellError::Present(_))));
    }

    fn center(r: PixelRect) -> (f32, f32) {
        (
            r.x as f32 + r.width as f32 * 0.5,
            r.y as f32 + r.height as f32 * 0.5,
        )
    }

    fn popover_row_center(
        active_id: &str,
        state: &ShellState,
        layout: &ShellLayout,
        target: &str,
    ) -> (f32, f32) {
        let spec = crate::popovers::menu_spec_for_state(active_id, state).expect("menu spec");
        let rect = active_popover_rect_for_state(active_id, state, layout).expect("popover rect");
        let header_h = if spec.title.is_empty() || spec.id == "tooltip" {
            0
        } else {
            POPOVER_HEADER_H_PX
        };
        let mut y = rect.y + POPOVER_PAD_PX + header_h;
        for row in &spec.rows {
            match row {
                crate::popovers::DynamicMenuRowKind::Action { target: t, .. } => {
                    if t == target {
                        return (
                            rect.x as f32 + rect.width as f32 * 0.5,
                            y as f32 + POPOVER_ROW_H_PX as f32 * 0.5,
                        );
                    }
                    y += POPOVER_ROW_H_PX;
                }
                crate::popovers::DynamicMenuRowKind::Separator => y += POPOVER_SEP_H_PX,
            }
        }
        panic!("target {target} not found in menu {active_id}");
    }

    #[test]
    fn toolbar_control_clicks_open_popovers_and_emit_nav_commands() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.apply_host_tab_sync(
            &[(42, "Example".to_owned(), "https://example.com".to_owned())],
            Some(42),
        );
        state.set_active_tab_history(true, true);
        let layout = compute_shell_layout(&state, 1280, 800);
        let rects = toolbar_control_rects(&layout);

        for (rect, expected_hit, expected_cmd) in [
            (
                rects.back.expect("back"),
                ShellControlHit::Back,
                browsr_proto::ShellControlCommand::Back { tab_id: 42 },
            ),
            (
                rects.forward.expect("forward"),
                ShellControlHit::Forward,
                browsr_proto::ShellControlCommand::Forward { tab_id: 42 },
            ),
            (
                rects.reload.expect("reload"),
                ShellControlHit::Reload,
                browsr_proto::ShellControlCommand::Reload { tab_id: 42 },
            ),
        ] {
            let (x, y) = center(rect);
            let hit = hit_test_shell_control(&layout, x, y).expect("control hit");
            assert_eq!(hit, expected_hit);
            assert_eq!(
                apply_chrome_control_click(&mut state, hit),
                ChromeControlOutcome::Command(expected_cmd)
            );
        }

        for (rect, expected_id) in [
            (rects.site_identity.expect("identity"), "identity"),
            (rects.extensions.expect("extensions"), "extensions-pop"),
            (rects.app_menu.expect("menu"), "menu"),
            (rects.space_switcher.expect("space"), "space"),
            (
                rects.sidebar_bookmarks.expect("sb bookmarks"),
                "bookmark-menu",
            ),
            (
                rects.sidebar_downloads.expect("sb downloads"),
                "downloads-pop",
            ),
        ] {
            let (x, y) = center(rect);
            let hit = hit_test_shell_control(&layout, x, y).expect("control hit");
            assert_eq!(
                apply_chrome_control_click(&mut state, hit),
                ChromeControlOutcome::Redraw
            );
            assert_eq!(state.popovers.active_id(), Some(expected_id));
        }

        // BookmarkStar emits authoritative bookmark.add and opens Edit bookmark modal dialog.
        let (bx, by) = center(rects.bookmark_star.expect("bookmark"));
        let bhit = hit_test_shell_control(&layout, bx, by).expect("bookmark hit");
        assert_eq!(bhit, ShellControlHit::BookmarkStar);
        assert_eq!(
            apply_chrome_control_click(&mut state, bhit),
            ChromeControlOutcome::Redraw
        );
        assert!(
            state.bookmarks.is_empty(),
            "no pre-ack shadow bookmark write"
        );
        assert!(matches!(
            state.drain_control_commands().as_slice(),
            [browsr_proto::ShellControlCommand::SettingsUpdate { key, .. }]
                if key == "bookmark.add"
        ));
        assert_eq!(state.modal_dialog.active_id(), Some("bookmark"));
    }

    #[test]
    fn popover_item_clicks_open_submenu_dialog_or_emit_command() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        state.apply_host_tab_sync(
            &[(7, "Example".to_owned(), "https://example.com".to_owned())],
            Some(7),
        );
        state.extensions.push(browsr_proto::ExtensionEntry {
            id: "reader-ext".to_owned(),
            name: "Reader".to_owned(),
            version: "1.0.0".to_owned(),
            enabled: true,
            permissions: Vec::new(),
        });
        let layout = compute_shell_layout(&state, 1280, 800);

        // Submenu row opens nested submenu
        state.popovers.open("menu");
        let (sx, sy) = popover_row_center("menu", &state, &layout, "history-pop");
        assert_eq!(
            apply_popover_left_click(&mut state, &layout, sx, sy),
            ChromeControlOutcome::Redraw
        );
        assert_eq!(state.popovers.active_id(), Some("history-pop"));
        assert_eq!(state.popovers.depth(), 2);

        // Action row emits ShellControlCommand::CreateTab
        state.popovers.open("menu");
        let (nx, ny) = popover_row_center("menu", &state, &layout, "new");
        assert_eq!(
            apply_popover_left_click(&mut state, &layout, nx, ny),
            ChromeControlOutcome::Command(browsr_proto::ShellControlCommand::CreateTab {
                url: Some("browsr://home".to_owned()),
            })
        );
        assert!(state.omnibox.focused);
        assert!(!state.popovers.is_open());

        // Real extension row in extensions-pop emits ExtensionSetEnabled
        state.popovers.open("extensions-pop");
        let (ex, ey) = popover_row_center("extensions-pop", &state, &layout, "ext-toggle:0");
        assert_eq!(
            apply_popover_left_click(&mut state, &layout, ex, ey),
            ChromeControlOutcome::Command(browsr_proto::ShellControlCommand::ExtensionSetEnabled {
                id: "reader-ext".to_owned(),
                enabled: false,
            })
        );
        assert!(!state.popovers.is_open());

        // Dialog row opens modal dialog
        state.popovers.open("profile");
        let (dx, dy) = popover_row_center("profile", &state, &layout, "create-profile");
        assert_eq!(
            apply_popover_left_click(&mut state, &layout, dx, dy),
            ChromeControlOutcome::Redraw
        );
        assert!(!state.popovers.is_open());
        assert_eq!(state.modal_dialog.active_id(), Some("create-profile"));

        // Outside click dismisses popover
        state.popovers.open("menu");
        assert_eq!(
            apply_popover_left_click(&mut state, &layout, 10.0, 10.0),
            ChromeControlOutcome::Redraw
        );
        assert!(!state.popovers.is_open());
    }

    #[test]
    fn modal_dialog_cancel_confirm_and_outside_clicks() {
        let mut state = ShellState::new("default", Some("https://example.com"));
        let viewport = PixelRect {
            x: 0,
            y: 0,
            width: 1280,
            height: 800,
        };

        assert!(state.modal_dialog.open("create-profile"));
        let spec = crate::dialog_specs::dialog_spec("create-profile").expect("spec");
        let safety = state.modal_dialog.effective_safety(&spec);
        let dlg = crate::dialogs::compute_dialog_layout(viewport, &spec, safety);

        // Outside click swallowed, dialog stays open
        assert_eq!(
            apply_modal_dialog_left_click(&mut state, viewport, 5.0, 5.0),
            ChromeControlOutcome::None
        );
        assert!(state.modal_dialog.is_open());

        // Cancel click dismisses dialog
        let (cx, cy) = center(dlg.cancel_btn);
        assert_eq!(
            apply_modal_dialog_left_click(&mut state, viewport, cx, cy),
            ChromeControlOutcome::Redraw
        );
        assert!(!state.modal_dialog.is_open());

        // Confirm click closes dialog and creates profile + emits SwitchWorkspace
        assert!(state.modal_dialog.open("create-profile"));
        let (px, py) = center(dlg.primary_btn);
        assert!(matches!(
            apply_modal_dialog_left_click(&mut state, viewport, px, py),
            ChromeControlOutcome::Command(
                browsr_proto::ShellControlCommand::SwitchWorkspace { .. }
            )
        ));
        assert!(!state.modal_dialog.is_open());
    }
}
