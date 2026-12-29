//! Painting of the scroll bars of elements and of whole pages.

use std::collections::HashMap;

use vello_cpu::RenderContext;
use vello_cpu::kurbo::{Rect as KRect, RoundedRect, Shape};

use crate::css::{Color, ScrollBarStyle, ScrollBarStyles, StyleMap};
use crate::dom::SlabDom;
use crate::layout::{LayoutTree, Rect, ScrollBar, Scrolled, Viewport};

use super::backend::color_with_opacity;

/// Thumb that is visible on light and on dark content.
const THUMB: Color = Color {
    r: 0x80,
    g: 0x80,
    b: 0x80,
    a: 0xB0,
};

/// Opacity of a thumb under the pointer.
const ACTIVE_ALPHA: u8 = 0xF0;

/// Scroll bars that a picture for the user shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShownScrollBars {
    /// Bar under the pointer: the element, or `None` for the page, and whether it is vertical.
    pub active: Option<(Option<u32>, bool)>,
}

/// Bar of an element with its colors.
#[derive(Debug, Clone, Copy)]
pub(super) struct PaintedBar {
    bar: ScrollBar,
    clip: Option<Rect>,
    thumb: Color,
    track: Option<Color>,
}

/// Bars by the index of the box after them in paint order.
pub(super) type BarsByBox = HashMap<usize, Vec<PaintedBar>>;

fn painted(
    bar: ScrollBar,
    clip: Option<Rect>,
    look: ScrollBarStyle,
    is_active: bool,
) -> PaintedBar {
    let mut thumb = look.thumb.unwrap_or(THUMB);
    if is_active && look.thumb.is_none() {
        thumb.a = ACTIVE_ALPHA;
    }
    PaintedBar {
        bar,
        clip,
        thumb,
        track: look.track,
    }
}

/// Return the bars of the elements in `layout`. They lie over all that their element holds.
pub(super) fn element_bars(
    dom: &SlabDom,
    layout: &LayoutTree,
    styles: &StyleMap,
    shown: ShownScrollBars,
) -> BarsByBox {
    let mut wanted: HashMap<u32, Vec<ScrollBar>> = HashMap::new();
    for (slot, area) in layout.scroll_areas() {
        let Some(bounds) = layout.get(slot).filter(|b| b.visible).map(|b| b.bounds) else {
            continue;
        };
        let bars = ScrollBar::of(area.scrolled_at((bounds.x, bounds.y)), area.user, false);
        if !bars.is_empty() {
            wanted.insert(slot, bars);
        }
    }
    let mut found = BarsByBox::new();
    if wanted.is_empty() {
        return found;
    }
    let viewport = layout.viewport();
    let looks = ScrollBarStyles::new(dom, styles, (viewport.width, viewport.height));
    for (index, b) in layout.boxes().iter().enumerate().rev() {
        if wanted.is_empty() {
            break;
        }
        for (slot, area) in layout.scroll_areas_around(b.slot_index) {
            let (Some(bars), Some(look)) = (wanted.remove(&slot), looks.of(slot)) else {
                continue;
            };
            let Some(outer) = layout.get(slot) else {
                continue;
            };
            let bars = if look.is_thin {
                let at = (outer.bounds.x, outer.bounds.y);
                ScrollBar::of(area.scrolled_at(at), area.user, true)
            } else {
                bars
            };
            let bars = bars.into_iter().map(|bar| {
                let is_active = shown.active == Some((Some(slot), bar.is_vertical));
                painted(bar, outer.clip_rect, look, is_active)
            });
            // An outer area comes after the areas inside it.
            found.entry(index + 1).or_default().extend(bars);
        }
    }
    found
}

/// Paint the bars that come before the box at `index`.
pub(super) fn paint_element_bars(
    ctx: &mut RenderContext,
    bars: &BarsByBox,
    index: usize,
    viewport: Viewport,
    (sx, sy): (f32, f32),
) {
    let to_picture = |r: Rect| {
        KRect::new(
            f64::from((r.x - viewport.scroll_x) * sx),
            f64::from((r.y - viewport.scroll_y) * sy),
            f64::from((r.x + r.width - viewport.scroll_x) * sx),
            f64::from((r.y + r.height - viewport.scroll_y) * sy),
        )
    };
    for painted in bars.get(&index).into_iter().flatten() {
        if let Some(clip) = painted.clip {
            ctx.push_clip_rect(&to_picture(clip));
        }
        if let Some(paint) = painted
            .track
            .and_then(|color| color_with_opacity(color, 1.0))
        {
            ctx.set_paint(paint);
            ctx.fill_rect(&to_picture(painted.bar.strip));
        }
        if let Some(paint) = color_with_opacity(painted.thumb, 1.0) {
            let thumb = to_picture(painted.bar.thumb);
            let radius = 0.5 * thumb.width().min(thumb.height());
            ctx.set_paint(paint);
            ctx.fill_path(&RoundedRect::from_rect(thumb, radius).to_path(0.1));
        }
        if painted.clip.is_some() {
            ctx.pop_clip();
        }
    }
}

/// Return the bars of the page itself, in its viewport.
fn page_bars(layout: &LayoutTree, limit: (f32, f32), is_thin: bool) -> Vec<ScrollBar> {
    let view = layout.viewport();
    let area = Scrolled {
        port: Rect {
            x: 0.0,
            y: 0.0,
            width: view.width,
            height: view.height,
        },
        offset: (view.scroll_x, view.scroll_y),
        min: (0.0, 0.0),
        max: limit,
    };
    ScrollBar::of(area, (true, true), is_thin)
}

/// Paint the bars of the page over the finished picture `rgba`. The user scrolls it by `limit`.
pub(crate) fn paint_page_bars(
    rgba: &mut [u8],
    (width, height): (u32, u32),
    dom: &SlabDom,
    layout: &LayoutTree,
    styles: &StyleMap,
    limit: (f32, f32),
    shown: ShownScrollBars,
) {
    if page_bars(layout, limit, false).is_empty() {
        return;
    }
    let view = layout.viewport();
    let Some(look) = ScrollBarStyles::new(dom, styles, (view.width, view.height)).of_page() else {
        return;
    };
    let scale = (
        width as f32 / view.width.max(1.0),
        height as f32 / view.height.max(1.0),
    );
    let mut picture = Picture {
        rgba,
        width,
        height,
    };
    for bar in page_bars(layout, limit, look.is_thin) {
        let is_active = shown.active == Some((None, bar.is_vertical));
        let bar = painted(bar, None, look, is_active);
        if let Some(track) = bar.track {
            picture.blend(scaled(bar.bar.strip, scale), 0.0, track);
        }
        let thumb = scaled(bar.bar.thumb, scale);
        picture.blend(thumb, 0.5 * thumb.width.min(thumb.height), bar.thumb);
    }
}

fn scaled(r: Rect, (sx, sy): (f32, f32)) -> Rect {
    Rect {
        x: r.x * sx,
        y: r.y * sy,
        width: r.width * sx,
        height: r.height * sy,
    }
}

struct Picture<'a> {
    rgba: &'a mut [u8],
    width: u32,
    height: u32,
}

impl Picture<'_> {
    /// Blend `color` over the part `r` with round corners.
    fn blend(&mut self, r: Rect, radius: f32, color: Color) {
        let last = |end: f32, size: u32| (end.ceil().max(0.0) as u32).min(size);
        let (cx, cy) = (r.x + r.width * 0.5, r.y + r.height * 0.5);
        let (inner_x, inner_y) = (r.width * 0.5 - radius, r.height * 0.5 - radius);
        for y in r.y.floor().max(0.0) as u32..last(r.y + r.height, self.height) {
            for x in r.x.floor().max(0.0) as u32..last(r.x + r.width, self.width) {
                // Distance of the middle of the pixel to the edge.
                let dx = ((x as f32 + 0.5 - cx).abs() - inner_x).max(0.0);
                let dy = ((y as f32 + 0.5 - cy).abs() - inner_y).max(0.0);
                let covered = (radius + 0.5 - dx.hypot(dy)).clamp(0.0, 1.0);
                let alpha = covered * f32::from(color.a) / 255.0;
                let at = (y as usize * self.width as usize + x as usize) * 4;
                let Some(&mut [ref mut rgb @ .., ref mut old_alpha]) =
                    self.rgba.get_mut(at..at + 4)
                else {
                    return;
                };
                let behind = f32::from(*old_alpha) / 255.0 * (1.0 - alpha);
                let together = alpha + behind;
                if together <= 0.0 {
                    continue;
                }
                for (channel, new) in rgb.iter_mut().zip([color.r, color.g, color.b]) {
                    let sum = f32::from(new) * alpha + f32::from(*channel) * behind;
                    *channel = (sum / together).round() as u8;
                }
                *old_alpha = (together * 255.0).round() as u8;
            }
        }
    }
}
