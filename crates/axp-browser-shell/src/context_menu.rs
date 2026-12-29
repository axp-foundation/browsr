//! Right-click context menu state, hit-testing, action dispatch, and vector rendering.

use axp_browser_proto::{PageEditCommand, PageMenu, PageMenuField, SearchEngine};

use crate::model::{ShellState, ThemeMode};
use crate::page_menu::{page_items, safe_link};
use crate::shell::font_vector::{
    UiFont, draw_text_styled, measure_text_styled, vertical_center_text_y,
};
use crate::shell::layout::PixelRect;
use crate::shell::toolbar::dimmed_color;
use crate::shell::vector::{VectorPainter, clamp_scale_factor, scale_u32};
use crate::tokens::{POPOVER_RADIUS_PX, tokens_for_theme};

const MENU_WIDTH_PX: u32 = 224;
const LABEL_FONT_PX: f32 = 13.0;
/// Space left and right of a label in the menu.
const LABEL_MARGINS_PX: u32 = 34;
const MENU_ITEM_H_PX: u32 = 32;
const MENU_SEP_H_PX: u32 = 9;
const MENU_PAD_Y_PX: u32 = 6;
const MENU_RADIUS_PX: f64 = 12.0_f64.min(POPOVER_RADIUS_PX as f64);

/// Action entry displayed inside the right-click context menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextMenuAction {
    /// Navigate back in the active tab history.
    Back,
    /// Navigate forward in the active tab history.
    Forward,
    /// Reload the active tab.
    Reload,
    /// Open the targeted hyperlink in a new tab.
    OpenLinkInNewTab(String),
    /// Copy the targeted hyperlink URL to the clipboard.
    CopyLink(String),
    /// Open the DevTools drawer on the active page.
    InspectElement,
    /// Open the active page source in a new tab.
    ViewSource,
    /// Trigger saving the active page to disk.
    SavePage,
    /// Open the image under the pointer in a new tab.
    OpenImageInNewTab(String),
    /// Save the target of the link under the pointer.
    SaveLink(String),
    /// Save the image under the pointer.
    SaveImage(String),
    /// Copy the address of the image under the pointer.
    CopyImageAddress(String),
    /// Run an editing command in the page.
    Edit(PageEditCommand),
    /// Paste the clipboard into the field of the page.
    Paste,
    /// Search the web for the selected text.
    Search {
        /// Address of the search.
        url: String,
        /// Text of the menu row.
        label: String,
    },
    /// Undo the last edit in the focused omnibox.
    OmniboxUndo,
    /// Cut the active omnibox selection to the clipboard.
    OmniboxCut,
    /// Copy the active omnibox selection (or full URL) to the clipboard.
    OmniboxCopy,
    /// Paste clipboard text into the focused omnibox.
    OmniboxPaste,
    /// Paste clipboard text into the omnibox and immediately navigate.
    OmniboxPasteAndGo,
    /// Delete the active omnibox selection.
    OmniboxDelete,
    /// Select all text in the focused omnibox.
    OmniboxSelectAll,
}

impl ContextMenuAction {
    /// Return the human-readable menu label for this action.
    #[must_use]
    pub fn label(&self) -> &str {
        match self {
            Self::Back => "Back",
            Self::Forward => "Forward",
            Self::Reload => "Reload",
            Self::OpenLinkInNewTab(_) => "Open link in new tab",
            Self::CopyLink(_) => "Copy link address",
            Self::InspectElement => "Inspect element",
            Self::ViewSource => "View page source",
            Self::SavePage => "Save page as...",
            Self::OpenImageInNewTab(_) => "Open image in new tab",
            Self::CopyImageAddress(_) => "Copy image address",
            Self::SaveLink(_) => "Save link as...",
            Self::SaveImage(_) => "Save image as...",
            Self::Search { label, .. } => label,
            Self::Edit(PageEditCommand::Redo) => "Redo",
            Self::OmniboxUndo | Self::Edit(PageEditCommand::Undo) => "Undo",
            Self::OmniboxCut | Self::Edit(PageEditCommand::Cut) => "Cut",
            Self::OmniboxCopy | Self::Edit(PageEditCommand::Copy) => "Copy",
            Self::OmniboxPaste | Self::Paste => "Paste",
            Self::OmniboxPasteAndGo => "Paste and go",
            Self::OmniboxDelete | Self::Edit(PageEditCommand::Delete) => "Delete",
            Self::OmniboxSelectAll | Self::Edit(PageEditCommand::SelectAll) => "Select all",
        }
    }

    /// Return the part of the menu that the action belongs to. A line separates two parts.
    const fn part(&self) -> u8 {
        match self {
            Self::Back | Self::Forward | Self::Reload => 0,
            Self::OpenLinkInNewTab(_) | Self::SaveLink(_) | Self::CopyLink(_) => 1,
            Self::OpenImageInNewTab(_) | Self::SaveImage(_) | Self::CopyImageAddress(_) => 2,
            Self::Edit(PageEditCommand::Undo | PageEditCommand::Redo) => 3,
            Self::Edit(_) | Self::Paste | Self::Search { .. } => 4,
            Self::InspectElement | Self::ViewSource | Self::SavePage => 5,
            Self::OmniboxUndo
            | Self::OmniboxCut
            | Self::OmniboxCopy
            | Self::OmniboxPaste
            | Self::OmniboxPasteAndGo
            | Self::OmniboxDelete
            | Self::OmniboxSelectAll => 6,
        }
    }
}

/// Interactive state for the right-click context menu overlay.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ContextMenuState {
    /// Whether the menu is currently visible.
    pub open: bool,
    /// Anchor X coordinate in CSS pixels.
    pub x: f32,
    /// Anchor Y coordinate in CSS pixels.
    pub y: f32,
    /// Optional hyperlink URL under the cursor when the menu opened.
    pub link_url: Option<String>,
    /// Ordered menu items shown while open.
    pub items: Vec<ContextMenuAction>,
    /// Optional hovered row index.
    pub hovered_index: Option<usize>,
    /// Optional pressed row index.
    pub pressed_index: Option<usize>,
    /// Optional viewport `(width, height)` in CSS pixels used to clamp menu bounds.
    pub viewport: Option<(u32, u32)>,
    /// Whether the page has an earlier page to go back to.
    pub can_go_back: bool,
    /// Whether the page has a later page to go forward to.
    pub can_go_forward: bool,
    /// State of the page field that the menu is about.
    pub field: PageMenuField,
}

impl ContextMenuState {
    /// Open the context menu at `(x, y)` for an optional `link_url`.
    pub fn open_at(&mut self, x: f32, y: f32, link_url: Option<String>) {
        let menu = PageMenu {
            link_url,
            ..PageMenu::default()
        };
        self.open_page(&menu, SearchEngine::None, (x, y));
    }

    /// Open the menu that fits `menu` at `(x, y)` in the window.
    pub fn open_page(&mut self, menu: &PageMenu, engine: SearchEngine, (x, y): (f32, f32)) {
        self.items = page_items(menu, engine);
        self.field = menu.field.unwrap_or_default();
        self.link_url = menu.link_url.as_deref().and_then(safe_link);
        self.open = true;
        self.x = if x.is_finite() { x.max(0.0) } else { 0.0 };
        self.y = if y.is_finite() { y.max(0.0) } else { 0.0 };
        self.hovered_index = None;
        self.pressed_index = None;
    }

    /// Open the omnibox editing context menu at `(x, y)`.
    pub fn open_omnibox_at(&mut self, x: f32, y: f32) {
        self.open = true;
        self.x = if x.is_finite() { x.max(0.0) } else { 0.0 };
        self.y = if y.is_finite() { y.max(0.0) } else { 0.0 };
        self.link_url = None;
        self.items = vec![
            ContextMenuAction::OmniboxUndo,
            ContextMenuAction::OmniboxCut,
            ContextMenuAction::OmniboxCopy,
            ContextMenuAction::OmniboxPaste,
            ContextMenuAction::OmniboxPasteAndGo,
            ContextMenuAction::OmniboxDelete,
            ContextMenuAction::OmniboxSelectAll,
        ];
        self.hovered_index = None;
        self.pressed_index = None;
    }

    /// Close the context menu and clear transient state.
    pub fn close(&mut self) {
        self.open = false;
        self.link_url = None;
        self.items.clear();
        self.hovered_index = None;
        self.pressed_index = None;
    }

    /// Update `hovered_index` on pointer movement. Returns `true` when hover changed.
    pub fn update_hover(&mut self, x: f32, y: f32) -> bool {
        let next = self.hit_test_index(x, y);
        if self.hovered_index != next {
            self.hovered_index = next;
            true
        } else {
            false
        }
    }

    /// Update `pressed_index` on pointer press/release. Returns `true` when pressed row changed.
    pub fn update_press(&mut self, x: f32, y: f32, pressed: bool) -> bool {
        let next = if pressed {
            self.hit_test_index(x, y)
        } else {
            None
        };
        if self.pressed_index != next {
            self.pressed_index = next;
            true
        } else {
            false
        }
    }

    /// Return `true` when a horizontal section divider precedes item `index`.
    #[must_use]
    pub fn has_divider_before(&self, index: usize) -> bool {
        let before = index
            .checked_sub(1)
            .and_then(|before| self.items.get(before));
        match (before, self.items.get(index)) {
            (Some(before), Some(item)) => before.part() != item.part(),
            _ => false,
        }
    }

    fn dividers_before(&self, index: usize) -> u32 {
        (0..index.min(self.items.len()))
            .filter(|&i| self.has_divider_before(i))
            .count() as u32
    }

    /// Return the logical Y coordinate of the 1px divider line before `index`, if any.
    #[must_use]
    pub fn divider_y(&self, index: usize) -> Option<u32> {
        if !self.has_divider_before(index) {
            return None;
        }
        let item = self.item_rect(index)?;
        Some(item.y.saturating_sub(MENU_SEP_H_PX / 2 + 1))
    }

    /// Return the width that shows the longest label.
    fn width(&self) -> u32 {
        // Only the search row has a label of any length.
        let searches = self.items.iter().filter_map(|item| match item {
            ContextMenuAction::Search { label, .. } => Some(label),
            _ => None,
        });
        searches
            .map(|label| {
                measure_text_styled(LABEL_FONT_PX, UiFont::Regular, label) + LABEL_MARGINS_PX
            })
            .fold(MENU_WIDTH_PX, u32::max)
    }

    /// Return the outer bounding rectangle of the open context menu.
    #[must_use]
    pub fn menu_rect(&self) -> Option<PixelRect> {
        if !self.open || self.items.is_empty() {
            return None;
        }
        let item_count = u32::try_from(self.items.len()).unwrap_or(0);
        let sep_count = self.dividers_before(self.items.len());
        let height = MENU_PAD_Y_PX
            .saturating_mul(2)
            .saturating_add(item_count.saturating_mul(MENU_ITEM_H_PX))
            .saturating_add(sep_count.saturating_mul(MENU_SEP_H_PX));
        let raw = PixelRect {
            x: self.x.round() as u32,
            y: self.y.round() as u32,
            width: self.width(),
            height,
        };
        if let Some((cw, ch)) = self.viewport
            && cw > 0
            && ch > 0
        {
            Some(clamp_menu_rect(raw, cw, ch))
        } else {
            Some(raw)
        }
    }

    /// Return the bounding rectangle for item row `index`.
    #[must_use]
    pub fn item_rect(&self, index: usize) -> Option<PixelRect> {
        let menu = self.menu_rect()?;
        if index >= self.items.len() {
            return None;
        }
        let row = u32::try_from(index).unwrap_or(0);
        let sep_before = self.dividers_before(index.saturating_add(1));
        Some(PixelRect {
            x: menu.x.saturating_add(4),
            y: menu
                .y
                .saturating_add(MENU_PAD_Y_PX)
                .saturating_add(row.saturating_mul(MENU_ITEM_H_PX))
                .saturating_add(sep_before.saturating_mul(MENU_SEP_H_PX)),
            width: menu.width.saturating_sub(8),
            height: MENU_ITEM_H_PX,
        })
    }

    /// Return whether the item `index` can be chosen.
    #[must_use]
    pub fn is_enabled(&self, index: usize) -> bool {
        match self.items.get(index) {
            Some(ContextMenuAction::Back) => self.can_go_back,
            Some(ContextMenuAction::Forward) => self.can_go_forward,
            Some(ContextMenuAction::Edit(command)) => match command {
                PageEditCommand::Undo => self.field.can_undo,
                PageEditCommand::Redo => self.field.can_redo,
                PageEditCommand::Cut => self.field.can_copy,
                // Without a field, the menu has this row only for a selection.
                PageEditCommand::Copy => self.field.can_copy || !self.is_for_field(),
                PageEditCommand::Delete => self.field.can_delete,
                PageEditCommand::SelectAll => true,
            },
            Some(_) => true,
            None => false,
        }
    }

    fn is_for_field(&self) -> bool {
        self.items.contains(&ContextMenuAction::Paste)
    }

    /// Hit-test `(x, y)` against the open menu and return the matching action index.
    ///
    /// An item that cannot be chosen never matches.
    #[must_use]
    pub fn hit_test_index(&self, x: f32, y: f32) -> Option<usize> {
        if !self.open {
            return None;
        }
        for idx in 0..self.items.len() {
            if let Some(rect) = self.item_rect(idx)
                && rect.contains(x, y)
            {
                return self.is_enabled(idx).then_some(idx);
            }
        }
        None
    }

    /// Hit-test `(x, y)` against the open menu and return the matching [`ContextMenuAction`].
    #[must_use]
    pub fn hit_test(&self, x: f32, y: f32) -> Option<ContextMenuAction> {
        let idx = self.hit_test_index(x, y)?;
        self.items.get(idx).cloned()
    }

    /// Apply `action` to `state` and close the menu.
    ///
    /// Returns a clipboard URL payload when `action` is [`ContextMenuAction::CopyLink`].
    pub fn apply_action(state: &mut ShellState, action: ContextMenuAction) -> Option<String> {
        state.context_menu.close();
        match action {
            ContextMenuAction::OpenLinkInNewTab(url) => {
                if is_safe_link_url(&url) {
                    let trimmed = url.trim();
                    state.open_tab(trimmed, trimmed);
                }
                None
            }
            ContextMenuAction::CopyLink(url) | ContextMenuAction::CopyImageAddress(url) => {
                Some(url)
            }
            ContextMenuAction::InspectElement => {
                state.devtools.open = true;
                state
                    .devtools
                    .set_active_tab(crate::devtools::DevToolsTab::Dom);
                None
            }
            ContextMenuAction::ViewSource => {
                if let Some(url) = state.active_tab().map(|t| t.url.clone()) {
                    let src_url = if url
                        .get(..12)
                        .is_some_and(|p| p.eq_ignore_ascii_case("view-source:"))
                    {
                        url
                    } else {
                        format!("view-source:{url}")
                    };
                    state.open_tab("Page Source", &src_url);
                }
                None
            }
            ContextMenuAction::Back
            | ContextMenuAction::Forward
            | ContextMenuAction::Reload
            | ContextMenuAction::SavePage
            | ContextMenuAction::OpenImageInNewTab(_)
            | ContextMenuAction::SaveLink(_)
            | ContextMenuAction::SaveImage(_)
            | ContextMenuAction::Search { .. }
            | ContextMenuAction::Edit(_)
            | ContextMenuAction::Paste
            | ContextMenuAction::OmniboxUndo
            | ContextMenuAction::OmniboxCut
            | ContextMenuAction::OmniboxCopy
            | ContextMenuAction::OmniboxPaste
            | ContextMenuAction::OmniboxPasteAndGo
            | ContextMenuAction::OmniboxDelete
            | ContextMenuAction::OmniboxSelectAll => None,
        }
    }
}

/// Render the open context menu at `1.0x` scale using Browsr Light/Dark design tokens.
pub fn draw_context_menu(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    menu: &ContextMenuState,
    theme: ThemeMode,
    accent: [u8; 4],
) {
    draw_context_menu_scaled(buf, cw, ch, menu, theme, accent, 1.0);
}

/// Render the open context menu scaled for HiDPI displays using Browsr Light/Dark design tokens.
pub fn draw_context_menu_scaled(
    buf: &mut [u8],
    cw: u32,
    ch: u32,
    menu: &ContextMenuState,
    theme: ThemeMode,
    accent: [u8; 4],
    scale: f32,
) {
    let Some(raw_rect) = menu.menu_rect() else {
        return;
    };
    if cw == 0 || ch == 0 {
        return;
    }
    let s = clamp_scale_factor(scale);
    let logical_w = (cw as f32 / s).round().max(1.0) as u32;
    let logical_h = (ch as f32 / s).round().max(1.0) as u32;
    let rect = clamp_menu_rect(raw_rect, logical_w, logical_h);
    let tokens = tokens_for_theme(theme);
    let panel_bg = [tokens.panel[0], tokens.panel[1], tokens.panel[2], 248];

    let mut painter = VectorPainter::new(cw, ch);
    painter.set_scale(s);
    painter.draw_shadow_stack(rect, MENU_RADIUS_PX, 1.0);
    painter.fill_rounded_rect(rect, MENU_RADIUS_PX, panel_bg);
    painter.stroke_rounded_rect(rect, MENU_RADIUS_PX, 1.0, tokens.separator);

    for (idx, _item) in menu.items.iter().enumerate() {
        let Some(row_rect) = menu.item_rect(idx) else {
            continue;
        };
        if let Some(div_y) = menu.divider_y(idx) {
            painter.fill_rounded_rect(
                PixelRect {
                    x: rect.x.saturating_add(10),
                    y: div_y,
                    width: rect.width.saturating_sub(20),
                    height: 1,
                },
                0.0,
                tokens.separator,
            );
        }
        if menu.pressed_index == Some(idx) {
            painter.fill_rounded_rect(row_rect, 8.0, tokens.tint);
            painter.stroke_rounded_rect(row_rect, 8.0, 1.5, accent);
        } else if menu.hovered_index == Some(idx) {
            painter.fill_rounded_rect(row_rect, 8.0, tokens.hover);
            painter.stroke_rounded_rect(row_rect, 8.0, 1.0, accent);
        }
    }
    painter.render_into_rgba(buf, cw, ch);

    for (idx, item) in menu.items.iter().enumerate() {
        let Some(row_rect) = menu.item_rect(idx) else {
            continue;
        };
        let ty = vertical_center_text_y(
            scale_u32(row_rect.y, s),
            scale_u32(row_rect.height, s),
            13.0 * s,
            UiFont::Regular,
        );
        let max_w = row_rect.width.saturating_sub(20);
        draw_text_styled(
            buf,
            cw,
            ch,
            scale_u32(row_rect.x.saturating_add(10), s),
            ty,
            scale_u32(max_w, s),
            13.0 * s,
            UiFont::Regular,
            if menu.is_enabled(idx) {
                tokens.ink
            } else {
                dimmed_color(tokens.ink)
            },
            item.label(),
        );
    }
}

pub(crate) fn is_safe_link_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("axp://")
        || lower.starts_with("browsr://")
}

fn clamp_menu_rect(rect: PixelRect, cw: u32, ch: u32) -> PixelRect {
    let width = rect.width.min(cw);
    let height = rect.height.min(ch);
    let x = rect.x.min(cw.saturating_sub(width));
    let y = rect.y.min(ch.saturating_sub(height));
    PixelRect {
        x,
        y,
        width,
        height,
    }
}
