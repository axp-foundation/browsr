//! Pure deterministic CPU RGBA8 scene compositor rendering [`FrameScene`]
//! [`ChromeDisplayList`] commands, web pane surfaces, and active overlay layers.

use browsr_present::validate_canvas_budget;
use browsr_ui::{
    ChromeLayout, DisplayCommand, FrameScene, LayoutInput, PixelRect, compute_frame_scene,
};
use serde::{Deserialize, Serialize};

use crate::error::CompositorError;

const OVERLAY_MODAL_DEFAULT: [u8; 4] = [0xDC, 0x26, 0x26, 0xFF];
const OVERLAY_MENU_DEFAULT: [u8; 4] = [0x16, 0xA3, 0x4A, 0xFF];
const OVERLAY_BORDER_DEFAULT: [u8; 4] = [0x11, 0x13, 0x18, 0xFF];

/// Overlay surface category rendered above browser chrome and web panes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayKind {
    /// Blocking modal dialog overlay.
    Modal,
    /// Popup context menu overlay.
    ContextMenu,
}

/// Active overlay rectangle composited above chrome and web pane pixels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayLayer {
    /// Overlay category.
    pub kind: OverlayKind,
    /// Bounding rectangle in window coordinates.
    pub rect: PixelRect,
    /// Accessible title or label for the overlay.
    pub label: String,
    /// Optional explicit RGBA8 fill color override; defaults to a distinct per-kind color.
    pub fill_rgba: Option<[u8; 4]>,
}

/// Decoded RGBA8 surface backing a single web pane inside the compositor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebPaneSurface {
    /// Identifier of the tab owning this surface.
    pub tab_id: u64,
    /// Surface width in pixels.
    pub width: u32,
    /// Surface height in pixels.
    pub height: u32,
    /// Row-major RGBA8 pixel buffer of length `width * height * 4`.
    pub rgba: Vec<u8>,
}

/// Input scene snapshot consumed by [`composite_frame`].
#[derive(Debug, Clone)]
pub struct CompositorFrameInput<'a> {
    /// Target window width in pixels.
    pub width: u32,
    /// Target window height in pixels.
    pub height: u32,
    /// Window-independent chrome layout description.
    pub layout_input: &'a LayoutInput,
    /// Rendered web pane surfaces indexed by `tab_id`.
    pub web_panes: &'a [WebPaneSurface],
    /// Active modal and context-menu overlay layers in back-to-front order.
    pub overlays: &'a [OverlayLayer],
    /// Monotonic frame revision copied into the output frame.
    pub frame_rev: u64,
}

/// Fully composited RGBA8 window frame together with its resolved [`ChromeLayout`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompositedFrame {
    /// Output frame width in pixels.
    pub width: u32,
    /// Output frame height in pixels.
    pub height: u32,
    /// Row-major RGBA8 pixel buffer of length `width * height * 4`.
    pub rgba: Vec<u8>,
    /// Resolved chrome and pane layout geometry for this frame.
    pub layout: ChromeLayout,
    /// Monotonic frame revision copied from [`CompositorFrameInput::frame_rev`].
    pub frame_rev: u64,
}

/// Composite a [`CompositorFrameInput`] by computing its canonical [`FrameScene`] at `scale = 1.0`.
pub fn composite_frame(
    input: &CompositorFrameInput<'_>,
) -> Result<CompositedFrame, CompositorError> {
    let scene = compute_frame_scene(input.layout_input, input.width, input.height, 1.0, 1);
    composite_frame_scene(&scene, input.web_panes, input.overlays, input.frame_rev)
}

/// Composite a [`CompositorFrameInput`] at an explicit HiDPI `scale` and `view_epoch`.
pub fn composite_frame_scaled(
    input: &CompositorFrameInput<'_>,
    scale: f32,
    view_epoch: u64,
) -> Result<CompositedFrame, CompositorError> {
    let scene = compute_frame_scene(
        input.layout_input,
        input.width,
        input.height,
        scale,
        view_epoch,
    );
    composite_frame_scene(&scene, input.web_panes, input.overlays, input.frame_rev)
}

/// Render a canonical [`FrameScene`]'s [`browsr_ui::ChromeDisplayList`], web panes, and overlays.
pub fn composite_frame_scene(
    scene: &FrameScene,
    web_panes: &[WebPaneSurface],
    overlays: &[OverlayLayer],
    frame_rev: u64,
) -> Result<CompositedFrame, CompositorError> {
    let width = scene.display_list.width;
    let height = scene.display_list.height;
    let bytes =
        validate_canvas_budget(width, height).map_err(|err| CompositorError::BudgetExceeded {
            width,
            height,
            reason: err.to_string(),
        })?;
    let expected_len = usize::try_from(bytes).map_err(|_| CompositorError::BudgetExceeded {
        width,
        height,
        reason: "frame buffer size overflows usize".to_owned(),
    })?;
    let mut rgba = vec![0u8; expected_len];

    for cmd in &scene.display_list.commands {
        match cmd {
            DisplayCommand::FillRect { rect, color, .. } => {
                fill_rect(&mut rgba, width, height, *rect, *color);
            }
            DisplayCommand::BorderRect { rect, color, .. } => {
                stroke_rect(&mut rgba, width, height, *rect, *color);
            }
            DisplayCommand::WebPaneSlot { tab_id, rect } => {
                if let Some(surface) = web_panes.iter().find(|s| s.tab_id == *tab_id) {
                    blit_surface(&mut rgba, width, height, *rect, surface)?;
                }
            }
            DisplayCommand::OverlaySurface {
                rect, fill, border, ..
            } => {
                fill_rect(&mut rgba, width, height, *rect, *fill);
                stroke_rect(&mut rgba, width, height, *rect, *border);
            }
            DisplayCommand::IconGlyph { rect, color, .. } => {
                stroke_rect(&mut rgba, width, height, *rect, *color);
            }
            DisplayCommand::TextRun {
                x,
                y,
                max_width,
                size_px,
                color,
                text,
                ..
            } => {
                let text_w = u32::try_from(text.len())
                    .unwrap_or(u32::MAX)
                    .saturating_mul(u32::from(*size_px) / 2)
                    .min(*max_width);
                if text_w > 0 {
                    fill_rect(
                        &mut rgba,
                        width,
                        height,
                        PixelRect {
                            x: *x,
                            y: *y,
                            width: text_w,
                            height: u32::from(*size_px).max(1),
                        },
                        [color[0], color[1], color[2], color[3] / 4],
                    );
                }
            }
        }
    }

    paint_overlays(&mut rgba, width, height, overlays);

    Ok(CompositedFrame {
        width,
        height,
        rgba,
        layout: scene.layout.clone(),
        frame_rev,
    })
}

fn paint_overlays(buf: &mut [u8], frame_w: u32, frame_h: u32, overlays: &[OverlayLayer]) {
    for overlay in overlays {
        let color = overlay.fill_rgba.unwrap_or(match overlay.kind {
            OverlayKind::Modal => OVERLAY_MODAL_DEFAULT,
            OverlayKind::ContextMenu => OVERLAY_MENU_DEFAULT,
        });
        fill_rect(buf, frame_w, frame_h, overlay.rect, color);
        stroke_rect(buf, frame_w, frame_h, overlay.rect, OVERLAY_BORDER_DEFAULT);
    }
}

fn blit_surface(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    rect: PixelRect,
    surface: &WebPaneSurface,
) -> Result<(), CompositorError> {
    let expected = (surface.width as usize)
        .checked_mul(surface.height as usize)
        .and_then(|p| p.checked_mul(4))
        .ok_or_else(|| {
            CompositorError::InvalidTarget(format!(
                "tab {} surface dimensions overflow",
                surface.tab_id
            ))
        })?;
    if surface.rgba.len() != expected {
        return Err(CompositorError::InvalidTarget(format!(
            "tab {} surface buffer length mismatch: expected {expected}, got {}",
            surface.tab_id,
            surface.rgba.len()
        )));
    }
    let copy_w = rect
        .width
        .min(surface.width)
        .min(dst_w.saturating_sub(rect.x));
    let copy_h = rect
        .height
        .min(surface.height)
        .min(dst_h.saturating_sub(rect.y));
    let row_bytes = (copy_w as usize).saturating_mul(4);
    let src_stride = (surface.width as usize).saturating_mul(4);
    let dst_stride = (dst_w as usize).saturating_mul(4);
    let dst_x_off = (rect.x as usize).saturating_mul(4);

    for row in 0..copy_h as usize {
        let src_start = row * src_stride;
        let dst_start = (rect.y as usize + row) * dst_stride + dst_x_off;
        if let (Some(src_slice), Some(dst_slice)) = (
            surface.rgba.get(src_start..src_start + row_bytes),
            dst.get_mut(dst_start..dst_start + row_bytes),
        ) {
            dst_slice.copy_from_slice(src_slice);
        }
    }
    Ok(())
}

fn fill_rect(buf: &mut [u8], frame_w: u32, frame_h: u32, rect: PixelRect, color: [u8; 4]) {
    let x0 = rect.x.min(frame_w);
    let y0 = rect.y.min(frame_h);
    let x1 = rect.x.saturating_add(rect.width).min(frame_w);
    let y1 = rect.y.saturating_add(rect.height).min(frame_h);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let stride = (frame_w as usize).saturating_mul(4);
    for y in y0..y1 {
        let row_start = (y as usize) * stride;
        for x in x0..x1 {
            let off = row_start + (x as usize) * 4;
            if let Some(px) = buf.get_mut(off..off + 4) {
                px.copy_from_slice(&color);
            }
        }
    }
}

fn stroke_rect(buf: &mut [u8], frame_w: u32, frame_h: u32, rect: PixelRect, color: [u8; 4]) {
    if !rect.is_non_empty() {
        return;
    }
    fill_rect(
        buf,
        frame_w,
        frame_h,
        PixelRect {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: 1,
        },
        color,
    );
    fill_rect(
        buf,
        frame_w,
        frame_h,
        PixelRect {
            x: rect.x,
            y: rect.y.saturating_add(rect.height.saturating_sub(1)),
            width: rect.width,
            height: 1,
        },
        color,
    );
    fill_rect(
        buf,
        frame_w,
        frame_h,
        PixelRect {
            x: rect.x,
            y: rect.y,
            width: 1,
            height: rect.height,
        },
        color,
    );
    fill_rect(
        buf,
        frame_w,
        frame_h,
        PixelRect {
            x: rect.x.saturating_add(rect.width.saturating_sub(1)),
            y: rect.y,
            width: 1,
            height: rect.height,
        },
        color,
    );
}
