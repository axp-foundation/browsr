//! Chrome and full-window surface capture helper for `browser.capture`.

use axp_core::Error as AxpError;
use browsr_compositor::{
    CompositorFrameInput, WebPaneSurface, composite_frame_scaled, sensitive_masks_to_present,
};
use browsr_present::{
    CaptureBarrier, DamageRect, MAX_CANVAS_DIM, mask_rgba_for_agent, validate_canvas_budget,
};
use browsr_ui::compute_frame_scene;

use crate::adapter::EngineAdapter;
use crate::server::options::ChromeFrameRenderRequest;
use crate::server::provider::capture::{CapturedSurface, capture_masked_tab_rgba};
use crate::server::provider::schemas::map_host_err;
use crate::server::state::{BrowserServerState, TabRecord};
use crate::server::ui_state::strip_url_credentials;

const LIGHT_CANVAS_BG: [u8; 4] = [0xFF, 0xFF, 0xFF, 0xFF];
const DARK_CANVAS_BG: [u8; 4] = [0x0F, 0x16, 0x1D, 0xFF];

fn exec_failed(err: impl std::fmt::Display) -> AxpError {
    AxpError::ExecutionFailed {
        reason: err.to_string(),
    }
}

fn enrich_layout_input_tabs<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    layout_input: &mut browsr_ui::LayoutInput,
) {
    for tab_item in &mut layout_input.tabs {
        if let Some((snap, _)) = state.get_devtools_snapshot(tab_item.tab_id) {
            let title = snap.title.trim();
            if !title.is_empty() {
                tab_item.title = strip_url_credentials(title);
            }
        }
        if !state.show_agent_takeover_banner() {
            tab_item.agent_active = false;
        }
    }
}

struct PaneCaptureGeom {
    chrome_scale: f32,
    win_w: u32,
    win_h: u32,
    content_rect: (u32, u32, u32, u32),
    page_size: (u32, u32),
    canvas_bg: [u8; 4],
    has_shell_renderer: bool,
}

async fn capture_scene_web_panes<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    fallback_tab: &TabRecord,
    panes: &[(u64, browsr_ui::PixelRect)],
    geom: &PaneCaptureGeom,
) -> Result<(Vec<WebPaneSurface>, usize, DamageRect), AxpError> {
    let mut surfaces = Vec::with_capacity(panes.len());
    let mut redacted = 0usize;
    let mut primary_rect = DamageRect {
        x: 0,
        y: 0,
        width: geom.win_w.max(1),
        height: geom.win_h.max(1),
    };
    for &(pane_tab_id, pane_rect) in panes {
        let (px, py, pw_target, ph_target) =
            scale_content_rect(pane_rect, geom.chrome_scale, geom.win_w, geom.win_h);
        let pane_tab = match state.get_tab(pane_tab_id).await {
            Ok(t) => t,
            Err(_) => continue,
        };
        if pane_tab.root_frame_id == 0
            || (geom.has_shell_renderer && is_internal_browsr_url(&pane_tab.url))
        {
            continue;
        }
        let (cap_w, cap_h) = fit_capture_dims_to_pane(pw_target, ph_target, geom.page_size);
        let (pw, ph, rgba, pane_redacted) =
            capture_masked_tab_rgba(state, &pane_tab, cap_w, cap_h).await?;
        let padded = pad_web_pane_to_rect(pw, ph, rgba, pw_target, ph_target, geom.canvas_bg);
        if pane_tab_id == fallback_tab.tab_id || surfaces.is_empty() {
            let x_off = pw_target.saturating_sub(pw) / 2;
            primary_rect = DamageRect {
                x: px.saturating_add(x_off),
                y: py,
                width: pw.min(pw_target),
                height: ph.min(ph_target),
            };
        }
        redacted += pane_redacted;
        surfaces.push(WebPaneSurface {
            tab_id: pane_tab_id,
            width: pw_target,
            height: ph_target,
            rgba: padded,
        });
    }
    Ok((surfaces, redacted, primary_rect))
}

async fn capture_panes_for_scene<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    panes: &[(u64, browsr_ui::PixelRect)],
    geom: &PaneCaptureGeom,
    enabled: bool,
) -> Result<(Vec<WebPaneSurface>, usize, DamageRect), AxpError> {
    let (content_x, content_y, pane_w, pane_h) = geom.content_rect;
    if !enabled {
        return Ok((
            Vec::new(),
            0,
            DamageRect {
                x: content_x,
                y: content_y,
                width: pane_w,
                height: pane_h,
            },
        ));
    }
    if !panes.is_empty() {
        return capture_scene_web_panes(state, tab, panes, geom).await;
    }
    if geom.has_shell_renderer && is_internal_browsr_url(&tab.url) {
        return Ok((
            Vec::new(),
            0,
            DamageRect {
                x: content_x,
                y: content_y,
                width: pane_w,
                height: pane_h,
            },
        ));
    }
    let (cap_w, cap_h) = fit_capture_dims_to_pane(pane_w, pane_h, geom.page_size);
    let (pw, ph, rgba, pane_redacted) = capture_masked_tab_rgba(state, tab, cap_w, cap_h).await?;
    let x_off = pane_w.saturating_sub(pw) / 2;
    let padded = pad_web_pane_to_rect(pw, ph, rgba, pane_w, pane_h, geom.canvas_bg);
    Ok((
        vec![WebPaneSurface {
            tab_id: tab.tab_id,
            width: pane_w,
            height: pane_h,
            rgba: padded,
        }],
        pane_redacted,
        DamageRect {
            x: content_x.saturating_add(x_off),
            y: content_y,
            width: pw.min(pane_w),
            height: ph.min(pane_h),
        },
    ))
}

/// Capture either the chrome-only surface (`include_web_pane = false`) or the full
/// composited browser window (`include_web_pane = true`).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn capture_chrome_or_window_surface<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    include_web_pane: bool,
    scale: f32,
    max_width: u32,
    max_height: u32,
    explicit_size: Option<(u32, u32)>,
    barrier: &mut CaptureBarrier,
) -> Result<CapturedSurface, AxpError> {
    let live_tabs = state.list_snapshots();
    let active_tab_id = state.active_tab_id(tab.window_id).or(Some(tab.tab_id));
    let active = state.active_tab_view(active_tab_id);
    let (mut layout_input, ui_viewport, page_size, view_epoch) = state
        .with_ui_state(|ui| {
            (
                ui.layout_input_with_tabs(&live_tabs, active),
                ui.viewport(),
                ui.page_size(),
                ui.view_epoch(),
            )
        })
        .map_err(map_host_err)?;

    enrich_layout_input_tabs(state, &mut layout_input);

    let has_shell_renderer = state.chrome_frame_renderer().is_some();
    let (win_w, win_h, logical_w, logical_h, chrome_scale) =
        resolve_capture_dimensions(ui_viewport, explicit_size, scale, has_shell_renderer);
    let expected_bytes = validate_canvas_budget(win_w, win_h).map_err(exec_failed)?;
    let scene = compute_frame_scene(
        &layout_input,
        logical_w,
        logical_h,
        chrome_scale,
        view_epoch,
    );
    let layout = &scene.layout;

    let (content_x, content_y, pane_w, pane_h) = if layout.content.is_non_empty() {
        scale_content_rect(layout.content, chrome_scale, win_w, win_h)
    } else {
        (
            0,
            0,
            max_width.min(win_w).max(1),
            max_height.min(win_h).max(1),
        )
    };

    let canvas_bg = if layout_input.theme_dark {
        DARK_CANVAS_BG
    } else {
        LIGHT_CANVAS_BG
    };

    let geom = PaneCaptureGeom {
        chrome_scale,
        win_w,
        win_h,
        content_rect: (content_x, content_y, pane_w, pane_h),
        page_size,
        canvas_bg,
        has_shell_renderer,
    };
    let (web_panes, mut redacted, web_pane_rect) =
        capture_panes_for_scene(state, tab, &layout.panes, &geom, include_web_pane).await?;
    barrier.frame_ready(tab.viewport_rev).map_err(exec_failed)?;

    let mut rgba = render_chrome_pixels(
        state,
        tab,
        win_w,
        win_h,
        chrome_scale,
        view_epoch,
        include_web_pane,
        expected_bytes,
        &layout_input,
        &web_panes,
    )?;

    // Security invariant: always pass the FULL composited frame through
    // mask_rgba_for_agent BEFORE any crop, downscale, digest, or PNG encode
    // whenever chrome sensitive-rect redaction is enabled (all agent sessions).
    if state.redact_chrome_sensitive_rects() {
        let chrome_sensitive_rects = sensitive_masks_to_present(&scene.sensitive_masks);
        redacted += mask_rgba_for_agent(win_w, win_h, &mut rgba, &chrome_sensitive_rects)
            .map_err(exec_failed)?;
    }
    Ok(CapturedSurface {
        width: win_w,
        height: win_h,
        rgba,
        redacted_regions: redacted,
        web_pane_rect,
    })
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn resolve_capture_dimensions(
    ui_viewport: (u32, u32),
    explicit_size: Option<(u32, u32)>,
    scale: f32,
    has_shell_renderer: bool,
) -> (u32, u32, u32, u32, f32) {
    let eff_scale = if scale.is_finite() && scale > 0.0 {
        scale.clamp(0.5, 4.0)
    } else {
        1.0
    };
    let (win_w, win_h, render_scale) = match explicit_size {
        Some((w, h)) => (w.max(1), h.max(1), eff_scale),
        None => {
            let raw_w = ui_viewport.0.max(1) as f32 * eff_scale;
            let raw_h = ui_viewport.1.max(1) as f32 * eff_scale;
            let max_dim = MAX_CANVAS_DIM as f32;
            let factor = (max_dim / raw_w).min(max_dim / raw_h).min(1.0);
            let s = (eff_scale * factor).clamp(0.5, 4.0);
            let pw = ((ui_viewport.0.max(1) as f32 * s).round() as u32).clamp(1, MAX_CANVAS_DIM);
            let ph = ((ui_viewport.1.max(1) as f32 * s).round() as u32).clamp(1, MAX_CANVAS_DIM);
            (pw, ph, s)
        }
    };
    let chrome_scale = if has_shell_renderer {
        render_scale
    } else {
        1.0
    };
    let logical_w = ((win_w as f32 / chrome_scale).round() as u32).max(1);
    let logical_h = ((win_h as f32 / chrome_scale).round() as u32).max(1);
    (win_w, win_h, logical_w, logical_h, chrome_scale)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn scale_content_rect(
    rect: browsr_ui::PixelRect,
    scale: f32,
    max_w: u32,
    max_h: u32,
) -> (u32, u32, u32, u32) {
    let x0 = ((rect.x as f32 * scale).round().max(0.0) as u32).min(max_w);
    let y0 = ((rect.y as f32 * scale).round().max(0.0) as u32).min(max_h);
    let x1 = ((rect.x.saturating_add(rect.width) as f32 * scale)
        .round()
        .max(0.0) as u32)
        .min(max_w);
    let y1 = ((rect.y.saturating_add(rect.height) as f32 * scale)
        .round()
        .max(0.0) as u32)
        .min(max_h);
    (
        x0,
        y0,
        x1.saturating_sub(x0).max(1),
        y1.saturating_sub(y0).max(1),
    )
}

fn is_internal_browsr_url(url: &str) -> bool {
    url.len() >= 9 && url[..9].eq_ignore_ascii_case("browsr://")
}

#[allow(clippy::too_many_arguments)]
fn render_chrome_pixels<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    win_w: u32,
    win_h: u32,
    scale: f32,
    view_epoch: u64,
    include_web_pane: bool,
    expected_bytes: u64,
    layout_input: &browsr_ui::LayoutInput,
    web_panes: &[WebPaneSurface],
) -> Result<Vec<u8>, AxpError> {
    if let Some(renderer) = state.chrome_frame_renderer() {
        let web_pane_ref = web_panes
            .iter()
            .find(|p| p.tab_id == tab.tab_id)
            .or_else(|| web_panes.first())
            .map(|p| (p.width, p.height, p.rgba.as_slice()));
        let rendered = renderer
            .render_chrome_frame(&ChromeFrameRenderRequest {
                width: win_w,
                height: win_h,
                scale,
                include_web_pane,
                layout_input,
                web_pane: web_pane_ref,
                web_panes,
            })
            .map_err(map_host_err)?;
        if rendered.len() as u64 != expected_bytes {
            return Err(AxpError::ExecutionFailed {
                reason: format!(
                    "chrome renderer buffer size mismatch: expected {expected_bytes} bytes, got {}",
                    rendered.len()
                ),
            });
        }
        return Ok(rendered);
    }

    Ok(composite_frame_scaled(
        &CompositorFrameInput {
            width: win_w,
            height: win_h,
            layout_input,
            web_panes,
            overlays: &[],
            frame_rev: tab.viewport_rev,
        },
        scale,
        view_epoch,
    )
    .map_err(exec_failed)?
    .rgba)
}

/// Compute capture dimensions preserving the aspect ratio of the page area
/// inside `(pane_w, pane_h)` and [`MAX_CANVAS_DIM`] so web content never stretches.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn fit_capture_dims_to_pane(pane_w: u32, pane_h: u32, page_size: (u32, u32)) -> (u32, u32) {
    let pw = pane_w.clamp(1, MAX_CANVAS_DIM);
    let ph = pane_h.clamp(1, MAX_CANVAS_DIM);
    let vw = f64::from(page_size.0);
    let vh = f64::from(page_size.1);
    let scale = (f64::from(pw) / vw).min(f64::from(ph) / vh);
    let cap_w = ((vw * scale).round() as u32).clamp(1, pw);
    let cap_h = ((vh * scale).round() as u32).clamp(1, ph);
    (cap_w, cap_h)
}

/// Pad a `(src_w, src_h)` captured web pane into `(dst_w, dst_h)` by extending the
/// page's bottom-edge canvas background color (top-aligned, horizontally centered).
///
/// Takes `src` by value so matching dimensions return zero-copy without cloning.
fn pad_web_pane_to_rect(
    src_w: u32,
    src_h: u32,
    src: Vec<u8>,
    dst_w: u32,
    dst_h: u32,
    canvas_bg: [u8; 4],
) -> Vec<u8> {
    let expected = (dst_w as usize)
        .saturating_mul(dst_h as usize)
        .saturating_mul(4);
    if src_w == dst_w && src_h == dst_h && src.len() == expected {
        return src;
    }
    let bg = sample_bottom_edge_bg(src_w, src_h, &src, canvas_bg);
    let dst_stride = (dst_w as usize).saturating_mul(4);
    let mut dst = vec![0u8; dst_stride.saturating_mul(dst_h as usize)];
    if dst_stride > 0 && dst_h > 0 {
        let mut bg_row = vec![0u8; dst_stride];
        for px in bg_row.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&bg);
        }
        for row in dst.chunks_exact_mut(dst_stride) {
            row.copy_from_slice(&bg_row);
        }
    }
    let copy_w = src_w.min(dst_w) as usize;
    let copy_h = src_h.min(dst_h) as usize;
    let x_off = ((dst_w.saturating_sub(src_w)) / 2) as usize;
    let src_stride = (src_w as usize).saturating_mul(4);
    let row_bytes = copy_w.saturating_mul(4);
    for row in 0..copy_h {
        let s0 = row.saturating_mul(src_stride);
        let d0 = row
            .saturating_mul(dst_stride)
            .saturating_add(x_off.saturating_mul(4));
        if let (Some(s_row), Some(d_row)) = (
            src.get(s0..s0.saturating_add(row_bytes)),
            dst.get_mut(d0..d0.saturating_add(row_bytes)),
        ) {
            d_row.copy_from_slice(s_row);
        }
    }
    dst
}

fn sample_bottom_edge_bg(src_w: u32, src_h: u32, src: &[u8], canvas_bg: [u8; 4]) -> [u8; 4] {
    if src_w == 0 || src_h == 0 {
        return canvas_bg;
    }
    let last_row = (src_h - 1) as usize;
    let stride = (src_w as usize).saturating_mul(4);
    let mut samples: [[u8; 4]; 5] = [canvas_bg; 5];
    let xs = [0, src_w / 4, src_w / 2, (src_w * 3) / 4, src_w - 1];
    for (slot, x) in samples.iter_mut().zip(xs) {
        let off = last_row
            .saturating_mul(stride)
            .saturating_add((x as usize).saturating_mul(4));
        if let Some(px) = src.get(off..off + 4) {
            *slot = if px[3] == 0 {
                canvas_bg
            } else {
                [px[0], px[1], px[2], px[3]]
            };
        }
    }
    samples
        .iter()
        .copied()
        .max_by_key(|cand| samples.iter().filter(|s| *s == cand).count())
        .unwrap_or(samples[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_bottom_edge_bg_preserves_alpha_and_falls_back_when_transparent() {
        let transparent = vec![0u8; 4 * 4 * 4];
        assert_eq!(
            sample_bottom_edge_bg(4, 4, &transparent, LIGHT_CANVAS_BG),
            LIGHT_CANVAS_BG
        );
        assert_eq!(
            sample_bottom_edge_bg(4, 4, &transparent, DARK_CANVAS_BG),
            DARK_CANVAS_BG
        );

        let semi_pixel = [0x20, 0x40, 0x60, 0x80];
        let mut semi = Vec::with_capacity(4 * 4 * 4);
        for _ in 0..16 {
            semi.extend_from_slice(&semi_pixel);
        }
        assert_eq!(
            sample_bottom_edge_bg(4, 4, &semi, LIGHT_CANVAS_BG),
            semi_pixel
        );
    }

    #[test]
    fn pad_web_pane_to_rect_is_zero_copy_for_matching_dims() {
        let src = vec![0x11, 0x22, 0x33, 0xFF, 0x44, 0x55, 0x66, 0xFF];
        let ptr = src.as_ptr();
        let out = pad_web_pane_to_rect(2, 1, src, 2, 1, LIGHT_CANVAS_BG);
        assert_eq!(out.as_ptr(), ptr);

        // Mismatched dimensions center horizontally and pad with bottom-edge color.
        let red = [0xAA, 0x00, 0x00, 0xFF];
        let small = red.repeat(2); // 2x1
        let padded = pad_web_pane_to_rect(2, 1, small, 4, 2, LIGHT_CANVAS_BG);
        assert_eq!(padded.len(), 4 * 2 * 4);
        // Top row centered at x=1..3, edges filled with sampled red.
        assert_eq!(&padded[0..4], &red);
        assert_eq!(&padded[4..8], &red);
        assert_eq!(&padded[8..12], &red);
        assert_eq!(&padded[12..16], &red);
        // Bottom row padded with sampled red.
        assert_eq!(&padded[16..20], &red);
    }

    #[test]
    fn fit_capture_dims_to_pane_preserves_viewport_aspect_ratio() {
        let page = (1280, 720);
        assert_eq!(fit_capture_dims_to_pane(600, 948, page), (600, 338));
        assert_eq!(fit_capture_dims_to_pane(1040, 748, page), (1040, 585));
        assert_eq!(fit_capture_dims_to_pane(2080, 1496, page), (2080, 1170));
        assert_eq!(
            fit_capture_dims_to_pane(1040, 748, (1040, 748)),
            (1040, 748)
        );
    }

    #[test]
    fn is_internal_browsr_url_matches_case_insensitively() {
        assert!(is_internal_browsr_url("browsr://home"));
        assert!(is_internal_browsr_url("BROWSR://settings"));
        assert!(!is_internal_browsr_url("https://example.test"));
    }
}
