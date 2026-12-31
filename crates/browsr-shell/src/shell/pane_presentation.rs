//! Single authoritative per-pane presentation model shared by CPU and GPU compositors.

use std::collections::HashMap;
use std::sync::Arc;

use browsr_present::{DamageRect, ViewerInputEvent};

use crate::internal_pages::is_internal_url;
use crate::model::{ShellState, TabItem};
use crate::shell::layout::{PixelRect, ShellLayout};

/// Explicit pane-targeted input routing state separating hover, keyboard focus, and pointer capture.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PaneInputState {
    /// Tab ID currently under the pointer (receives hover moves without stealing focus).
    pub hovered_tab: Option<u64>,
    /// Tab ID currently holding keyboard focus.
    pub focused_tab: Option<u64>,
    /// Tab ID that captured the currently pressed pointer button.
    pub captured_tab: Option<u64>,
}

/// Map window CSS coordinate `point` into signed page-local coordinates for `tab_id`
/// without clamping negative or out-of-bounds values (used for drag auto-scroll).
#[must_use]
pub fn pane_signed_page_point(
    layout: &ShellLayout,
    tab_id: u64,
    fallback_page_size: Option<(u32, u32)>,
    point: (f32, f32),
) -> (i32, i32) {
    if layout.panes.len() > 1
        && let Some(rect) = pane_rect_for_tab(layout, tab_id)
    {
        let (x, y) = crate::app_events::page_point(rect, Some((rect.width, rect.height)), point);
        return (x.round() as i32, y.round() as i32);
    }
    let (x, y) = crate::app_events::page_point(layout.content, fallback_page_size, point);
    (x.round() as i32, y.round() as i32)
}

/// Route a pointer hover transition across split panes using `TargetPane` events.
///
/// While `input.captured_tab` is `Some(cap_id)`, moves stay pinned to `cap_id` without altering
/// `hovered_tab` or `focused_tab`. When uncaptured and crossing panes, emits `PointerLeave` to
/// the previous hovered pane before emitting `PointerMove` to the new hovered pane.
pub fn route_pane_hover(
    input: &mut PaneInputState,
    next_tab: Option<u64>,
    point: Option<(u32, u32)>,
    out: &mut Vec<ViewerInputEvent>,
) {
    if let Some(cap_id) = input.captured_tab {
        if let Some((x, y)) = point {
            out.push(ViewerInputEvent::TargetPane {
                tab_id: cap_id,
                event: Box::new(ViewerInputEvent::PointerMove { x, y }),
            });
        }
        return;
    }
    if input.hovered_tab != next_tab {
        if let Some(prev_id) = input.hovered_tab.take() {
            out.push(ViewerInputEvent::TargetPane {
                tab_id: prev_id,
                event: Box::new(ViewerInputEvent::PointerLeave),
            });
        }
        input.hovered_tab = next_tab;
    }
    if let (Some(tab_id), Some((x, y))) = (next_tab, point) {
        out.push(ViewerInputEvent::TargetPane {
            tab_id,
            event: Box::new(ViewerInputEvent::PointerMove { x, y }),
        });
    }
}

/// Resolve the hovered/captured pane for CSS coordinate `(cx, cy)` and queue `TargetPane` events.
pub fn dispatch_pane_hover_at(
    input: &mut PaneInputState,
    layout: Option<&ShellLayout>,
    page_size: Option<(u32, u32)>,
    any_button_down: bool,
    at_css: (f32, f32),
    out: &mut Vec<ViewerInputEvent>,
) {
    let next_tab =
        layout.and_then(
            |l| match crate::shell::layout::hit_test_shell(l, at_css.0, at_css.1) {
                crate::shell::layout::ShellHitTarget::ContentPane { tab_id, .. } => Some(tab_id),
                _ => None,
            },
        );
    let target_tab = if any_button_down {
        input.captured_tab.or(next_tab)
    } else {
        next_tab
    };
    let at =
        target_tab.and_then(|tid| layout.map(|l| pane_local_page_place(l, tid, page_size, at_css)));
    route_pane_hover(input, next_tab, at, out);
}

/// Record a new frame for `tab_id` with a strictly per-tab monotonic upload generation.
///
/// Per-tab counters ensure alternating frames from companion split panes never create
/// artificial generation gaps that would defeat partial damage uploads.
pub(crate) fn record_pane_frame_entry(
    pane_frames: &mut HashMap<u64, PaneFrameEntry>,
    tab_id: u64,
    width: u32,
    height: u32,
    damage: DamageRect,
    rgba: Arc<[u8]>,
) -> u64 {
    let generation = pane_frames
        .get(&tab_id)
        .map_or(0, |e| e.generation)
        .saturating_add(1);
    pane_frames.insert(
        tab_id,
        PaneFrameEntry {
            width,
            height,
            damage,
            rgba,
            generation,
        },
    );
    generation
}

/// Cached RGBA frame for one tab paired with a monotonic upload generation.
#[derive(Debug, Clone)]
pub struct PaneFrameEntry {
    /// Frame width in physical pixels.
    pub width: u32,
    /// Frame height in physical pixels.
    pub height: u32,
    /// Damaged sub-rectangle of the frame.
    pub damage: DamageRect,
    /// Raw RGBA pixel bytes shared without cloning via [`Arc`].
    pub rgba: Arc<[u8]>,
    /// Monotonic generation assigned when this frame arrived.
    pub generation: u64,
}

/// Coalesces rapid split-divider pointer drags into at most one command per display frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DividerDragCoalescer {
    pending: Option<(u64, u16)>,
    last_sent: Option<(u64, u16)>,
}

impl DividerDragCoalescer {
    /// Record the latest dragged divider ratio for `window_id`.
    pub fn record(&mut self, window_id: u64, ratio_milli: u16) {
        self.pending = Some((window_id, ratio_milli));
    }

    /// Consume the pending ratio if it differs from the last sent value.
    pub fn flush(&mut self) -> Option<(u64, u16)> {
        let next = self.pending.take()?;
        if self.last_sent == Some(next) {
            return None;
        }
        self.last_sent = Some(next);
        Some(next)
    }

    /// Clear any pending and last-sent state when a drag session is reset.
    pub fn reset(&mut self) {
        self.pending = None;
        self.last_sent = None;
    }
}

/// Look up a tab by `tab_id` in the active workspace.
#[must_use]
pub fn tab_by_id(state: &ShellState, tab_id: u64) -> Option<&TabItem> {
    state
        .active_workspace()
        .and_then(|ws| ws.tabs.iter().find(|t| t.tab_id == tab_id))
}

/// Return `true` when `tab_id` currently shows a built-in `browsr://` internal URL.
#[must_use]
pub fn tab_is_internal_url(state: &ShellState, tab_id: u64) -> bool {
    tab_by_id(state, tab_id).is_some_and(|t| is_internal_url(t.shown_url()))
}

/// Return `true` when `tab_id` currently shows `browsr://home`.
#[must_use]
pub fn tab_is_home_url(state: &ShellState, tab_id: u64) -> bool {
    tab_by_id(state, tab_id).is_some_and(|t| t.url.trim().eq_ignore_ascii_case("browsr://home"))
}

/// Return the pane rectangle for `tab_id` in `layout`, falling back to `layout.content`
/// when `layout.panes` is empty.
#[must_use]
pub fn pane_rect_for_tab(layout: &ShellLayout, tab_id: u64) -> Option<PixelRect> {
    if layout.panes.is_empty() {
        return Some(layout.content);
    }
    layout
        .panes
        .iter()
        .find(|(id, _)| *id == tab_id)
        .map(|(_, rect)| *rect)
}

/// Map window CSS coordinate `point` into page-local CSS pixels for `tab_id`.
///
/// In split mode (`layout.panes.len() > 1`), maps relative to the pane's own rectangle
/// and size rather than full `layout.content` or `fallback_page_size`.
#[must_use]
pub fn pane_local_page_point(
    layout: &ShellLayout,
    tab_id: u64,
    fallback_page_size: Option<(u32, u32)>,
    point: (f32, f32),
) -> (f32, f32) {
    if layout.panes.len() > 1
        && let Some(rect) = pane_rect_for_tab(layout, tab_id)
    {
        return crate::app_events::page_point(rect, Some((rect.width, rect.height)), point);
    }
    crate::app_events::page_point(layout.content, fallback_page_size, point)
}

/// Map window CSS coordinate `point` into clamped integer page coordinates for `tab_id`.
#[must_use]
pub fn pane_local_page_place(
    layout: &ShellLayout,
    tab_id: u64,
    fallback_page_size: Option<(u32, u32)>,
    point: (f32, f32),
) -> (u32, u32) {
    if layout.panes.len() > 1
        && let Some(rect) = pane_rect_for_tab(layout, tab_id)
    {
        let (x, y) = crate::app_events::page_point(rect, Some((rect.width, rect.height)), point);
        return (
            crate::app_events::css_coord_u32(x).min(rect.width.saturating_sub(1)),
            crate::app_events::css_coord_u32(y).min(rect.height.saturating_sub(1)),
        );
    }
    let (w, h) = fallback_page_size.unwrap_or((layout.content.width, layout.content.height));
    let (x, y) = crate::app_events::page_point(layout.content, fallback_page_size, point);
    (
        crate::app_events::css_coord_u32(x).min(w.saturating_sub(1)),
        crate::app_events::css_coord_u32(y).min(h.saturating_sub(1)),
    )
}

/// Return visible web `tab_id`s whose cached frame generation differs from the GPU upload generation.
#[must_use]
pub fn visible_dirty_pane_ids(
    state: &ShellState,
    layout: Option<&ShellLayout>,
    pane_frames: &HashMap<u64, PaneFrameEntry>,
    uploaded_gen: impl Fn(u64) -> Option<u64>,
) -> Vec<u64> {
    let visible: Vec<u64> = match layout {
        Some(l) if !l.panes.is_empty() => l.panes.iter().map(|(id, _)| *id).collect(),
        _ => state.active_tab().map_or_else(Vec::new, |t| vec![t.tab_id]),
    };
    visible
        .into_iter()
        .filter(|&tab_id| {
            !tab_is_internal_url(state, tab_id)
                && pane_frames
                    .get(&tab_id)
                    .is_some_and(|entry| uploaded_gen(tab_id) != Some(entry.generation))
        })
        .collect()
}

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

    #[test]
    fn split_right_pane_pointer_mapping_and_capture_pinning() {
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
                ratio: 0.7,
                first: Box::new(SplitNode::Leaf { tab_id: 1 }),
                second: Box::new(SplitNode::Leaf { tab_id: 2 }),
            });
        }
        let mut layout = compute_shell_layout(&state, 1200, 600);
        // Set exact 70/30 content and panes rects (1200px content, left 0..840, right 840..1200).
        layout.content = PixelRect {
            x: 0,
            y: 0,
            width: 1200,
            height: 600,
        };
        layout.panes = vec![
            (
                1,
                PixelRect {
                    x: 0,
                    y: 0,
                    width: 840,
                    height: 600,
                },
            ),
            (
                2,
                PixelRect {
                    x: 840,
                    y: 0,
                    width: 360,
                    height: 600,
                },
            ),
        ];
        // Click at x=900 inside right pane (x=840) maps to page_x == 60.0 (not 900.0).
        let (px, py) = pane_local_page_point(&layout, 2, Some((1200, 600)), (900.0, 120.0));
        assert_eq!((px, py), (60.0, 120.0));
        // Captured pointer on pane 2 moving into pane 1 (x=100) clamps to left edge (0) of pane 2.
        assert_eq!(
            pane_local_page_place(&layout, 2, Some((1200, 600)), (100.0, 50.0)),
            (0, 50)
        );
        // Captured pointer on pane 1 moving into pane 2 (x=950) clamps to right edge (839) of pane 1.
        assert_eq!(
            pane_local_page_place(&layout, 1, Some((1200, 600)), (950.0, 50.0)),
            (839, 50)
        );
    }

    #[test]
    fn mixed_internal_and_web_url_checks_hit_tab_id_not_active_tab() {
        let mut state = ShellState::new("default", Some("browsr://settings"));
        state.apply_host_tab_sync(
            &[
                (1, "Settings".to_owned(), "browsr://settings".to_owned()),
                (2, "Web".to_owned(), "https://example.com/".to_owned()),
            ],
            Some(1),
        );
        assert!(tab_is_internal_url(&state, 1));
        assert!(!tab_is_internal_url(&state, 2));
        // Flip active tab to web; tab 1 must still resolve as internal.
        state.apply_host_tab_sync(
            &[
                (1, "Settings".to_owned(), "browsr://settings".to_owned()),
                (2, "Web".to_owned(), "https://example.com/".to_owned()),
            ],
            Some(2),
        );
        assert!(tab_is_internal_url(&state, 1));
        assert!(!tab_is_internal_url(&state, 2));
    }

    #[test]
    fn visible_only_generation_upload_gating() {
        let mut state = ShellState::new("default", Some("https://a.example/"));
        state.apply_host_tab_sync(
            &[
                (1, "A".to_owned(), "https://a.example/".to_owned()),
                (2, "B".to_owned(), "https://b.example/".to_owned()),
                (3, "C".to_owned(), "https://c.example/".to_owned()),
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
        let mk = |generation| PaneFrameEntry {
            width: 4,
            height: 4,
            damage: DamageRect {
                x: 0,
                y: 0,
                width: 4,
                height: 4,
            },
            rgba: Arc::from(vec![0; 64]),
            generation,
        };
        let mut frames = HashMap::new();
        frames.insert(1, mk(2)); // animated visible tab A
        frames.insert(2, mk(1)); // unchanged visible tab B
        frames.insert(3, mk(5)); // changed hidden tab C
        let mut uploaded = HashMap::from([(1, 1u64), (2, 1u64)]);
        let dirty = visible_dirty_pane_ids(&state, Some(&layout), &frames, |id| {
            uploaded.get(&id).copied()
        });
        assert_eq!(dirty, vec![1]);
        uploaded.insert(1, 2);
        // Nothing dirty on next frame.
        assert!(
            visible_dirty_pane_ids(&state, Some(&layout), &frames, |id| uploaded
                .get(&id)
                .copied())
            .is_empty()
        );
        // Making hidden tab C visible uploads tab C once.
        if let Some(ws) = state.active_workspace_mut() {
            ws.split_layout = Some(SplitNode::Split {
                axis: SplitAxis::Horizontal,
                ratio: 0.5,
                first: Box::new(SplitNode::Leaf { tab_id: 1 }),
                second: Box::new(SplitNode::Leaf { tab_id: 3 }),
            });
        }
        let layout_c = compute_shell_layout(&state, 1000, 600);
        let dirty_c = visible_dirty_pane_ids(&state, Some(&layout_c), &frames, |id| {
            uploaded.get(&id).copied()
        });
        assert_eq!(dirty_c, vec![3]);
        uploaded.insert(3, 5);
        assert!(
            visible_dirty_pane_ids(&state, Some(&layout_c), &frames, |id| uploaded
                .get(&id)
                .copied())
            .is_empty()
        );
    }

    #[test]
    fn divider_drag_coalescer_emits_once_per_flush_and_deduplicates() {
        let mut c = DividerDragCoalescer::default();
        for ratio in [510, 540, 580, 620, 700] {
            c.record(1, ratio);
        }
        assert_eq!(c.flush(), Some((1, 700)));
        assert_eq!(c.flush(), None);
        c.record(1, 700);
        assert_eq!(c.flush(), None);
        c.record(1, 650);
        assert_eq!(c.flush(), Some((1, 650)));
    }

    #[test]
    fn route_pane_hover_cross_pane_emits_leave_and_move_without_focus_change() {
        let mut input = PaneInputState {
            hovered_tab: Some(1),
            focused_tab: Some(1),
            captured_tab: None,
        };
        let mut out = Vec::new();
        route_pane_hover(&mut input, Some(2), Some((12, 34)), &mut out);
        assert_eq!(input.hovered_tab, Some(2));
        assert_eq!(input.focused_tab, Some(1));
        assert_eq!(
            out,
            vec![
                ViewerInputEvent::TargetPane {
                    tab_id: 1,
                    event: Box::new(ViewerInputEvent::PointerLeave),
                },
                ViewerInputEvent::TargetPane {
                    tab_id: 2,
                    event: Box::new(ViewerInputEvent::PointerMove { x: 12, y: 34 }),
                },
            ]
        );
        // Captured pane pins moves without changing hovered_tab or focused_tab.
        input.captured_tab = Some(1);
        out.clear();
        route_pane_hover(&mut input, Some(2), Some((5, 6)), &mut out);
        assert_eq!(input.hovered_tab, Some(2));
        assert_eq!(input.focused_tab, Some(1));
        assert_eq!(
            out,
            vec![ViewerInputEvent::TargetPane {
                tab_id: 1,
                event: Box::new(ViewerInputEvent::PointerMove { x: 5, y: 6 }),
            }]
        );
    }

    #[test]
    fn pane_signed_page_point_preserves_negative_and_overflow_coords() {
        let mut state = ShellState::new("default", Some("https://a.example/"));
        state.apply_host_tab_sync(
            &[
                (1, "A".to_owned(), "https://a.example/".to_owned()),
                (2, "B".to_owned(), "https://b.example/".to_owned()),
            ],
            Some(2),
        );
        let mut layout = compute_shell_layout(&state, 1200, 600);
        layout.content = PixelRect {
            x: 0,
            y: 0,
            width: 1200,
            height: 600,
        };
        layout.panes = vec![
            (
                1,
                PixelRect {
                    x: 0,
                    y: 0,
                    width: 840,
                    height: 600,
                },
            ),
            (
                2,
                PixelRect {
                    x: 840,
                    y: 0,
                    width: 360,
                    height: 600,
                },
            ),
        ];
        assert_eq!(
            pane_signed_page_point(&layout, 2, Some((1200, 600)), (800.0, 650.0)),
            (-40, 650)
        );
    }

    #[test]
    fn alternating_tab_frames_preserve_per_tab_contiguous_damage_continuity() {
        let mut frames = HashMap::new();
        let partial = DamageRect {
            x: 10,
            y: 20,
            width: 30,
            height: 40,
        };
        let full = DamageRect {
            x: 0,
            y: 0,
            width: 200,
            height: 100,
        };
        assert_eq!(
            record_pane_frame_entry(&mut frames, 1, 200, 100, partial, Arc::from([0u8; 4])),
            1
        );
        assert_eq!(
            record_pane_frame_entry(&mut frames, 2, 200, 100, partial, Arc::from([0u8; 4])),
            1
        );
        let a2 = record_pane_frame_entry(&mut frames, 1, 200, 100, partial, Arc::from([0u8; 4]));
        let b2 = record_pane_frame_entry(&mut frames, 2, 200, 100, partial, Arc::from([0u8; 4]));
        assert_eq!((a2, b2), (2, 2));
        assert_eq!(
            crate::gpu::resolve_pane_upload_rect(partial, 200, 100, false, 1, a2),
            Some(partial)
        );
        assert_eq!(
            crate::gpu::resolve_pane_upload_rect(partial, 200, 100, false, 1, b2),
            Some(partial)
        );
        assert_eq!(
            record_pane_frame_entry(&mut frames, 1, 200, 100, partial, Arc::from([0u8; 4])),
            3
        );
        let a4 = record_pane_frame_entry(&mut frames, 1, 200, 100, partial, Arc::from([0u8; 4]));
        assert_eq!(a4, 4);
        assert_eq!(
            crate::gpu::resolve_pane_upload_rect(partial, 200, 100, false, 2, a4),
            Some(full)
        );
    }
}
