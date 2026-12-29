//! Painting of the documents inside `<iframe>` elements at their place in the page.

use std::collections::HashMap;

use vello_cpu::RenderContext;
use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{Rect as KRect, Shape};
use vello_cpu::peniko::{BlendMode, Compose, Mix};

use crate::css::{Color, ObjectFit, ObjectPosition};
use crate::layout::LayoutBox;

use super::border_paint::{ScaledRadii, rounded_rect_path};
use super::image_paint::draw_raw_rgba_with_fit;

/// What an `<iframe>` shows.
#[derive(Debug, Clone)]
pub enum EmbeddedContent {
    /// RGBA8 picture of its document.
    Picture(Vec<u8>),
    /// A document of another process. The page keeps a transparent hole for it.
    OtherProcess,
}

/// Content of one `<iframe>` in device pixels.
#[derive(Debug, Clone)]
pub struct EmbeddedFrame {
    /// Distance of the content from the corner of the element.
    pub offset: (f64, f64),
    /// Width of the content.
    pub width: u32,
    /// Height of the content.
    pub height: u32,
    /// What it shows.
    pub content: EmbeddedContent,
}

/// Content of the iframes of a document by the slot of their element.
pub type EmbeddedFrames = HashMap<u32, EmbeddedFrame>;

/// Return `at` without the rounding error of the way through the layout.
fn snap(at: f64) -> f64 {
    let near = at.round();
    if (at - near).abs() < 0.01 { near } else { at }
}

/// Return the place of `frame`, and its corners inside those of the element.
fn place(frame: &EmbeddedFrame, origin: (f64, f64), outer: ScaledRadii) -> (KRect, ScaledRadii) {
    let (x, y) = (
        snap(origin.0 + frame.offset.0),
        snap(origin.1 + frame.offset.1),
    );
    let rect = KRect::new(
        x,
        y,
        x + f64::from(frame.width),
        y + f64::from(frame.height),
    );
    let inset = |(rx, ry): (f64, f64)| {
        (
            (rx - frame.offset.0).max(0.0),
            (ry - frame.offset.1).max(0.0),
        )
    };
    let radii = ScaledRadii {
        top_left: inset(outer.top_left),
        top_right: inset(outer.top_right),
        bottom_right: inset(outer.bottom_right),
        bottom_left: inset(outer.bottom_left),
    };
    (rect, radii)
}

/// Paint the document in `b`, whose corner is at `origin`.
pub(super) fn paint_embedded_picture(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    frames: Option<&EmbeddedFrames>,
    origin: (f64, f64),
    radii: ScaledRadii,
) {
    let Some(frame) = frames.and_then(|frames| frames.get(&b.slot_index)) else {
        return;
    };
    let EmbeddedContent::Picture(rgba) = &frame.content else {
        return;
    };
    if b.is_pseudo || b.is_text {
        return;
    }
    let (rect, radii) = place(frame, origin, radii);
    let is_round = !radii.is_zero();
    if is_round {
        ctx.push_clip_path(&rounded_rect_path(rect, radii));
    }
    let (fit, middle) = (ObjectFit::Fill, ObjectPosition::center());
    draw_raw_rgba_with_fit(
        ctx,
        frame.width,
        frame.height,
        rgba,
        rect,
        fit,
        middle,
        b.opacity,
    );
    if is_round {
        ctx.pop_clip();
    }
}

/// Remove what is painted where a document of another process belongs.
pub(super) fn cut_embedded_hole(
    ctx: &mut RenderContext,
    b: &LayoutBox,
    frames: Option<&EmbeddedFrames>,
    origin: (f64, f64),
    radii: ScaledRadii,
) {
    let Some(frame) = frames.and_then(|frames| frames.get(&b.slot_index)) else {
        return;
    };
    if b.is_pseudo || b.is_text || !matches!(frame.content, EmbeddedContent::OtherProcess) {
        return;
    }
    let (rect, radii) = place(frame, origin, radii);
    let alpha = b.opacity.clamp(0.0, 1.0);
    ctx.set_blend_mode(BlendMode::new(Mix::Normal, Compose::DestOut));
    ctx.set_paint(AlphaColor::<Srgb>::new([0.0, 0.0, 0.0, alpha]));
    if radii.is_zero() {
        ctx.fill_path(&rect.to_path(0.1));
    } else {
        ctx.fill_path(&rounded_rect_path(rect, radii));
    }
    ctx.set_blend_mode(BlendMode::default());
}

/// Return whether the page keeps a place for a document of another process.
pub(super) fn has_holes(frames: Option<&EmbeddedFrames>) -> bool {
    frames.is_some_and(|frames| {
        let is_hole =
            |frame: &EmbeddedFrame| matches!(frame.content, EmbeddedContent::OtherProcess);
        frames.values().any(is_hole)
    })
}

/// Paint `color` under all boxes. A hole goes through it, but not through a cleared picture.
pub(super) fn paint_base(ctx: &mut RenderContext, color: AlphaColor<Srgb>) {
    ctx.set_paint(color);
    ctx.fill_rect(&KRect::new(
        0.0,
        0.0,
        f64::from(ctx.width()),
        f64::from(ctx.height()),
    ));
}

/// Return the color under all boxes of a document with the canvas color `canvas`.
///
/// Only the document of an iframe can be transparent. A page stands on white.
pub(super) fn base_color(canvas: Option<Color>, is_transparent: bool) -> AlphaColor<Srgb> {
    let color = canvas.map_or(AlphaColor::TRANSPARENT, |c| {
        AlphaColor::from_rgba8(c.r, c.g, c.b, c.a)
    });
    if is_transparent {
        return color;
    }
    let [r, g, b, a] = color.components;
    let over_white = |channel: f32| channel * a + 1.0 - a;
    AlphaColor::new([over_white(r), over_white(g), over_white(b), 1.0])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::{Viewport, compute_layout};
    use crate::raster::{PaintContext, render_rgba_with_resources};

    /// Paint an iframe of 40 x 40 pixels at the corner of the page with a hole in it.
    fn alpha_of_hole(style: &str, over: &str) -> Vec<u8> {
        let dom = parse_html_chunked(&format!(
            "<body style='margin:0'><iframe style='display:block;border:0;width:40px;\
             height:40px;{style}'></iframe>{over}"
        ));
        let styles = compute_styles(&dom);
        let viewport = Viewport {
            width: 100.0,
            height: 100.0,
            ..Viewport::default()
        };
        let layout = compute_layout(&dom, &styles, viewport);
        let slot = dom
            .iter_slots()
            .find(|node| node.tag() == Some("iframe"))
            .map(|node| node.slot_index)
            .expect("iframe");
        let hole = EmbeddedFrame {
            offset: (0.0, 0.0),
            width: 40,
            height: 40,
            content: EmbeddedContent::OtherProcess,
        };
        let embedded = EmbeddedFrames::from([(slot, hole)]);
        let paint = PaintContext {
            embedded: Some(&embedded),
            ..PaintContext::default()
        };
        let frame = render_rgba_with_resources(&dom, &layout, &styles, &paint, 100, 100);
        let rgba = frame.expect("frame").rgba;
        [(20, 20), (1, 1), (60, 20)]
            .map(|(x, y)| rgba[(y * 100 + x) * 4 + 3])
            .to_vec()
    }

    #[test]
    fn a_document_of_another_process_gets_a_hole() {
        assert_eq!(alpha_of_hole("", ""), [0, 0, 255]);
        assert_eq!(alpha_of_hole("border-radius:20px", ""), [0, 255, 255]);
        assert_eq!(alpha_of_hole("isolation:isolate", ""), [0, 0, 255]);
        assert_eq!(alpha_of_hole("filter:blur(0px)", ""), [0, 0, 255]);
        let over = "<p style='position:absolute;left:10px;top:10px;margin:0;width:20px;\
                    height:20px;background:red'></p>";
        assert_eq!(alpha_of_hole("", over), [255, 0, 255]);
    }
}
