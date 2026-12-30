//! Real `browsr-shell` vector chrome painter wired into `browsr-host`
//! `browser.capture` (`--target window` and `--target chrome`) when compiled with
//! the `desktop` feature.

use std::sync::Arc;

use browsr_host::{ChromeFrameRenderRequest, ChromeFrameRenderer, HostError};
use browsr_proto::ThemePreference;
use browsr_shell::{
    ProfileContainer, ProfileMeta, ShellState, TextInputState, ThemeMode, UiInteractionState,
    Workspace, derive_initials, derive_tint_rgb, render_browser_chrome_only_scaled,
    render_browser_frame_with_panes_scaled, strip_url_credentials, ui_split_to_shell,
};

const DEFAULT_PROFILE_ACCENT_RGB: [u8; 3] = [0x1C, 0x7C, 0x74];

/// [`ChromeFrameRenderer`] backed by `browsr_shell::render_browser_frame_scaled`.
#[derive(Debug, Default)]
pub(crate) struct ShellChromeFrameRenderer;

/// Construct a shared [`ShellChromeFrameRenderer`] handle for [`browsr_host::BrowserServerOptions`].
#[must_use]
pub(crate) fn shell_chrome_frame_renderer() -> Arc<dyn ChromeFrameRenderer> {
    Arc::new(ShellChromeFrameRenderer)
}

impl ChromeFrameRenderer for ShellChromeFrameRenderer {
    fn render_chrome_frame(
        &self,
        req: &ChromeFrameRenderRequest<'_>,
    ) -> Result<Vec<u8>, HostError> {
        let state = build_shell_state(req.layout_input);
        let interaction = UiInteractionState::settled_for(&state);
        let (_layout, rgba) = if req.include_web_pane {
            let panes: Vec<(u64, u32, u32, &[u8])> = req
                .web_panes
                .iter()
                .map(|p| (p.tab_id, p.width, p.height, p.rgba.as_slice()))
                .collect();
            render_browser_frame_with_panes_scaled(
                &state,
                &interaction,
                req.width,
                req.height,
                req.scale,
                req.web_pane,
                &panes,
            )
        } else {
            render_browser_chrome_only_scaled(
                &state,
                &interaction,
                req.width,
                req.height,
                req.scale,
            )
        }
        .map_err(|err| HostError::Server(format!("shell chrome render failed: {err}")))?;
        Ok(rgba)
    }
}

fn build_shell_state(input: &browsr_ui::LayoutInput) -> ShellState {
    let profile_id = input.active_profile_name.trim();
    let profile_id = if profile_id.is_empty() {
        "default"
    } else {
        profile_id
    };
    let active_tab = input.tabs.iter().find(|t| t.active).or(input.tabs.first());
    let initial_url = active_tab.map(|t| strip_url_credentials(&t.url));
    let mut state = ShellState::new(profile_id, initial_url.as_deref());
    state.sidebar_mode = input.sidebar_mode;
    let (mode, pref) = if input.theme_dark {
        (ThemeMode::Dark, ThemePreference::Dark)
    } else {
        (ThemeMode::Light, ThemePreference::Light)
    };
    (state.theme_mode, state.settings.theme) = (mode, pref);
    state.settings.show_home_button = input.show_home_button;
    (state.devtools.open, state.devtools.active_tab) =
        (input.devtools_open, input.devtools_active_tab);
    state.profile_switcher.open = input.profile_switcher_open;
    state.profile_switcher.scroll_offset = input.profile_scroll_offset;
    sync_profile_rows(&mut state, &input.profile_rows);
    let tab_tuples: Vec<(u64, String, String)> = input
        .tabs
        .iter()
        .map(|tab| {
            let url = strip_url_credentials(&tab.url);
            let title = strip_url_credentials(tab.title.trim());
            (
                tab.tab_id,
                if title.is_empty() { url.clone() } else { title },
                url,
            )
        })
        .collect();
    state.apply_host_tab_sync(&tab_tuples, active_tab.map(|tab| tab.tab_id));

    if let Some(ws) = state.active_workspace_mut() {
        for tab in &mut ws.tabs {
            if let Some(src) = input.tabs.iter().find(|t| t.tab_id == tab.tab_id) {
                tab.agent_active = src.agent_active;
                tab.can_go_back = src.active && input.can_go_back;
                tab.can_go_forward = src.active && input.can_go_forward;
            }
        }
        ws.split_layout = input.split_tree.as_ref().map(ui_split_to_shell);
    }

    let omnibox = strip_url_credentials(&input.omnibox_text);
    if !omnibox.is_empty()
        && !matches!(
            omnibox.to_ascii_lowercase().as_str(),
            "about:blank" | "browsr://home"
        )
    {
        state.omnibox.text = omnibox.clone();
        state.omnibox.input = TextInputState::with_text(omnibox);
    }
    state.omnibox.focused = input.omnibox_focused;
    state
}

fn sync_profile_rows(state: &mut ShellState, rows: &[browsr_ui::ProfileRowInput]) {
    let tint = derive_tint_rgb(DEFAULT_PROFILE_ACCENT_RGB);
    for row in rows {
        let initials = derive_initials(&row.name);
        if let Some(existing) = state.profiles.iter_mut().find(|p| p.meta.id == row.id) {
            (existing.meta.display_name, existing.meta.initials) = (row.name.clone(), initials);
            continue;
        }
        let ws = Workspace {
            id: "main".into(),
            name: "Main".into(),
            tabs: Vec::new(),
            active_tab_id: None,
            split_layout: None,
        };
        let meta = ProfileMeta::preset(
            &row.id,
            &row.name,
            &initials,
            DEFAULT_PROFILE_ACCENT_RGB,
            tint,
            false,
        );
        state.profiles.push(ProfileContainer {
            meta,
            workspaces: vec![ws],
            active_workspace_id: "main".into(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use browsr_ui::{LayoutInput, ProfileRowInput, TabLayoutItem};

    fn layout_for_url(url: &str, title: &str) -> LayoutInput {
        LayoutInput {
            window_id: 1,
            show_home_button: true,
            omnibox_text: url.to_owned(),
            tabs: vec![TabLayoutItem {
                tab_id: 1,
                title: title.to_owned(),
                url: url.to_owned(),
                active: true,
                agent_active: false,
            }],
            ..LayoutInput::default()
        }
    }

    #[test]
    fn captures_show_back_and_forward_like_the_window() {
        let input = LayoutInput {
            can_go_back: true,
            ..layout_for_url("https://host.example/", "Host")
        };
        let state = build_shell_state(&input);
        assert!(state.back_command().is_some());
        assert!(state.forward_command().is_none());
    }

    #[test]
    fn tab_title_and_rendered_captures_never_leak_url_credentials() {
        let cred_url = "https://alice:s3cr3t@host.example/app";
        let clean_url = "https://host.example/app";
        let renderer = ShellChromeFrameRenderer;

        for title in [cred_url, ""] {
            let cred_input = layout_for_url(cred_url, title);
            let clean_input = layout_for_url(clean_url, clean_url);

            let state = build_shell_state(&cred_input);
            let active = state.active_tab().expect("active tab");
            assert_eq!(active.title, clean_url);
            assert_eq!(active.url, clean_url);
            assert!(!active.title.contains("alice"));
            assert!(!active.title.contains("s3cr3t"));

            for include_web_pane in [false, true] {
                let cred_rgba = renderer
                    .render_chrome_frame(&ChromeFrameRenderRequest {
                        width: 960,
                        height: 600,
                        scale: 1.0,
                        include_web_pane,
                        layout_input: &cred_input,
                        web_pane: None,
                        web_panes: &[],
                    })
                    .expect("render cred frame");
                let clean_rgba = renderer
                    .render_chrome_frame(&ChromeFrameRenderRequest {
                        width: 960,
                        height: 600,
                        scale: 1.0,
                        include_web_pane,
                        layout_input: &clean_input,
                        web_pane: None,
                        web_panes: &[],
                    })
                    .expect("render clean frame");
                assert_eq!(
                    cred_rgba, clean_rgba,
                    "credential-bearing URL must render identically to stripped URL (include_web_pane={include_web_pane})"
                );
            }
        }
    }

    #[test]
    fn build_shell_state_copies_profile_switcher_and_split_panes() {
        let mut input = layout_for_url("https://example.test", "Example");
        input.tabs.push(TabLayoutItem {
            tab_id: 2,
            title: "Second".to_owned(),
            url: "https://second.test".to_owned(),
            active: false,
            agent_active: false,
        });
        input.profile_switcher_open = true;
        input.profile_scroll_offset = 1;
        input.profile_rows = vec![
            ProfileRowInput {
                id: "default".to_owned(),
                name: "Default".to_owned(),
            },
            ProfileRowInput {
                id: "work".to_owned(),
                name: "Work".to_owned(),
            },
        ];
        input.split_tree = Some(browsr_ui::SplitNode::Split {
            axis: browsr_ui::SplitAxis::Horizontal,
            ratio_milli: browsr_ui::SplitNode::DEFAULT_RATIO_MILLI,
            first: Box::new(browsr_ui::SplitNode::Leaf { tab_id: 1 }),
            second: Box::new(browsr_ui::SplitNode::Leaf { tab_id: 2 }),
        });
        let state = build_shell_state(&input);
        assert!(state.profile_switcher.open);
        assert_eq!(state.profile_switcher.scroll_offset, 1);
        assert!(state.profiles.iter().any(|p| p.meta.id == "work"));
        assert!(
            state
                .active_workspace()
                .and_then(|ws| ws.split_layout.as_ref())
                .is_some()
        );
    }

    #[test]
    fn renderer_honors_hidpi_scale_and_chrome_only_on_browsr_urls() {
        let input = layout_for_url("browsr://home", "Home");
        let renderer = ShellChromeFrameRenderer;
        let window_rgba = renderer
            .render_chrome_frame(&ChromeFrameRenderRequest {
                width: 960,
                height: 600,
                scale: 1.0,
                include_web_pane: true,
                layout_input: &input,
                web_pane: None,
                web_panes: &[],
            })
            .expect("window render");
        let chrome_rgba = renderer
            .render_chrome_frame(&ChromeFrameRenderRequest {
                width: 960,
                height: 600,
                scale: 1.0,
                include_web_pane: false,
                layout_input: &input,
                web_pane: None,
                web_panes: &[],
            })
            .expect("chrome render");
        assert_ne!(window_rgba, chrome_rgba);

        let hidpi_rgba = renderer
            .render_chrome_frame(&ChromeFrameRenderRequest {
                width: 1280,
                height: 800,
                scale: 2.0,
                include_web_pane: false,
                layout_input: &input,
                web_pane: None,
                web_panes: &[],
            })
            .expect("hidpi render");
        assert_eq!(hidpi_rgba.len(), 1280 * 800 * 4);
    }
}
