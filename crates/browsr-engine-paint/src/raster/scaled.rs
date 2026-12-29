//! DPR-scaled software paint entry point over the `vello_cpu` raster backend.

use std::cell::RefCell;
use std::collections::HashMap;

use skrifa::FontRef;

use crate::css::StyleMap;
use crate::dom::SlabDom;
use crate::error::PaintError;
use crate::images::DecodedImageCache;
use crate::layout::LayoutTree;
use crate::selection::{Caret, SelectedText};

use super::backend::{
    MAX_CAPTURE_BYTES, MAX_CAPTURE_DIM, PaintContext, RasterFrame, VideoFrameMap, render_scene,
};

use super::embedded_frame::EmbeddedFrames;
use super::scroll_bar_paint::{BarsByBox, element_bars};

pub(super) type FontResolver<'a, 'f> =
    &'a dyn Fn(Option<&str>, u16, bool, Option<&str>) -> Option<&'f [u8]>;

#[derive(Default)]
pub(super) struct SceneResources<'a, 'b, 'f> {
    /// Scroll bars of the elements.
    pub(super) bars: BarsByBox,
    pub(super) embedded: Option<&'a EmbeddedFrames>,
    pub(super) is_transparent: bool,
    pub(super) dom: Option<&'a SlabDom>,
    pub(super) styles: Option<&'a StyleMap>,
    pub(super) font: Option<&'a FontRef<'b>>,
    pub(super) resolve_font: Option<FontResolver<'a, 'f>>,
    pub(super) font_cache: RefCell<Vec<(usize, usize, Option<FontRef<'f>>)>>,
    pub(super) images: Option<&'a DecodedImageCache>,
    pub(super) base_url: Option<&'a str>,
    pub(super) video_frames: Option<&'a VideoFrameMap>,
    pub(super) canvas_frames: Option<&'a VideoFrameMap>,
    pub(super) focused_slot: Option<u32>,
    pub(super) hides_caret: bool,
    pub(super) selection_bg: Option<crate::css::Color>,
    /// Selected text of the document.
    pub(super) selected: Option<SelectedText>,
    /// Caret of the rich text editor with the focus.
    pub(super) caret: Option<Caret>,
    /// Place in each text node after the last painted run.
    pub(super) text_cursors: RefCell<HashMap<u32, usize>>,
}

impl<'f> SceneResources<'_, '_, 'f> {
    pub(super) fn resolve_element_font(
        &self,
        slot_index: u32,
        text: Option<&str>,
    ) -> Option<FontRef<'f>> {
        let resolver = self.resolve_font?;
        let style = self.styles?.get(&slot_index)?;
        let bytes = resolver(
            style.font_family.as_deref(),
            style.font_weight,
            style.font_italic,
            text,
        )?;
        let key = (bytes.as_ptr() as usize, bytes.len());
        let mut cache = self.font_cache.borrow_mut();
        if let Some((_, _, cached)) = cache
            .iter()
            .find(|(ptr, len, _)| *ptr == key.0 && *len == key.1)
        {
            return cached.clone();
        }
        let parsed = FontRef::new(bytes).ok();
        cache.push((key.0, key.1, parsed.clone()));
        parsed
    }
}

pub(super) fn checked_target_dims(
    max_width: u32,
    max_height: u32,
) -> Result<(u32, u32), PaintError> {
    let width = max_width.min(MAX_CAPTURE_DIM);
    let height = max_height.min(MAX_CAPTURE_DIM);
    checked_byte_len(width, height)?;
    Ok((width, height))
}

pub(super) fn checked_byte_len(width: u32, height: u32) -> Result<usize, PaintError> {
    if width == 0 || height == 0 {
        return Err(PaintError::Paint(format!(
            "raster dimension is zero ({width}x{height})"
        )));
    }
    let byte_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| PaintError::Paint("raster buffer byte size overflow".to_owned()))?;
    if byte_len > MAX_CAPTURE_BYTES {
        return Err(PaintError::Paint(format!(
            "raster buffer ({byte_len} bytes) exceeds MAX_CAPTURE_BYTES ({MAX_CAPTURE_BYTES})"
        )));
    }
    Ok(byte_len)
}

/// Render `layout` (computed in logical CSS pixels) over `dom` into a `(phys_w, phys_h)` RGBA8
/// buffer scaled by `dpr`.
///
/// Enforces [`super::MAX_CAPTURE_DIM`] and [`super::MAX_CAPTURE_BYTES`] before allocating any
/// render buffer. Non-finite or non-positive `dpr` values fall back to `1.0`.
/// Sensitive controls (`type="password"`, `autocomplete="cc-*"`, `[data-axp-sensitive]`,
/// `-webkit-text-security`) are always overpainted with opaque `[0x18, 0x18, 0x18, 0xFF]`.
pub fn render_rgba_with_resources_scaled(
    dom: &SlabDom,
    layout: &LayoutTree,
    styles: &StyleMap,
    paint_ctx: &PaintContext<'_>,
    phys_w: u32,
    phys_h: u32,
    dpr: f32,
) -> Result<RasterFrame, PaintError> {
    let (width, height) = checked_target_dims(phys_w, phys_h)?;
    let font = match paint_ctx.font_bytes {
        Some(bytes) => FontRef::new(bytes).ok(),
        None => None,
    };
    let resolve_font = |_: Option<&str>, _: u16, _: bool, _: Option<&str>| paint_ctx.font_bytes;
    let shown = paint_ctx.scroll_bars;
    let mut resources = SceneResources {
        bars: shown.map_or_else(BarsByBox::new, |shown| {
            element_bars(dom, layout, styles, shown)
        }),
        embedded: paint_ctx.embedded,
        is_transparent: paint_ctx.is_transparent,
        dom: Some(dom),
        styles: Some(styles),
        font: font.as_ref(),
        resolve_font: Some(&resolve_font),
        font_cache: RefCell::new(Vec::new()),
        images: paint_ctx.images,
        base_url: paint_ctx.base_url,
        video_frames: paint_ctx.video_frames,
        canvas_frames: paint_ctx.canvas_frames,
        focused_slot: paint_ctx.focused_slot,
        hides_caret: paint_ctx.hides_caret,
        selection_bg: paint_ctx.selection_bg,
        selected: SelectedText::of(dom, Some(styles)),
        caret: None,
        text_cursors: RefCell::default(),
    };
    resources.caret = super::selection_paint::editor_caret(layout.boxes(), &resources);
    let safe_dpr = if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    };
    let rgba = render_scene(
        layout.boxes(),
        layout.viewport(),
        &resources,
        width,
        height,
        Some(safe_dpr),
        true,
    )?;
    Ok(RasterFrame {
        width,
        height,
        rgba,
    })
}

/// Render `layout` over `dom` using `vello_cpu`.
///
/// With `redact_sensitive`, sensitive boxes are covered and their content is never painted. Images
/// for agents need it. Without it, password fields still never paint their value.
#[allow(clippy::too_many_arguments)]
pub fn render_rgba_with_text_font_resolver_inner<'f, F>(
    dom: &SlabDom,
    layout: &LayoutTree,
    styles: &StyleMap,
    paint_ctx: &PaintContext<'_>,
    resolve_font: F,
    max_width: u32,
    max_height: u32,
    redact_sensitive: bool,
) -> Result<RasterFrame, PaintError>
where
    F: Fn(Option<&str>, u16, bool, Option<&str>) -> Option<&'f [u8]>,
{
    let (width, height) = checked_target_dims(max_width, max_height)?;
    let font = match paint_ctx.font_bytes {
        Some(bytes) => FontRef::new(bytes).ok(),
        None => None,
    };
    let shown = paint_ctx.scroll_bars;
    let mut resources = SceneResources {
        bars: shown.map_or_else(BarsByBox::new, |shown| {
            element_bars(dom, layout, styles, shown)
        }),
        embedded: paint_ctx.embedded,
        is_transparent: paint_ctx.is_transparent,
        dom: Some(dom),
        styles: Some(styles),
        font: font.as_ref(),
        resolve_font: Some(&resolve_font),
        font_cache: RefCell::new(Vec::new()),
        images: paint_ctx.images,
        base_url: paint_ctx.base_url,
        video_frames: paint_ctx.video_frames,
        canvas_frames: paint_ctx.canvas_frames,
        focused_slot: paint_ctx.focused_slot,
        hides_caret: paint_ctx.hides_caret,
        selection_bg: paint_ctx.selection_bg,
        selected: SelectedText::of(dom, Some(styles)),
        caret: None,
        text_cursors: RefCell::default(),
    };
    resources.caret = super::selection_paint::editor_caret(layout.boxes(), &resources);
    let rgba = render_scene(
        layout.boxes(),
        layout.viewport(),
        &resources,
        width,
        height,
        None,
        redact_sensitive,
    )?;
    Ok(RasterFrame {
        width,
        height,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::{Viewport, compute_layout};

    use super::*;

    #[test]
    fn render_rgba_with_resources_scaled_fills_full_2x_buffer() {
        let html = r#"<!doctype html><html><body style="margin:0;padding:0;">
            <div style="position:absolute;left:0;top:0;width:100px;height:60px;background-color:#2266cc;"></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 100.0,
            height: 60.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);
        let ctx = PaintContext::default();
        let frame = render_rgba_with_resources_scaled(&dom, &layout, &styles, &ctx, 200, 120, 2.0)
            .expect("2x scaled render");
        assert_eq!(frame.width, 200);
        assert_eq!(frame.height, 120);

        let pixel = |x: u32, y: u32| -> [u8; 4] {
            let idx = ((y * frame.width + x) * 4) as usize;
            [
                frame.rgba[idx],
                frame.rgba[idx + 1],
                frame.rgba[idx + 2],
                frame.rgba[idx + 3],
            ]
        };
        let expected = [0x22, 0x66, 0xCC, 0xFF];
        assert_eq!(pixel(10, 10), expected, "top-left quadrant");
        assert_eq!(pixel(190, 10), expected, "top-right quadrant");
        assert_eq!(pixel(10, 110), expected, "bottom-left quadrant");
        assert_eq!(pixel(190, 110), expected, "bottom-right quadrant");
    }
}
