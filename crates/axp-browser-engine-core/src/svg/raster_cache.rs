//! Bounded LRU cache for CPU-rasterized SVG display lists.

use std::collections::{HashMap, VecDeque};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::{LazyLock, Mutex};

use axp_browser_proto::{
    SvgClipRect, SvgDisplayList, SvgDrawCmd, SvgFillRule, SvgLineCap, SvgLineJoin, SvgPaint,
    SvgPathSegment, SvgStyle, SvgTransform,
};

use crate::opentype_font_meta::FxHasher;

const MAX_CACHE_ENTRIES: usize = 128;
const MAX_CACHE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct SvgRasterCacheKey {
    display_list_hash: u64,
    target_w: u32,
    target_h: u32,
}

impl SvgRasterCacheKey {
    pub(super) fn from_display_list(list: &SvgDisplayList, target_w: u32, target_h: u32) -> Self {
        let mut h = FxHasher::default();
        hash_f32(&mut h, list.width);
        hash_f32(&mut h, list.height);
        if let Some(vb) = list.view_box {
            h.write_u8(1);
            hash_f32(&mut h, vb.min_x);
            hash_f32(&mut h, vb.min_y);
            hash_f32(&mut h, vb.width);
            hash_f32(&mut h, vb.height);
        } else {
            h.write_u8(0);
        }
        hash_transform(&mut h, &list.root_transform);
        h.write_usize(list.commands.len());
        for cmd in &list.commands {
            hash_cmd(&mut h, cmd);
        }
        Self {
            display_list_hash: h.finish(),
            target_w,
            target_h,
        }
    }
}

struct SvgRasterCache {
    map: HashMap<SvgRasterCacheKey, Vec<u8>, BuildHasherDefault<FxHasher>>,
    order: VecDeque<SvgRasterCacheKey>,
    total_bytes: usize,
}

impl SvgRasterCache {
    fn new() -> Self {
        Self {
            map: HashMap::default(),
            order: VecDeque::new(),
            total_bytes: 0,
        }
    }

    fn get(&mut self, key: &SvgRasterCacheKey) -> Option<Vec<u8>> {
        let buf = self.map.get(key)?.clone();
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
            self.order.push_back(*key);
        }
        Some(buf)
    }

    fn insert(&mut self, key: SvgRasterCacheKey, buf: Vec<u8>) {
        let len = buf.len();
        if len == 0 || len > MAX_CACHE_BYTES {
            return;
        }
        if let Some(prev) = self.map.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.len());
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
        }
        while self.order.len() >= MAX_CACHE_ENTRIES
            || self.total_bytes.saturating_add(len) > MAX_CACHE_BYTES
        {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(evicted) = self.map.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.len());
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(len);
        self.order.push_back(key);
        self.map.insert(key, buf);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.map.len()
    }

    #[cfg(test)]
    fn total_bytes(&self) -> usize {
        self.total_bytes
    }
}

static SVG_RASTER_CACHE: LazyLock<Mutex<SvgRasterCache>> =
    LazyLock::new(|| Mutex::new(SvgRasterCache::new()));

pub(super) fn get_cached(key: &SvgRasterCacheKey) -> Option<Vec<u8>> {
    SVG_RASTER_CACHE.lock().ok()?.get(key)
}

pub(super) fn insert_cached(key: SvgRasterCacheKey, buf: Vec<u8>) {
    if let Ok(mut guard) = SVG_RASTER_CACHE.lock() {
        guard.insert(key, buf);
    }
}

#[cfg(test)]
pub(super) fn cache_stats() -> (usize, usize) {
    SVG_RASTER_CACHE
        .lock()
        .map_or((0, 0), |g| (g.len(), g.total_bytes()))
}

#[inline]
fn hash_f32(h: &mut FxHasher, v: f32) {
    let norm = if v == 0.0 { 0.0f32 } else { v };
    h.write_u32(norm.to_bits());
}

fn hash_transform(h: &mut FxHasher, t: &SvgTransform) {
    for v in t.matrix {
        hash_f32(h, v);
    }
}

fn hash_clip(h: &mut FxHasher, c: Option<SvgClipRect>) {
    if let Some(clip) = c {
        h.write_u8(1);
        hash_f32(h, clip.x);
        hash_f32(h, clip.y);
        hash_f32(h, clip.width);
        hash_f32(h, clip.height);
    } else {
        h.write_u8(0);
    }
}

fn hash_paint(h: &mut FxHasher, paint: &SvgPaint) {
    match paint {
        SvgPaint::None => h.write_u8(0),
        SvgPaint::Solid(c) => {
            h.write_u8(1);
            h.write(c);
        }
        SvgPaint::LinearGradient(g) => {
            h.write_u8(2);
            hash_f32(h, g.x1);
            hash_f32(h, g.y1);
            hash_f32(h, g.x2);
            hash_f32(h, g.y2);
            hash_transform(h, &g.transform);
            h.write_usize(g.stops.len());
            for stop in &g.stops {
                hash_f32(h, stop.offset);
                h.write(&stop.color);
            }
        }
        SvgPaint::RadialGradient(g) => {
            h.write_u8(3);
            hash_f32(h, g.cx);
            hash_f32(h, g.cy);
            hash_f32(h, g.r);
            hash_f32(h, g.fx);
            hash_f32(h, g.fy);
            hash_transform(h, &g.transform);
            h.write_usize(g.stops.len());
            for stop in &g.stops {
                hash_f32(h, stop.offset);
                h.write(&stop.color);
            }
        }
    }
}

fn hash_style(h: &mut FxHasher, s: &SvgStyle) {
    hash_paint(h, &s.fill);
    hash_paint(h, &s.stroke);
    hash_f32(h, s.stroke_width);
    h.write_u8(match s.fill_rule {
        SvgFillRule::NonZero => 0,
        SvgFillRule::EvenOdd => 1,
    });
    h.write_u8(match s.line_cap {
        SvgLineCap::Butt => 0,
        SvgLineCap::Round => 1,
        SvgLineCap::Square => 2,
    });
    h.write_u8(match s.line_join {
        SvgLineJoin::Miter => 0,
        SvgLineJoin::Round => 1,
        SvgLineJoin::Bevel => 2,
    });
    hash_f32(h, s.opacity);
}

fn hash_path_segments(h: &mut FxHasher, segments: &[SvgPathSegment]) {
    h.write_usize(segments.len());
    for seg in segments {
        match *seg {
            SvgPathSegment::MoveTo { x, y } => {
                h.write_u8(0);
                hash_f32(h, x);
                hash_f32(h, y);
            }
            SvgPathSegment::LineTo { x, y } => {
                h.write_u8(1);
                hash_f32(h, x);
                hash_f32(h, y);
            }
            SvgPathSegment::QuadTo { x1, y1, x, y } => {
                h.write_u8(2);
                hash_f32(h, x1);
                hash_f32(h, y1);
                hash_f32(h, x);
                hash_f32(h, y);
            }
            SvgPathSegment::CubicTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => {
                h.write_u8(3);
                hash_f32(h, x1);
                hash_f32(h, y1);
                hash_f32(h, x2);
                hash_f32(h, y2);
                hash_f32(h, x);
                hash_f32(h, y);
            }
            SvgPathSegment::Close => h.write_u8(4),
        }
    }
}

fn hash_cmd(h: &mut FxHasher, cmd: &SvgDrawCmd) {
    match cmd {
        SvgDrawCmd::Path { segments, style } => {
            h.write_u8(0);
            hash_path_segments(h, segments);
            hash_style(h, style);
        }
        SvgDrawCmd::Rect {
            x,
            y,
            width,
            height,
            rx,
            ry,
            style,
        } => {
            h.write_u8(1);
            hash_f32(h, *x);
            hash_f32(h, *y);
            hash_f32(h, *width);
            hash_f32(h, *height);
            hash_f32(h, *rx);
            hash_f32(h, *ry);
            hash_style(h, style);
        }
        SvgDrawCmd::Circle { cx, cy, r, style } => {
            h.write_u8(2);
            hash_f32(h, *cx);
            hash_f32(h, *cy);
            hash_f32(h, *r);
            hash_style(h, style);
        }
        SvgDrawCmd::Ellipse {
            cx,
            cy,
            rx,
            ry,
            style,
        } => {
            h.write_u8(3);
            hash_f32(h, *cx);
            hash_f32(h, *cy);
            hash_f32(h, *rx);
            hash_f32(h, *ry);
            hash_style(h, style);
        }
        SvgDrawCmd::Line {
            x1,
            y1,
            x2,
            y2,
            style,
        } => {
            h.write_u8(4);
            hash_f32(h, *x1);
            hash_f32(h, *y1);
            hash_f32(h, *x2);
            hash_f32(h, *y2);
            hash_style(h, style);
        }
        SvgDrawCmd::Polyline { points, style } => {
            h.write_u8(5);
            hash_points(h, points);
            hash_style(h, style);
        }
        SvgDrawCmd::Polygon { points, style } => {
            h.write_u8(6);
            hash_points(h, points);
            hash_style(h, style);
        }
        SvgDrawCmd::Text {
            x,
            y,
            text,
            font_size,
            style,
        } => {
            h.write_u8(7);
            hash_f32(h, *x);
            hash_f32(h, *y);
            h.write_usize(text.len());
            h.write(text.as_bytes());
            hash_f32(h, *font_size);
            hash_style(h, style);
        }
        SvgDrawCmd::PushGroup {
            opacity,
            transform,
            clip,
        } => {
            h.write_u8(8);
            hash_f32(h, *opacity);
            hash_transform(h, transform);
            hash_clip(h, *clip);
        }
        SvgDrawCmd::PopGroup => h.write_u8(9),
    }
}

fn hash_points(h: &mut FxHasher, points: &[[f32; 2]]) {
    h.write_usize(points.len());
    for p in points {
        hash_f32(h, p[0]);
        hash_f32(h, p[1]);
    }
}
