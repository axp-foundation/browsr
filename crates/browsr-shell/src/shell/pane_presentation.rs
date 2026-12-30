//! Single authoritative per-pane presentation model shared by CPU and GPU compositors.

use crate::internal_pages::is_internal_url;
use crate::model::ShellState;
use crate::shell::layout::{PixelRect, ShellLayout};

/// Content classification for a single browser pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaneContent {
    /// Live webpage surface owned by the pane's `tab_id`.
    Web,
    /// Built-in `browsr://` internal screen rendered for the pane's own URL.
    Internal {
        /// Internal route URL assigned to this pane.
        url: String,
    },
    /// No surface is currently available for this pane's `tab_id` (render backdrop only).
    Loading,
}

/// Resolved presentation descriptor for one visible pane in a [`ShellLayout`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanePresentation {
    /// Authoritative tab identifier displayed in this pane.
    pub tab_id: u64,
    /// Pane rectangle in logical CSS pixels.
    pub rect: PixelRect,
    /// Whether this pane corresponds to the window's active focused tab.
    pub focused: bool,
    /// Resolved content kind for this pane.
    pub content: PaneContent,
}

/// Resolve presentation descriptors for every visible pane in `layout`.
///
/// A web pane resolves to [`PaneContent::Web`] strictly when `has_web_surface(tab_id)` returns
/// `true`; missing surfaces resolve to [`PaneContent::Loading`] (never a cross-tab fallback).
#[must_use]
pub fn resolve_pane_presentations(
    state: &ShellState,
    layout: &ShellLayout,
    has_web_surface: impl Fn(u64) -> bool,
) -> Vec<PanePresentation> {
    let active_tab_id = state.active_tab().map(|t| t.tab_id);
    if layout.panes.is_empty() {
        let Some(tab) = state.active_tab() else {
            return Vec::new();
        };
        let url = tab.shown_url();
        let content = if is_internal_url(url) {
            PaneContent::Internal {
                url: url.to_owned(),
            }
        } else if has_web_surface(tab.tab_id) {
            PaneContent::Web
        } else {
            PaneContent::Loading
        };
        return vec![PanePresentation {
            tab_id: tab.tab_id,
            rect: layout.content,
            focused: true,
            content,
        }];
    }
    let is_split = layout.panes.len() > 1;
    layout
        .panes
        .iter()
        .map(|&(tab_id, rect)| {
            let tab_url = state
                .active_workspace()
                .and_then(|ws| ws.tabs.iter().find(|t| t.tab_id == tab_id))
                .map(|t| t.shown_url());
            let content = match tab_url {
                Some(url) if is_internal_url(url) => PaneContent::Internal {
                    url: url.to_owned(),
                },
                Some(_) if has_web_surface(tab_id) => PaneContent::Web,
                None if !is_split && has_web_surface(tab_id) => PaneContent::Web,
                _ => PaneContent::Loading,
            };
            PanePresentation {
                tab_id,
                rect,
                focused: active_tab_id == Some(tab_id),
                content,
            }
        })
        .collect()
}

/// Logical CSS pixel tolerance on each side of the split divider handle for pointer grabs.
pub const SPLIT_HANDLE_GRAB_TOLERANCE_PX: f32 = 6.0;

/// Return `true` when logical CSS coordinate `(x, y)` lies inside the split divider grab zone.
#[must_use]
pub fn hit_test_split_handle(layout: &ShellLayout, x: f32, y: f32) -> bool {
    let Some(handle) = browsr_ui::split_handle_rect(&layout.panes) else {
        return false;
    };
    let min_x = handle.x as f32 - SPLIT_HANDLE_GRAB_TOLERANCE_PX;
    let max_x = handle.x.saturating_add(handle.width) as f32 + SPLIT_HANDLE_GRAB_TOLERANCE_PX;
    let min_y = handle.y as f32;
    let max_y = handle.y.saturating_add(handle.height) as f32;
    x >= min_x && x <= max_x && y >= min_y && y <= max_y
}

/// Compute a clamped milli-ratio (`100..=900`) for horizontal split divider position `x`.
#[must_use]
pub fn split_ratio_milli_at_x(layout: &ShellLayout, x: f32) -> Option<u16> {
    if layout.panes.len() < 2 || layout.content.width == 0 {
        return None;
    }
    let ratio = (x - layout.content.x as f32) / layout.content.width as f32;
    Some(browsr_ui::SplitNode::clamp_ratio_milli(ratio))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::layout::compute_shell_layout;
    use crate::split_layout::{SplitAxis, SplitNode};

    #[test]
    fn split_divider_hit_test_and_ratio_clamp() {
        let mut state = ShellState::new("default", Some("https://a.example/"));
        state.apply_host_tab_sync(
            &[
                (1, "A".to_owned(), "https://a.example/".to_owned()),
                (2, "B".to_owned(), "https://b.example/".to_owned()),
            ],
            Some(1),
        );
        if let Some(ws) = state.active_workspace_mut() {
            ws.split_layout = Some(SplitNode::Split {
                axis: SplitAxis::Horizontal,
                ratio: 0.5,
                first: Box::new(SplitNode::Leaf { tab_id: 1 }),
                second: Box::new(SplitNode::Leaf { tab_id: 2 }),
            });
        }
        let layout = compute_shell_layout(&state, 1000, 600);
        let handle = browsr_ui::split_handle_rect(&layout.panes).expect("split handle");
        let hx = handle.x as f32 + handle.width as f32 * 0.5;
        let hy = handle.y as f32 + handle.height as f32 * 0.5;
        assert!(hit_test_split_handle(&layout, hx, hy));
        assert!(hit_test_split_handle(&layout, hx + 5.0, hy));
        assert!(!hit_test_split_handle(&layout, hx + 40.0, hy));
        let ratio_70 = split_ratio_milli_at_x(
            &layout,
            layout.content.x as f32 + layout.content.width as f32 * 0.7,
        )
        .expect("ratio");
        assert!((i32::from(ratio_70) - 700).abs() <= 2);
        assert_eq!(
            split_ratio_milli_at_x(&layout, layout.content.x as f32 - 50.0),
            Some(100)
        );
        assert_eq!(
            split_ratio_milli_at_x(
                &layout,
                layout.content.x as f32 + layout.content.width as f32 + 50.0
            ),
            Some(900)
        );
    }

    #[test]
    fn mixed_and_dual_web_panes_resolve_without_cross_tab_fallback() {
        let mut state = ShellState::new("default", Some("browsr://settings"));
        state.apply_host_tab_sync(
            &[
                (1, "Settings".to_owned(), "browsr://settings".to_owned()),
                (2, "Web".to_owned(), "https://example.com/".to_owned()),
            ],
            Some(1),
        );
        if let Some(ws) = state.active_workspace_mut() {
            ws.split_layout = Some(SplitNode::Split {
                axis: SplitAxis::Horizontal,
                ratio: 0.5,
                first: Box::new(SplitNode::Leaf { tab_id: 1 }),
                second: Box::new(SplitNode::Leaf { tab_id: 2 }),
            });
        }
        let layout = compute_shell_layout(&state, 1000, 600);
        let pres = resolve_pane_presentations(&state, &layout, |id| id == 2);
        assert_eq!(pres.len(), 2);
        assert!(
            matches!(pres[0].content, PaneContent::Internal { ref url } if url == "browsr://settings")
        );
        assert_eq!(pres[1].content, PaneContent::Web);
        assert!(pres[0].focused && !pres[1].focused);

        let missing = resolve_pane_presentations(&state, &layout, |id| id == 1);
        assert_eq!(missing[1].content, PaneContent::Loading);
    }

    #[test]
    fn two_tabs_with_same_internal_url_emit_distinct_tab_ids_in_hits() {
        let mut state = ShellState::new("default", Some("browsr://unknown-page-a"));
        state.apply_host_tab_sync(
            &[
                (10, "Err1".to_owned(), "browsr://offline".to_owned()),
                (20, "Err2".to_owned(), "browsr://offline".to_owned()),
            ],
            Some(10),
        );
        let rect = PixelRect {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        };
        let hits_10 = crate::internal_pages::build_internal_page_hits_for_tab(
            &state,
            10,
            "browsr://offline",
            rect,
        );
        let hits_20 = crate::internal_pages::build_internal_page_hits_for_tab(
            &state,
            20,
            "browsr://offline",
            rect,
        );
        assert!(hits_10.iter().any(|h| matches!(
            h.target,
            crate::internal_pages::InternalHitTarget::CloseTab(10)
        )));
        assert!(hits_20.iter().any(|h| matches!(
            h.target,
            crate::internal_pages::InternalHitTarget::CloseTab(20)
        )));
    }
}
