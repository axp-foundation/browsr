//! Visual chrome property accessors, window-scoped split trees, and cache invalidation
//! for [`super::ui_state::HostUiState`].

use browsr_ui::{DevToolsDock, ProfileRowInput, SplitNode};

use super::ui_state::HostUiState;

fn split_tree_contains(node: &SplitNode, tab_id: u64) -> bool {
    match node {
        SplitNode::Leaf { tab_id: id } => *id == tab_id,
        SplitNode::Split { first, second, .. } => {
            split_tree_contains(first, tab_id) || split_tree_contains(second, tab_id)
        }
    }
}

impl HostUiState {
    /// Advance the visual UI revision and invalidate cached capture artifacts.
    pub(super) fn bump_visual_revision(&mut self) {
        self.ui.revision = self.ui.revision.saturating_add(1);
        self.cached_capture = None;
    }

    /// Return the authoritative owning window identifier.
    #[must_use]
    pub const fn window_id(&self) -> u64 {
        self.window_id
    }

    /// Update the authoritative owning window identifier and re-derive `split_pane_open`.
    pub fn set_window_id(&mut self, window_id: u64) {
        if self.window_id != window_id {
            self.window_id = window_id;
            self.ui.split_pane_open = self.split_trees.contains_key(&window_id);
            self.bump_visual_revision();
        }
    }

    /// Return the authoritative HiDPI display scale factor.
    #[must_use]
    pub const fn scale(&self) -> f32 {
        self.scale
    }

    /// Update the authoritative HiDPI display scale factor (clamped to `0.5..=4.0`).
    pub fn set_scale(&mut self, scale: f32) {
        if scale.is_finite() && scale > 0.0 {
            let clamped = scale.clamp(0.5, 4.0);
            if self.scale.to_bits() != clamped.to_bits() {
                self.scale = clamped;
                self.bump_visual_revision();
            }
        }
    }

    /// Return the canonical split-pane layout tree for the active window, if any.
    #[must_use]
    pub fn split_tree(&self) -> Option<&SplitNode> {
        self.split_trees.get(&self.window_id)
    }

    /// Update the canonical split-pane layout tree for the active window.
    pub fn set_split_tree(&mut self, tree: Option<SplitNode>) {
        self.set_split_tree_for_window(self.window_id, tree);
    }

    /// Return the canonical split-pane layout tree for `window_id`, if any.
    #[must_use]
    pub fn split_tree_for_window(&self, window_id: u64) -> Option<&SplitNode> {
        self.split_trees.get(&window_id)
    }

    /// Update the canonical split-pane layout tree for `window_id`.
    pub fn set_split_tree_for_window(&mut self, window_id: u64, tree: Option<SplitNode>) {
        let changed = match tree {
            Some(node) => {
                let prev = self.split_trees.get(&window_id);
                if prev == Some(&node) {
                    false
                } else {
                    self.split_trees.insert(window_id, node);
                    true
                }
            }
            None => self.split_trees.remove(&window_id).is_some(),
        };
        if changed {
            if window_id == self.window_id {
                self.ui.split_pane_open = self.split_trees.contains_key(&self.window_id);
            }
            self.bump_visual_revision();
        }
    }

    /// Clear `window_id`'s split tree if it references `tab_id`. Returns `true` when cleared.
    pub(crate) fn clear_split_for_tab(&mut self, window_id: u64, tab_id: u64) -> bool {
        let matches_tab = self
            .split_trees
            .get(&window_id)
            .is_some_and(|tree| split_tree_contains(tree, tab_id));
        if matches_tab {
            self.set_split_tree_for_window(window_id, None);
            true
        } else {
            false
        }
    }

    /// Return the authoritative DevTools dock placement.
    #[must_use]
    pub const fn devtools_dock(&self) -> DevToolsDock {
        self.devtools_dock
    }

    /// Update the authoritative DevTools dock placement.
    pub fn set_devtools_dock(&mut self, dock: DevToolsDock) {
        if self.devtools_dock != dock {
            self.devtools_dock = dock;
            self.bump_visual_revision();
        }
    }

    /// Update the profile list displayed in the profile switcher popover.
    pub fn set_profile_rows(&mut self, rows: Vec<ProfileRowInput>) {
        if self.profile_rows != rows {
            self.profile_rows = rows;
            self.bump_visual_revision();
        }
    }

    /// Update the profile switcher scroll offset.
    pub fn set_profile_scroll_offset(&mut self, offset: usize) {
        if self.profile_scroll_offset != offset {
            self.profile_scroll_offset = offset;
            self.bump_visual_revision();
        }
    }

    /// Update the live dark-theme preference in `UiState`.
    pub(crate) fn set_theme_dark(&mut self, dark: bool) {
        if self.ui.theme_dark != dark {
            self.ui.theme_dark = dark;
            self.bump_visual_revision();
        }
    }

    /// Update the live sidebar layout mode in `UiState`.
    pub(crate) fn set_sidebar_mode(&mut self, mode: browsr_ui::SidebarMode) {
        if self.ui.sidebar_mode != mode {
            self.ui.sidebar_mode = mode;
            self.bump_visual_revision();
        }
    }

    /// Update the live DevTools open state in `UiState`.
    pub(crate) fn set_devtools_open(&mut self, open: bool) {
        if self.ui.devtools_open != open {
            self.ui.devtools_open = open;
            self.bump_visual_revision();
        }
    }

    /// Update the live home URL in `UiState`.
    pub(crate) fn set_home_url(&mut self, url: String) {
        if self.ui.home_url != url {
            self.ui.home_url = url;
            self.bump_visual_revision();
        }
    }

    /// Update the authoritative home-button visibility flag.
    pub(crate) fn set_show_home_button(&mut self, show: bool) {
        if self.show_home_button != show {
            self.show_home_button = show;
            self.bump_visual_revision();
        }
    }

    /// Mirror the active tab's authoritative milli-scale zoom in `UiState`.
    pub(crate) fn set_zoom_milli(&mut self, zoom_milli: u32) {
        if self.ui.zoom_milli != zoom_milli {
            self.ui.zoom_milli = zoom_milli;
            self.bump_visual_revision();
        }
    }

    /// Mark `window_id` as requiring explicit viewport reconciliation after a rollback failure.
    pub(crate) fn mark_viewport_reconcile_needed(&mut self, window_id: u64) {
        self.viewport_reconcile_windows.insert(window_id);
    }

    /// Clear the viewport reconciliation flag for `window_id` after full resync succeeds.
    pub(crate) fn clear_viewport_reconcile_needed(&mut self, window_id: u64) {
        self.viewport_reconcile_windows.remove(&window_id);
    }

    /// Return `true` when `window_id` requires explicit viewport reconciliation.
    #[must_use]
    pub(crate) fn needs_viewport_reconcile(&self, window_id: u64) -> bool {
        self.viewport_reconcile_windows.contains(&window_id)
    }
}
