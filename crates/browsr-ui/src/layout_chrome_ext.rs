//! Canonical DevTools docking, top-tab clamping, and command-palette geometry math.

use serde::{Deserialize, Serialize};

use crate::layout_types::{DevToolsTab, PixelRect};

/// Maximum number of visible result rows rendered in the Command Palette overlay.
pub const COMMAND_PALETTE_MAX_ROWS: usize = 6;
/// Minimum top-tab pill width in logical CSS pixels.
pub const MIN_TOP_TAB_W_PX: u32 = 72;
/// Horizontal gap between top-tab pills in logical CSS pixels.
pub const TOP_TAB_GAP_PX: u32 = 4;
/// Width reserved on the right side of the top tab strip for the new-tab button.
pub const TOP_NEW_TAB_RESERVE_PX: u32 = 36;

/// Docking mode of the developer tools panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DevToolsDock {
    /// Docked along the bottom edge of the content region.
    #[default]
    Bottom,
    /// Docked along the right edge of the content region.
    Right,
    /// Floating panel inset inside the content region.
    Detached,
}

/// Shared logical-CSS geometry for the Command Palette overlay card, search bar, and rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandPaletteRects {
    /// Outer palette card bounds.
    pub card: PixelRect,
    /// Top search input bounds.
    pub search: PixelRect,
    /// Y coordinate of the horizontal divider below the search input.
    pub divider_y: u32,
    /// Height of each result row in logical CSS pixels.
    pub row_h: u32,
    /// Height of the bottom keyboard-hints footer in logical CSS pixels.
    pub footer_h: u32,
    /// Y coordinate of the top of the footer (rows do not extend past this).
    pub bottom_limit: u32,
    /// Bounding rectangle for each visible result row, in order.
    pub rows: Vec<PixelRect>,
}

/// Logical-CSS hit rectangles for DevTools header action buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DevToolsHeaderRects {
    /// Element picker (`Crosshair`) button (visible when `dock.width >= 160`).
    pub element_picker: PixelRect,
    /// Device emulation (`Smartphone`) toggle button (visible when `dock.width >= 160`).
    pub device_emulation: PixelRect,
    /// Dock position toggle button (`Bottom -> Right -> Detached`).
    pub dock_toggle: PixelRect,
    /// DevTools settings (`Settings`) button (visible when `dock.width >= 300`).
    pub settings: PixelRect,
    /// Close DevTools (`x`) button.
    pub close: PixelRect,
}

/// Clamp top-tab strip pill rectangles so they never overlap the new-tab button.
pub fn clamp_top_tab_strip_rects(strip: PixelRect, tab_rects: &mut Vec<(u64, PixelRect)>) {
    let count = u32::try_from(tab_rects.len()).unwrap_or(u32::MAX);
    if count == 0 || strip.width <= TOP_NEW_TAB_RESERVE_PX {
        return;
    }
    let max_x = strip
        .x
        .saturating_add(strip.width)
        .saturating_sub(TOP_NEW_TAB_RESERVE_PX);
    let start_x = strip.x.saturating_add(8);
    let usable_w = max_x.saturating_sub(start_x);
    if usable_w == 0 {
        tab_rects.clear();
        return;
    }
    let total_gaps = TOP_TAB_GAP_PX.saturating_mul(count.saturating_sub(1));
    let raw_w = usable_w.saturating_sub(total_gaps) / count;
    let pill_w = raw_w.clamp(MIN_TOP_TAB_W_PX.min(usable_w), 220);
    let mut x = start_x;
    let mut kept = Vec::with_capacity(tab_rects.len());
    for &(tab_id, orig) in tab_rects.iter() {
        if x.saturating_add(pill_w) > max_x {
            break;
        }
        kept.push((
            tab_id,
            PixelRect {
                x,
                y: orig.y,
                width: pill_w,
                height: orig.height,
            },
        ));
        x = x.saturating_add(pill_w).saturating_add(TOP_TAB_GAP_PX);
    }
    *tab_rects = kept;
}

/// Compute shared logical-CSS Command Palette geometry used by hit-testing and painting.
#[must_use]
pub fn command_palette_rects(content: PixelRect, total_entries: usize) -> CommandPaletteRects {
    let visible_count = total_entries.min(COMMAND_PALETTE_MAX_ROWS);
    let (header_h, row_h, footer_h) = (44u32, 37u32, 36u32);
    let visible_u32 = u32::try_from(visible_count).unwrap_or(COMMAND_PALETTE_MAX_ROWS as u32);
    let desired_h = 16 + header_h + visible_u32 * row_h + footer_h;
    let pct_w = (content.width.saturating_mul(76) / 100).max(1);
    let w = 680u32
        .min(pct_w)
        .min(content.width.saturating_sub(16).max(1));
    let h = desired_h.min(content.height.saturating_sub(16).max(1));
    let card = PixelRect {
        x: content
            .x
            .saturating_add((content.width.saturating_sub(w)) / 2),
        y: content
            .y
            .saturating_add(12.min(content.height.saturating_sub(h))),
        width: w,
        height: h,
    };
    let search = PixelRect {
        x: card.x.saturating_add(8),
        y: card.y.saturating_add(8),
        width: card.width.saturating_sub(16),
        height: header_h.min(card.height.saturating_sub(16)),
    };
    let divider_y = search.y.saturating_add(search.height);
    let bottom_limit = card.y.saturating_add(card.height).saturating_sub(footer_h);
    let mut rows = Vec::with_capacity(visible_count);
    for idx in 0..visible_u32 {
        let ry = divider_y.saturating_add(4).saturating_add(idx * row_h);
        if ry.saturating_add(row_h) > bottom_limit {
            break;
        }
        rows.push(PixelRect {
            x: card.x.saturating_add(8),
            y: ry,
            width: card.width.saturating_sub(16),
            height: row_h.saturating_sub(2),
        });
    }
    CommandPaletteRects {
        card,
        search,
        divider_y,
        row_h,
        footer_h,
        bottom_limit,
        rows,
    }
}

/// Compute hit rectangles for DevTools header action buttons.
#[must_use]
pub fn devtools_header_rects(dock: PixelRect) -> DevToolsHeaderRects {
    if dock.width < 120 || dock.height == 0 {
        return DevToolsHeaderRects::default();
    }
    let header_h = 34u32.min(dock.height);
    let btn_size = 24u32.min(header_h);
    let btn_y = dock
        .y
        .saturating_add((header_h.saturating_sub(btn_size)) / 2);
    let (element_picker, device_emulation) = if dock.width >= 160 {
        (
            PixelRect {
                x: dock.x.saturating_add(18).saturating_sub(btn_size / 2),
                y: btn_y,
                width: btn_size,
                height: btn_size,
            },
            PixelRect {
                x: dock.x.saturating_add(44).saturating_sub(btn_size / 2),
                y: btn_y,
                width: btn_size,
                height: btn_size,
            },
        )
    } else {
        (PixelRect::ZERO, PixelRect::ZERO)
    };
    let right = dock.x.saturating_add(dock.width);
    let close = PixelRect {
        x: right.saturating_sub(20 + btn_size / 2),
        y: btn_y,
        width: btn_size,
        height: btn_size,
    };
    let (dock_toggle, settings) = if dock.width >= 300 {
        (
            PixelRect {
                x: right.saturating_sub(76 + btn_size / 2),
                y: btn_y,
                width: btn_size,
                height: btn_size,
            },
            PixelRect {
                x: right.saturating_sub(48 + btn_size / 2),
                y: btn_y,
                width: btn_size,
                height: btn_size,
            },
        )
    } else {
        (
            PixelRect {
                x: right.saturating_sub(44 + btn_size / 2),
                y: btn_y,
                width: btn_size,
                height: btn_size,
            },
            PixelRect::ZERO,
        )
    };
    DevToolsHeaderRects {
        element_picker,
        device_emulation,
        dock_toggle,
        settings,
        close,
    }
}

/// Compute canonical DevTools tab header rectangles inside `dock`.
#[must_use]
pub fn devtools_tabs_for_dock(dock: PixelRect) -> Vec<(DevToolsTab, PixelRect)> {
    let left_pad = 72u32;
    let right_pad = 96u32;
    let usable = dock
        .width
        .saturating_sub(left_pad.saturating_add(right_pad));
    let tab_count = u32::try_from(DevToolsTab::ALL.len()).unwrap_or(8);
    let slot_w = (usable / tab_count).clamp(44, 92);
    let mut tx = dock.x.saturating_add(left_pad);
    let mut out = Vec::with_capacity(DevToolsTab::ALL.len());
    for tab in DevToolsTab::ALL {
        out.push((
            tab,
            PixelRect {
                x: tx,
                y: dock.y,
                width: slot_w,
                height: 34.min(dock.height),
            },
        ));
        tx = tx.saturating_add(slot_w);
    }
    out
}

/// Compute `(devtools_dock, devtools_tab_rects, pane_content)` for the active [`DevToolsDock`].
#[must_use]
pub fn layout_devtools_dock_for_mode(
    open: bool,
    dock_mode: DevToolsDock,
    active_tab: DevToolsTab,
    content: PixelRect,
) -> (Option<PixelRect>, Vec<(DevToolsTab, PixelRect)>, PixelRect) {
    if !open || !content.is_non_empty() {
        return (None, Vec::new(), content);
    }
    let dock_rect = match dock_mode {
        DevToolsDock::Right => {
            let dock_w = ((content.width.saturating_mul(48)) / 100)
                .clamp(380, 620)
                .min(content.width.saturating_sub(240));
            PixelRect {
                x: content
                    .x
                    .saturating_add(content.width.saturating_sub(dock_w)),
                y: content.y,
                width: dock_w,
                height: content.height,
            }
        }
        DevToolsDock::Bottom => {
            let h = if active_tab != DevToolsTab::Dom && content.height >= 640 {
                ((content.height.saturating_mul(46)) / 100)
                    .clamp(320, 440)
                    .min(content.height.saturating_sub(180))
            } else {
                204u32.min(content.height / 2).max(28.min(content.height))
            };
            PixelRect {
                x: content.x,
                y: content.y.saturating_add(content.height).saturating_sub(h),
                width: content.width,
                height: h,
            }
        }
        DevToolsDock::Detached => {
            let pad = 28u32;
            PixelRect {
                x: content.x.saturating_add(pad),
                y: content.y.saturating_add(pad),
                width: content.width.saturating_sub(pad.saturating_mul(2)),
                height: content.height.saturating_sub(pad.saturating_mul(2)),
            }
        }
    };
    let pane_content = match dock_mode {
        DevToolsDock::Right => PixelRect {
            x: content.x,
            y: content.y,
            width: content.width.saturating_sub(dock_rect.width),
            height: content.height,
        },
        DevToolsDock::Bottom => PixelRect {
            x: content.x,
            y: content.y,
            width: content.width,
            height: content.height.saturating_sub(dock_rect.height),
        },
        DevToolsDock::Detached => content,
    };
    let tabs = devtools_tabs_for_dock(dock_rect);
    (Some(dock_rect), tabs, pane_content)
}
