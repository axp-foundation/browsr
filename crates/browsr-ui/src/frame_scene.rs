//! Single-pipeline [`FrameScene`] combining display commands, hit-test tree,
//! AXP control registry, AccessKit tree, and HiDPI outward-rounded sensitive masks.

use accesskit::TreeUpdate;
use serde::{Deserialize, Serialize};

use crate::accessibility::build_accesskit_tree;
use crate::controls::{ControlRegistry, UiSensitiveReason, build_chrome_control_tree};
use crate::layout::compute_chrome_layout;
use crate::layout_chrome_ext::command_palette_rects;
use crate::layout_types::{ChromeLayout, LayoutInput, PixelRect};

/// Semantic color tokens for chrome display-list emission (no hardcoded placeholder boxes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChromeTokens {
    /// Outer window shell background.
    pub shell_bg: [u8; 4],
    /// Vertical sidebar or top tab strip surface.
    pub sidebar_bg: [u8; 4],
    /// Top toolbar / omnibox band surface.
    pub toolbar_bg: [u8; 4],
    /// Active tab pill surface.
    pub tab_active_bg: [u8; 4],
    /// Inactive tab pill surface.
    pub tab_inactive_bg: [u8; 4],
    /// Interactive button fill.
    pub button_bg: [u8; 4],
    /// Primary foreground text and icon color.
    pub text_primary: [u8; 4],
    /// Secondary muted text and icon color.
    pub text_muted: [u8; 4],
    /// Hairline border stroke color.
    pub border: [u8; 4],
    /// DevTools dock background.
    pub devtools_bg: [u8; 4],
    /// DevTools tab slot fill.
    pub devtools_tab_bg: [u8; 4],
    /// Popover and Command Palette surface.
    pub popover_bg: [u8; 4],
    /// Agent takeover banner fill.
    pub takeover_banner_bg: [u8; 4],
    /// Fallback background behind unfilled web-pane slots.
    pub content_bg: [u8; 4],
}

impl ChromeTokens {
    /// Light theme chrome tokens aligned with `browsr-shell`.
    #[must_use]
    pub const fn light() -> Self {
        Self {
            shell_bg: [0xF3, 0xF4, 0xF6, 0xFF],
            sidebar_bg: [0xEA, 0xED, 0xF2, 0xFF],
            toolbar_bg: [0xFF, 0xFF, 0xFF, 0xFF],
            tab_active_bg: [0xFF, 0xFF, 0xFF, 0xFF],
            tab_inactive_bg: [0xDC, 0xE2, 0xEC, 0xFF],
            button_bg: [0xE2, 0xE8, 0xF0, 0xFF],
            text_primary: [0x11, 0x18, 0x27, 0xFF],
            text_muted: [0x4B, 0x55, 0x63, 0xFF],
            border: [0xCB, 0xD5, 0xE1, 0xFF],
            devtools_bg: [0xF8, 0xFA, 0xFC, 0xFF],
            devtools_tab_bg: [0xE2, 0xE8, 0xF0, 0xFF],
            popover_bg: [0xFF, 0xFF, 0xFF, 0xFF],
            takeover_banner_bg: [0xF5, 0x9E, 0x0B, 0xFF],
            content_bg: [0xFF, 0xFF, 0xFF, 0xFF],
        }
    }

    /// Dark theme chrome tokens aligned with `browsr-shell`.
    #[must_use]
    pub const fn dark() -> Self {
        Self {
            shell_bg: [0x11, 0x13, 0x18, 0xFF],
            sidebar_bg: [0x18, 0x1B, 0x22, 0xFF],
            toolbar_bg: [0x1F, 0x23, 0x2C, 0xFF],
            tab_active_bg: [0x2B, 0x31, 0x3E, 0xFF],
            tab_inactive_bg: [0x20, 0x24, 0x2D, 0xFF],
            button_bg: [0x2F, 0x35, 0x42, 0xFF],
            text_primary: [0xF3, 0xF4, 0xF6, 0xFF],
            text_muted: [0x9C, 0xA3, 0xAF, 0xFF],
            border: [0x37, 0x41, 0x51, 0xFF],
            devtools_bg: [0x1A, 0x1D, 0x24, 0xFF],
            devtools_tab_bg: [0x2A, 0x2F, 0x3A, 0xFF],
            popover_bg: [0x1F, 0x23, 0x2C, 0xFF],
            takeover_banner_bg: [0xD9, 0x77, 0x06, 0xFF],
            content_bg: [0x0F, 0x11, 0x15, 0xFF],
        }
    }

    /// Select tokens matching `theme_dark`.
    #[must_use]
    pub const fn for_theme(theme_dark: bool) -> Self {
        if theme_dark {
            Self::dark()
        } else {
            Self::light()
        }
    }
}

/// Typed display-list draw command emitted by [`compute_frame_scene`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DisplayCommand {
    /// Solid filled rectangle with optional corner radius in logical CSS pixels.
    FillRect {
        /// Target rectangle in logical window coordinates.
        rect: PixelRect,
        /// RGBA8 fill color.
        color: [u8; 4],
        /// Corner radius in logical pixels.
        radius: u16,
    },
    /// Stroked border rectangle.
    BorderRect {
        /// Target rectangle in logical window coordinates.
        rect: PixelRect,
        /// RGBA8 stroke color.
        color: [u8; 4],
        /// Stroke width in logical pixels.
        width: u16,
        /// Corner radius in logical pixels.
        radius: u16,
    },
    /// Text run anchored inside chrome.
    TextRun {
        /// Left coordinate in logical pixels.
        x: u32,
        /// Top coordinate in logical pixels.
        y: u32,
        /// Maximum clipping width in logical pixels.
        max_width: u32,
        /// UTF-8 text content.
        text: String,
        /// RGBA8 foreground color.
        color: [u8; 4],
        /// Font size in logical pixels.
        size_px: u16,
        /// Bold weight flag.
        bold: bool,
    },
    /// Vector icon glyph slot.
    IconGlyph {
        /// Icon bounding box in logical pixels.
        rect: PixelRect,
        /// Canonical icon identifier string.
        name: String,
        /// RGBA8 icon tint color.
        color: [u8; 4],
    },
    /// Web pane surface blit slot.
    WebPaneSlot {
        /// Tab identifier whose pixel surface fills `rect`.
        tab_id: u64,
        /// Pane destination rectangle in logical pixels.
        rect: PixelRect,
    },
    /// Elevated overlay surface (popover, command palette, modal, context menu).
    OverlaySurface {
        /// Overlay category label.
        kind: String,
        /// Overlay bounds in logical pixels.
        rect: PixelRect,
        /// RGBA8 fill color.
        fill: [u8; 4],
        /// RGBA8 border color.
        border: [u8; 4],
    },
}

/// Ordered chrome display list consumed by desktop, headless, and remote compositors.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChromeDisplayList {
    /// Logical window width in CSS pixels.
    pub width: u32,
    /// Logical window height in CSS pixels.
    pub height: u32,
    /// HiDPI scale factor associated with this frame.
    pub scale: f32,
    /// Back-to-front draw commands.
    pub commands: Vec<DisplayCommand>,
}

/// Single interactive entry inside [`HitTestTree`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HitTestEntry {
    /// View-epoch-bound handle (`v{epoch}:{raw_id}`).
    pub handle: String,
    /// Raw opaque control identifier from [`ControlRegistry`].
    pub raw_id: String,
    /// Canonical command name dispatched when activated.
    pub command: Option<String>,
    /// Interactive bounding box in logical window coordinates.
    pub bounds: PixelRect,
    /// Stacking order (higher values win overlapping hit-tests).
    pub z_order: u32,
}

/// Z-ordered hit-test tree sharing exact `PixelRect` bounds with [`ControlRegistry`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HitTestTree {
    /// Entries stored in back-to-front order.
    pub entries: Vec<HitTestEntry>,
}

impl HitTestTree {
    /// Resolve the topmost interactive entry containing logical coordinate `(x, y)`.
    #[must_use]
    pub fn hit_test(&self, x: f32, y: f32) -> Option<&HitTestEntry> {
        self.entries
            .iter()
            .rev()
            .find(|entry| entry.bounds.contains(x, y))
    }

    /// Resolve a hit-test entry by its raw control identifier.
    #[must_use]
    pub fn find_by_raw_id(&self, raw_id: &str) -> Option<&HitTestEntry> {
        self.entries.iter().find(|entry| entry.raw_id == raw_id)
    }
}

/// Physical-pixel sensitive mask rectangle rounded outward at `scale`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScaledMaskRect {
    /// Left physical pixel coordinate (`floor(x * scale)`).
    pub x: u32,
    /// Top physical pixel coordinate (`floor(y * scale)`).
    pub y: u32,
    /// Physical pixel width (`ceil((x + width) * scale) - x`).
    pub width: u32,
    /// Physical pixel height (`ceil((y + height) * scale) - y`).
    pub height: u32,
    /// Redaction reason recorded for audit logs.
    pub reason: UiSensitiveReason,
}

/// Complete HiDPI sensitive-region mask set applied before any crop or encode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SensitiveRegionMasks {
    /// HiDPI scale factor used for outward rounding.
    pub scale: f32,
    /// Outward-rounded physical pixel rectangles.
    pub rects: Vec<ScaledMaskRect>,
}

/// Unified single-pipeline output consumed by desktop window, headless capture, and remote stream.
pub struct FrameScene {
    /// Canonical computed chrome layout geometry.
    pub layout: ChromeLayout,
    /// Typed display list derived directly from `layout` and `tokens`.
    pub display_list: ChromeDisplayList,
    /// Z-ordered hit-test tree sharing exact bounds with `controls`.
    pub hit_test_tree: HitTestTree,
    /// Unified AXP control registry.
    pub controls: ControlRegistry,
    /// View-epoch-bound handles (`v{epoch}:{raw_id}`) aligned 1:1 with `controls.nodes()`.
    pub handles: Vec<String>,
    /// 1:1 AccessKit tree projected directly from `controls`.
    pub a11y_tree: TreeUpdate,
    /// Outward-rounded HiDPI sensitive-region masks.
    pub sensitive_masks: SensitiveRegionMasks,
    /// Monotonic view epoch bound into `handles`.
    pub view_epoch: u64,
    /// HiDPI scale factor used to compute `sensitive_masks` and `display_list`.
    pub scale: f32,
}

/// Compute the complete canonical [`FrameScene`] for `input` at `(width, height, scale)`.
#[must_use]
pub fn compute_frame_scene(
    input: &LayoutInput,
    width: u32,
    height: u32,
    scale: f32,
    view_epoch: u64,
) -> FrameScene {
    let eff_scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let layout = compute_chrome_layout(input, width, height);
    let controls = build_chrome_control_tree(&layout, input);
    let tokens = ChromeTokens::for_theme(input.theme_dark);
    let display_list = build_display_list(&layout, input, &tokens, eff_scale);
    let handles: Vec<String> = controls
        .nodes()
        .iter()
        .map(|node| format!("v{view_epoch}:{}", node.id))
        .collect();
    let hit_test_tree = build_hit_test_tree(&controls, view_epoch);
    let a11y_tree = build_accesskit_tree(&controls, "browsr");
    let sensitive_masks = build_sensitive_masks(&controls, eff_scale);

    FrameScene {
        layout,
        display_list,
        hit_test_tree,
        controls,
        handles,
        a11y_tree,
        sensitive_masks,
        view_epoch,
        scale: eff_scale,
    }
}

fn build_hit_test_tree(controls: &ControlRegistry, view_epoch: u64) -> HitTestTree {
    let mut nodes: Vec<(usize, &crate::controls::ControlNode)> =
        controls.nodes().iter().enumerate().collect();
    nodes.sort_by_key(|(idx, node)| (node.layer as u32, *idx));
    let entries = nodes
        .into_iter()
        .filter(|(_, node)| node.visible && node.bounds.is_non_empty())
        .map(|(idx, node)| HitTestEntry {
            handle: format!("v{view_epoch}:{}", node.id),
            raw_id: node.id.clone(),
            command: node.command.clone(),
            bounds: node.bounds,
            z_order: (node.layer as u32)
                .saturating_mul(10_000)
                .saturating_add(u32::try_from(idx).unwrap_or(u32::MAX)),
        })
        .collect();
    HitTestTree { entries }
}

fn build_sensitive_masks(controls: &ControlRegistry, scale: f32) -> SensitiveRegionMasks {
    let rects = controls
        .sensitive_rects()
        .into_iter()
        .map(|entry| {
            let x0 = (entry.rect.x as f32 * scale).floor().max(0.0) as u32;
            let y0 = (entry.rect.y as f32 * scale).floor().max(0.0) as u32;
            let x1 = (entry.rect.x.saturating_add(entry.rect.width) as f32 * scale)
                .ceil()
                .max(x0 as f32) as u32;
            let y1 = (entry.rect.y.saturating_add(entry.rect.height) as f32 * scale)
                .ceil()
                .max(y0 as f32) as u32;
            ScaledMaskRect {
                x: x0,
                y: y0,
                width: x1.saturating_sub(x0),
                height: y1.saturating_sub(y0),
                reason: entry.reason,
            }
        })
        .collect();
    SensitiveRegionMasks { scale, rects }
}

fn build_display_list(
    layout: &ChromeLayout,
    input: &LayoutInput,
    tokens: &ChromeTokens,
    scale: f32,
) -> ChromeDisplayList {
    let mut commands = Vec::with_capacity(64);
    commands.push(DisplayCommand::FillRect {
        rect: PixelRect {
            x: 0,
            y: 0,
            width: layout.window_w,
            height: layout.window_h,
        },
        color: tokens.shell_bg,
        radius: 0,
    });
    push_chrome_bars(&mut commands, layout, input, tokens);
    commands.push(DisplayCommand::FillRect {
        rect: layout.content,
        color: tokens.content_bg,
        radius: 8,
    });
    for &(tab_id, rect) in &layout.panes {
        commands.push(DisplayCommand::WebPaneSlot { tab_id, rect });
        if layout.panes.len() > 1 {
            commands.push(DisplayCommand::BorderRect {
                rect,
                color: tokens.border,
                width: 1,
                radius: 0,
            });
        }
    }
    if let Some(divider) = crate::layout::split_handle_rect(&layout.panes) {
        commands.push(DisplayCommand::FillRect {
            rect: divider,
            color: tokens.border,
            radius: 0,
        });
    }
    push_devtools_and_overlays(&mut commands, layout, input, tokens);
    ChromeDisplayList {
        width: layout.window_w,
        height: layout.window_h,
        scale,
        commands,
    }
}

fn push_chrome_bars(
    commands: &mut Vec<DisplayCommand>,
    layout: &ChromeLayout,
    input: &LayoutInput,
    tokens: &ChromeTokens,
) {
    if let Some(sidebar) = layout.sidebar {
        commands.push(DisplayCommand::FillRect {
            rect: sidebar,
            color: tokens.sidebar_bg,
            radius: 0,
        });
    }
    if let Some(strip) = layout.top_tab_strip {
        commands.push(DisplayCommand::FillRect {
            rect: strip,
            color: tokens.sidebar_bg,
            radius: 0,
        });
    }
    for &(tab_id, rect) in &layout.tab_rects {
        let tab = input.tabs.iter().find(|t| t.tab_id == tab_id);
        let active = tab.is_some_and(|t| t.active);
        commands.push(DisplayCommand::FillRect {
            rect,
            color: if active {
                tokens.tab_active_bg
            } else {
                tokens.tab_inactive_bg
            },
            radius: 8,
        });
        if let Some(tab) = tab {
            commands.push(DisplayCommand::TextRun {
                x: rect.x.saturating_add(10),
                y: rect.y.saturating_add(8),
                max_width: rect.width.saturating_sub(28),
                text: tab.title.clone(),
                color: if active {
                    tokens.text_primary
                } else {
                    tokens.text_muted
                },
                size_px: 13,
                bold: active,
            });
        }
    }
    commands.push(DisplayCommand::FillRect {
        rect: layout.omnibox,
        color: tokens.toolbar_bg,
        radius: 0,
    });
    commands.push(DisplayCommand::BorderRect {
        rect: layout.omnibox,
        color: tokens.border,
        width: 1,
        radius: 0,
    });
    if !input.omnibox_text.is_empty() {
        commands.push(DisplayCommand::TextRun {
            x: layout.omnibox.x.saturating_add(120),
            y: layout.omnibox.y.saturating_add(18),
            max_width: layout.omnibox.width.saturating_sub(240),
            text: input.omnibox_text.clone(),
            color: tokens.text_primary,
            size_px: 14,
            bold: false,
        });
    }
    for (name, rect) in [
        ("plus", layout.new_tab_button),
        ("sidebar", layout.layout_toggle_button),
        ("settings", layout.settings_button),
        ("profile", layout.profile_button),
    ] {
        if rect.is_non_empty() {
            commands.push(DisplayCommand::IconGlyph {
                rect,
                name: name.to_owned(),
                color: tokens.text_primary,
            });
        }
    }
    if let Some(home) = layout.home_button {
        commands.push(DisplayCommand::IconGlyph {
            rect: home,
            name: "home".to_owned(),
            color: tokens.text_primary,
        });
    }
    if let Some(banner) = layout.takeover_banner {
        commands.push(DisplayCommand::FillRect {
            rect: banner,
            color: tokens.takeover_banner_bg,
            radius: 0,
        });
    }
}

fn push_devtools_and_overlays(
    commands: &mut Vec<DisplayCommand>,
    layout: &ChromeLayout,
    input: &LayoutInput,
    tokens: &ChromeTokens,
) {
    if let Some(dock) = layout.devtools_dock {
        commands.push(DisplayCommand::FillRect {
            rect: dock,
            color: tokens.devtools_bg,
            radius: 0,
        });
        commands.push(DisplayCommand::BorderRect {
            rect: dock,
            color: tokens.border,
            width: 1,
            radius: 0,
        });
        for &(tab, rect) in &layout.devtools_tab_rects {
            commands.push(DisplayCommand::FillRect {
                rect,
                color: tokens.devtools_tab_bg,
                radius: 4,
            });
            commands.push(DisplayCommand::TextRun {
                x: rect.x.saturating_add(6),
                y: rect.y.saturating_add(10),
                max_width: rect.width.saturating_sub(10),
                text: tab.label().to_owned(),
                color: tokens.text_primary,
                size_px: 12,
                bold: tab == input.devtools_active_tab,
            });
        }
    }
    if let Some(popover) = layout.profile_switcher_popover {
        commands.push(DisplayCommand::OverlaySurface {
            kind: "profile_switcher".to_owned(),
            rect: popover,
            fill: tokens.popover_bg,
            border: tokens.border,
        });
    }
    if input.command_palette_open {
        let palette = command_palette_rects(layout.content, input.command_palette_entries);
        commands.push(DisplayCommand::OverlaySurface {
            kind: "command_palette".to_owned(),
            rect: palette.card,
            fill: tokens.popover_bg,
            border: tokens.border,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout_chrome_ext::DevToolsDock;
    use crate::layout_types::{DevToolsTab, ProfileRowInput, SidebarMode, TabLayoutItem};
    use crate::split_layout::{SplitAxis, SplitNode};

    #[test]
    fn frame_scene_matrix_is_deterministic_and_masks_scale_outward() {
        let modes = [
            SidebarMode::VerticalExpanded,
            SidebarMode::VerticalCompact,
            SidebarMode::TopTabStrip,
            SidebarMode::AutoHide,
        ];
        let docks = [
            DevToolsDock::Bottom,
            DevToolsDock::Right,
            DevToolsDock::Detached,
        ];
        for (idx, mode) in modes.iter().enumerate() {
            for dock in docks {
                for scale in [1.0_f32, 1.5_f32, 2.0_f32] {
                    let input = LayoutInput {
                        window_id: 10 + u64::try_from(idx).unwrap_or(0),
                        sidebar_mode: *mode,
                        tabs: (1..=6)
                            .map(|id| TabLayoutItem {
                                tab_id: id,
                                title: format!("Tab {id}"),
                                url: format!("https://example.test/{id}"),
                                active: id == 1,
                                agent_active: id == 1,
                            })
                            .collect(),
                        split_tree: Some(SplitNode::Split {
                            axis: SplitAxis::Horizontal,
                            ratio_milli: 500,
                            first: Box::new(SplitNode::Leaf { tab_id: 1 }),
                            second: Box::new(SplitNode::Leaf { tab_id: 2 }),
                        }),
                        show_home_button: true,
                        omnibox_text: "https://example.test/1?token=secret".to_owned(),
                        profile_switcher_open: false,
                        profile_rows: vec![
                            ProfileRowInput {
                                id: "default".to_owned(),
                                name: "Default".to_owned(),
                            },
                            ProfileRowInput {
                                id: "work".to_owned(),
                                name: "Work".to_owned(),
                            },
                        ],
                        devtools_open: true,
                        devtools_dock: dock,
                        devtools_active_tab: DevToolsTab::Network,
                        command_palette_open: true,
                        command_palette_entries: 4,
                        ..LayoutInput::default()
                    };
                    let a = compute_frame_scene(&input, 1280, 800, scale, 7);
                    let b = compute_frame_scene(&input, 1280, 800, scale, 7);
                    assert_eq!(a.layout, b.layout);
                    assert_eq!(a.controls, b.controls);
                    assert_eq!(a.hit_test_tree, b.hit_test_tree);
                    assert_eq!(a.handles, b.handles);
                    assert_eq!(a.a11y_tree.nodes.len(), a.controls.len() + 1);
                    assert_eq!(a.sensitive_masks.scale, scale);

                    // Verify outward rounding covers floor(min * scale)..ceil(max * scale).
                    for (raw, scaled) in a
                        .controls
                        .sensitive_rects()
                        .iter()
                        .zip(a.sensitive_masks.rects.iter())
                    {
                        let exp_x0 = (raw.rect.x as f32 * scale).floor().max(0.0) as u32;
                        let exp_y0 = (raw.rect.y as f32 * scale).floor().max(0.0) as u32;
                        let exp_x1 = (raw.rect.x.saturating_add(raw.rect.width) as f32 * scale)
                            .ceil() as u32;
                        let exp_y1 = (raw.rect.y.saturating_add(raw.rect.height) as f32 * scale)
                            .ceil() as u32;
                        assert!(scaled.x <= exp_x0);
                        assert!(scaled.y <= exp_y0);
                        assert!(scaled.x + scaled.width >= exp_x1);
                        assert!(scaled.y + scaled.height >= exp_y1);
                    }

                    // Every visible non-empty hit-test entry center hits a live entry.
                    for entry in &a.hit_test_tree.entries {
                        let (cx, cy) = entry.bounds.center();
                        assert!(
                            a.hit_test_tree.hit_test(cx, cy).is_some(),
                            "center hit missed for {}",
                            entry.raw_id
                        );
                    }
                }
            }
        }
    }
}
