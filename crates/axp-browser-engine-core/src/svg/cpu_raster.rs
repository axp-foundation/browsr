//! Pure-Rust headless CPU fallback rasterizer for [`SvgDisplayList`].

use std::f32::consts::PI;

use axp_browser_proto::{
    SvgClipRect, SvgDisplayList, SvgDrawCmd, SvgFillRule, SvgPaint, SvgPathSegment, SvgStyle,
    SvgTransform, sample_gradient_stops,
};

use super::raster_cache::{self, SvgRasterCacheKey};

const MAX_RASTER_DIM: u32 = 4096;
const CURVE_STEPS: usize = 16;
const ARC_STEPS: usize = 32;
const SUB_SCANLINES: [f32; 4] = [0.125, 0.375, 0.625, 0.875];
const CAP_STEPS: usize = 4;

struct GroupState {
    ctm: SvgTransform,
    opacity: f32,
    clip: Option<SvgClipRect>,
}

/// Rasterize an [`SvgDisplayList`] into a `target_w * target_h * 4` unpremultiplied RGBA8 buffer.
#[must_use]
pub fn rasterize_svg_display_list_cpu(
    list: &SvgDisplayList,
    target_w: u32,
    target_h: u32,
) -> Vec<u8> {
    let w = target_w.min(MAX_RASTER_DIM);
    let h = target_h.min(MAX_RASTER_DIM);
    let Some(byte_len) = (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return Vec::new();
    };
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let cache_key = SvgRasterCacheKey::from_display_list(list, w, h);
    if let Some(cached) = raster_cache::get_cached(&cache_key) {
        return cached;
    }

    let mut buf = vec![0u8; byte_len];

    let sx = if list.width > 0.0 {
        (w as f32) / list.width
    } else {
        1.0
    };
    let sy = if list.height > 0.0 {
        (h as f32) / list.height
    } else {
        1.0
    };
    let base_ctm = SvgTransform::scale(sx, sy).multiply(&list.root_transform);
    let mut stack = vec![GroupState {
        ctm: base_ctm,
        opacity: 1.0,
        clip: None,
    }];

    let mut ctx = RasterTarget {
        buf: &mut buf,
        w,
        h,
    };

    for cmd in &list.commands {
        let Some(state) = stack.last() else {
            break;
        };
        match cmd {
            SvgDrawCmd::PushGroup {
                opacity,
                transform,
                clip,
            } => {
                let next_clip = match (
                    state.clip,
                    clip.and_then(|c| transform_clip_rect(c, &state.ctm)),
                ) {
                    (Some(parent), Some(child)) => Some(intersect_clip_rects(parent, child)),
                    (None, Some(child)) => Some(child),
                    (parent, None) => parent,
                };
                stack.push(GroupState {
                    ctm: state.ctm.multiply(transform),
                    opacity: (state.opacity * *opacity).clamp(0.0, 1.0),
                    clip: next_clip,
                });
            }
            SvgDrawCmd::PopGroup => {
                if stack.len() > 1 {
                    stack.pop();
                }
            }
            other => draw_cmd(&mut ctx, other, state),
        }
    }
    raster_cache::insert_cached(cache_key, buf.clone());
    buf
}

fn transform_clip_rect(clip: SvgClipRect, ctm: &SvgTransform) -> Option<SvgClipRect> {
    let corners = [
        ctm.apply_point(clip.x, clip.y),
        ctm.apply_point(clip.x + clip.width, clip.y),
        ctm.apply_point(clip.x + clip.width, clip.y + clip.height),
        ctm.apply_point(clip.x, clip.y + clip.height),
    ];
    let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
    let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for (x, y) in corners {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    Some(SvgClipRect {
        x: min_x,
        y: min_y,
        width: (max_x - min_x).max(0.0),
        height: (max_y - min_y).max(0.0),
    })
}

fn intersect_clip_rects(a: SvgClipRect, b: SvgClipRect) -> SvgClipRect {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.width).min(b.x + b.width);
    let y1 = (a.y + a.height).min(b.y + b.height);
    SvgClipRect {
        x: x0,
        y: y0,
        width: (x1 - x0).max(0.0),
        height: (y1 - y0).max(0.0),
    }
}

struct RasterTarget<'a> {
    buf: &'a mut [u8],
    w: u32,
    h: u32,
}

impl RasterTarget<'_> {
    fn blend_pixel(&mut self, x: i32, y: i32, rgba: [u8; 4], clip: Option<SvgClipRect>) {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 || rgba[3] == 0 {
            return;
        }
        if let Some(c) = clip
            && ((x as f32) < c.x
                || (y as f32) < c.y
                || (x as f32) >= c.x + c.width
                || (y as f32) >= c.y + c.height)
        {
            return;
        }
        let idx = ((y as usize) * (self.w as usize) + (x as usize)) * 4;
        let Some(dst) = self.buf.get_mut(idx..idx + 4) else {
            return;
        };
        let sa = f32::from(rgba[3]) / 255.0;
        let da = f32::from(dst[3]) / 255.0;
        let out_a = sa + da * (1.0 - sa);
        if out_a <= 1e-6 {
            return;
        }
        for c in 0..3 {
            let sc = f32::from(rgba[c]) / 255.0;
            let dc = f32::from(dst[c]) / 255.0;
            let out_c = (sc * sa + dc * da * (1.0 - sa)) / out_a;
            dst[c] = (out_c * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        dst[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
    }
}

fn draw_cmd(target: &mut RasterTarget<'_>, cmd: &SvgDrawCmd, state: &GroupState) {
    match cmd {
        SvgDrawCmd::Path { segments, style } => {
            let polys = flatten_path(segments, &state.ctm);
            render_polys(target, &polys, style, state, true);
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
            let pts = rect_points(*x, *y, *width, *height, *rx, *ry, &state.ctm);
            render_polys(target, &[pts], style, state, true);
        }
        SvgDrawCmd::Circle { cx, cy, r, style } => {
            let pts = ellipse_points(*cx, *cy, *r, *r, &state.ctm);
            render_polys(target, &[pts], style, state, true);
        }
        SvgDrawCmd::Ellipse {
            cx,
            cy,
            rx,
            ry,
            style,
        } => {
            let pts = ellipse_points(*cx, *cy, *rx, *ry, &state.ctm);
            render_polys(target, &[pts], style, state, true);
        }
        SvgDrawCmd::Line {
            x1,
            y1,
            x2,
            y2,
            style,
        } => {
            let a = state.ctm.apply_point(*x1, *y1);
            let b = state.ctm.apply_point(*x2, *y2);
            render_polys(target, &[vec![a, b]], style, state, false);
        }
        SvgDrawCmd::Polyline { points, style } => {
            let pts: Vec<(f32, f32)> = points
                .iter()
                .map(|p| state.ctm.apply_point(p[0], p[1]))
                .collect();
            render_polys(target, &[pts], style, state, false);
        }
        SvgDrawCmd::Polygon { points, style } => {
            let pts: Vec<(f32, f32)> = points
                .iter()
                .map(|p| state.ctm.apply_point(p[0], p[1]))
                .collect();
            render_polys(target, &[pts], style, state, true);
        }
        SvgDrawCmd::Text {
            x,
            y,
            text,
            font_size,
            style,
        } => {
            let w = (text.chars().count() as f32) * (*font_size) * 0.6;
            let pts = rect_points(
                *x,
                *y - *font_size * 0.8,
                w,
                *font_size * 0.8,
                0.0,
                0.0,
                &state.ctm,
            );
            render_polys(target, &[pts], style, state, true);
        }
        SvgDrawCmd::PushGroup { .. } | SvgDrawCmd::PopGroup => {}
    }
}

fn render_polys(
    target: &mut RasterTarget<'_>,
    polys: &[Vec<(f32, f32)>],
    style: &SvgStyle,
    state: &GroupState,
    closed: bool,
) {
    let opacity = (state.opacity * style.opacity).clamp(0.0, 1.0);
    if opacity <= 1e-4 {
        return;
    }
    if closed && !matches!(style.fill, SvgPaint::None) {
        fill_polys(
            target,
            polys,
            &style.fill,
            style.fill_rule,
            opacity,
            state.clip,
        );
    }
    if !matches!(style.stroke, SvgPaint::None) && style.stroke_width > 0.0 {
        let width = (style.stroke_width * state.ctm.approx_scale()).max(1.0);
        for poly in polys {
            stroke_poly(
                target,
                poly,
                closed,
                width,
                &style.stroke,
                opacity,
                state.clip,
            );
        }
    }
}

#[derive(Clone, Copy)]
struct Edge {
    y_min: f32,
    y_max: f32,
    x_at_ymin: f32,
    dx_per_dy: f32,
    dir: i32,
}

fn clip_bounds(w: u32, h: u32, clip: Option<SvgClipRect>) -> Option<(i32, i32, i32, i32)> {
    let (mut cx0, mut cy0) = (0i32, 0i32);
    let (mut cx1, mut cy1) = (w as i32, h as i32);
    if let Some(c) = clip {
        if !c.x.is_finite() || !c.y.is_finite() || !c.width.is_finite() || !c.height.is_finite() {
            return None;
        }
        cx0 = cx0.max(c.x.ceil() as i32);
        cy0 = cy0.max(c.y.ceil() as i32);
        cx1 = cx1.min((c.x + c.width).ceil() as i32);
        cy1 = cy1.min((c.y + c.height).ceil() as i32);
    }
    if cx0 >= cx1 || cy0 >= cy1 {
        return None;
    }
    Some((cx0, cy0, cx1, cy1))
}

fn polys_bbox(polys: &[Vec<(f32, f32)>]) -> Option<(f32, f32, f32, f32)> {
    let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
    let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for poly in polys {
        for &(px, py) in poly {
            min_x = min_x.min(px);
            min_y = min_y.min(py);
            max_x = max_x.max(px);
            max_y = max_y.max(py);
        }
    }
    if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() {
        return None;
    }
    Some((min_x, min_y, max_x, max_y))
}

fn build_edges(polys: &[Vec<(f32, f32)>], y0: i32, y1: i32, x1: i32) -> Vec<Edge> {
    let clip_top = y0 as f32;
    let clip_bot = (y1 + 1) as f32;
    let clip_right = (x1 + 1) as f32;
    let mut edges = Vec::new();
    for poly in polys {
        let n = poly.len();
        if n < 3 {
            continue;
        }
        for i in 0..n {
            let (px1, py1) = poly[i];
            let (px2, py2) = poly[(i + 1) % n];
            let dy = py2 - py1;
            if dy.abs() <= 1e-6 {
                continue;
            }
            let (y_min, y_max, x_at_ymin, dx_per_dy, dir) = if py1 < py2 {
                (py1, py2, px1, (px2 - px1) / dy, 1)
            } else {
                (py2, py1, px2, (px1 - px2) / (-dy), -1)
            };
            if y_max <= clip_top || y_min >= clip_bot {
                continue;
            }
            let x_end = x_at_ymin + (y_max - y_min) * dx_per_dy;
            if x_at_ymin.min(x_end) >= clip_right {
                continue;
            }
            edges.push(Edge {
                y_min,
                y_max,
                x_at_ymin,
                dx_per_dy,
                dir,
            });
        }
    }
    edges.sort_by(|a, b| a.y_min.total_cmp(&b.y_min));
    edges
}

fn accumulate_sub_scanline(
    crossings: &[(f32, i32)],
    rule: SvgFillRule,
    x0: i32,
    x1: i32,
    cov: &mut [u8],
) {
    let mut winding = 0i32;
    let mut inside = false;
    let mut span_start = 0.0f32;
    let max_x_excl = x1 + 1;
    for &(cx, dir) in crossings {
        let was_inside = inside;
        match rule {
            SvgFillRule::NonZero => {
                winding += dir;
                inside = winding != 0;
            }
            SvgFillRule::EvenOdd => {
                inside = !inside;
            }
        }
        if !was_inside && inside {
            span_start = cx;
        } else if was_inside && !inside {
            let sx0 = ((span_start + 0.5).floor() as i32).max(x0);
            let sx1 = ((cx + 0.5).floor() as i32).min(max_x_excl);
            if sx0 < sx1 {
                let start = (sx0 - x0) as usize;
                let end = (sx1 - x0) as usize;
                for c in &mut cov[start..end] {
                    *c += 1;
                }
            }
        }
    }
    if inside {
        let sx0 = ((span_start + 0.5).floor() as i32).max(x0);
        if sx0 < max_x_excl {
            let start = (sx0 - x0) as usize;
            for c in &mut cov[start..] {
                *c += 1;
            }
        }
    }
}

fn blend_scanline_row(
    target: &mut RasterTarget<'_>,
    py: i32,
    x0: i32,
    cov: &[u8],
    paint: &SvgPaint,
    bbox: (f32, f32, f32, f32),
    opacity: f32,
) {
    let solid = match paint {
        SvgPaint::Solid(c) => Some(*c),
        _ => None,
    };
    let solid_opaque = matches!(solid, Some(c) if c[3] == 255 && opacity >= 1.0 - 1e-4);
    let sy = py as f32 + 0.5;
    let row_base = (py as usize) * (target.w as usize);
    for (i, &hits) in cov.iter().enumerate() {
        if hits == 0 {
            continue;
        }
        let px = x0 + i as i32;
        if solid_opaque
            && hits == 4
            && let Some(c) = solid
        {
            let idx = (row_base + (px as usize)) * 4;
            if let Some(dst) = target.buf.get_mut(idx..idx + 4) {
                dst.copy_from_slice(&c);
            }
            continue;
        }
        let mut color = solid.unwrap_or_else(|| sample_paint(paint, px as f32 + 0.5, sy, bbox));
        let alpha_scale = opacity * (f32::from(hits) * 0.25);
        color[3] = (f32::from(color[3]) * alpha_scale)
            .round()
            .clamp(0.0, 255.0) as u8;
        target.blend_pixel(px, py, color, None);
    }
}

fn fill_polys(
    target: &mut RasterTarget<'_>,
    polys: &[Vec<(f32, f32)>],
    paint: &SvgPaint,
    rule: SvgFillRule,
    opacity: f32,
    clip: Option<SvgClipRect>,
) {
    let Some((clip_x0, clip_y0, clip_x1, clip_y1)) = clip_bounds(target.w, target.h, clip) else {
        return;
    };
    let Some((min_x, min_y, max_x, max_y)) = polys_bbox(polys) else {
        return;
    };
    let y0 = (min_y.floor() as i32).max(clip_y0);
    let y1 = (max_y.ceil() as i32).min(clip_y1 - 1);
    let x0 = (min_x.floor() as i32).max(clip_x0);
    let x1 = (max_x.ceil() as i32).min(clip_x1 - 1);
    if y0 > y1 || x0 > x1 {
        return;
    }
    let edges = build_edges(polys, y0, y1, x1);
    if edges.is_empty() {
        return;
    }
    let bbox = (
        min_x,
        min_y,
        (max_x - min_x).max(1.0),
        (max_y - min_y).max(1.0),
    );
    let row_len = (x1 - x0 + 1) as usize;
    let mut cov = vec![0u8; row_len];
    let mut active: Vec<Edge> = Vec::new();
    let mut crossings: Vec<(f32, i32)> = Vec::new();
    let mut edge_idx = 0usize;
    let mut py = y0;

    while py <= y1 {
        if active.is_empty() {
            if edge_idx >= edges.len() {
                break;
            }
            let next_py = edges[edge_idx].y_min.floor() as i32;
            if next_py > py {
                py = next_py;
                if py > y1 {
                    break;
                }
            }
        }
        cov.fill(0);
        for &sub_off in &SUB_SCANLINES {
            let sy = py as f32 + sub_off;
            while edge_idx < edges.len() && edges[edge_idx].y_min <= sy {
                let e = edges[edge_idx];
                if e.y_max > sy {
                    active.push(e);
                }
                edge_idx += 1;
            }
            active.retain(|e| e.y_max > sy);
            if active.is_empty() {
                continue;
            }
            crossings.clear();
            for e in &active {
                let x = e.x_at_ymin + (sy - e.y_min) * e.dx_per_dy;
                crossings.push((x, e.dir));
            }
            crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            accumulate_sub_scanline(&crossings, rule, x0, x1, &mut cov);
        }
        blend_scanline_row(target, py, x0, &cov, paint, bbox, opacity);
        py += 1;
    }
}

fn segment_capsule_poly(a: (f32, f32), b: (f32, f32), half: f32) -> Vec<(f32, f32)> {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-4 {
        return (0..CAP_STEPS * 2)
            .map(|i| {
                let ang = (i as f32 / (CAP_STEPS * 2) as f32) * 2.0 * PI;
                (a.0 + ang.cos() * half, a.1 + ang.sin() * half)
            })
            .collect();
    }
    let nx = -dy / len;
    let ny = dx / len;
    let base_angle = ny.atan2(nx);
    let mut pts = Vec::with_capacity((CAP_STEPS + 1) * 2);
    // Semicircle around `b` from +n to -n.
    for i in 0..=CAP_STEPS {
        let ang = base_angle - PI * (i as f32 / CAP_STEPS as f32);
        pts.push((b.0 + ang.cos() * half, b.1 + ang.sin() * half));
    }
    // Semicircle around `a` from -n to +n.
    for i in 0..=CAP_STEPS {
        let ang = base_angle - PI - PI * (i as f32 / CAP_STEPS as f32);
        pts.push((a.0 + ang.cos() * half, a.1 + ang.sin() * half));
    }
    pts
}

fn stroke_poly(
    target: &mut RasterTarget<'_>,
    poly: &[(f32, f32)],
    closed: bool,
    width: f32,
    paint: &SvgPaint,
    opacity: f32,
    clip: Option<SvgClipRect>,
) {
    if poly.len() < 2 {
        return;
    }
    let half = width * 0.5;
    let count = if closed { poly.len() } else { poly.len() - 1 };
    let mut capsules = Vec::with_capacity(count);
    for i in 0..count {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        if a.0.is_finite() && a.1.is_finite() && b.0.is_finite() && b.1.is_finite() {
            capsules.push(segment_capsule_poly(a, b, half));
        }
    }
    fill_polys(
        target,
        &capsules,
        paint,
        SvgFillRule::NonZero,
        opacity,
        clip,
    );
}

fn sample_paint(paint: &SvgPaint, x: f32, y: f32, bbox: (f32, f32, f32, f32)) -> [u8; 4] {
    match paint {
        SvgPaint::None => [0, 0, 0, 0],
        SvgPaint::Solid(c) => *c,
        SvgPaint::LinearGradient(g) => {
            let nx = (x - bbox.0) / bbox.2;
            let ny = (y - bbox.1) / bbox.3;
            let dx = g.x2 - g.x1;
            let dy = g.y2 - g.y1;
            let den = (dx * dx + dy * dy).max(1e-6);
            let t = ((nx - g.x1) * dx + (ny - g.y1) * dy) / den;
            sample_gradient_stops(&g.stops, t)
        }
        SvgPaint::RadialGradient(g) => {
            let nx = (x - bbox.0) / bbox.2;
            let ny = (y - bbox.1) / bbox.3;
            let dx = nx - g.cx;
            let dy = ny - g.cy;
            let t = (dx * dx + dy * dy).sqrt() / g.r.max(1e-6);
            sample_gradient_stops(&g.stops, t)
        }
    }
}

fn flatten_path(segments: &[SvgPathSegment], ctm: &SvgTransform) -> Vec<Vec<(f32, f32)>> {
    let mut polys: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut cur: Vec<(f32, f32)> = Vec::new();
    let mut last = (0.0f32, 0.0f32);
    let mut subpath_start = (0.0f32, 0.0f32);
    for seg in segments {
        match *seg {
            SvgPathSegment::MoveTo { x, y } => {
                if !cur.is_empty() {
                    polys.push(std::mem::take(&mut cur));
                }
                last = (x, y);
                subpath_start = (x, y);
                cur.push(ctm.apply_point(x, y));
            }
            SvgPathSegment::LineTo { x, y } => {
                last = (x, y);
                cur.push(ctm.apply_point(x, y));
            }
            SvgPathSegment::QuadTo { x1, y1, x, y } => {
                for i in 1..=CURVE_STEPS {
                    let t = i as f32 / CURVE_STEPS as f32;
                    let mt = 1.0 - t;
                    let px = mt * mt * last.0 + 2.0 * mt * t * x1 + t * t * x;
                    let py = mt * mt * last.1 + 2.0 * mt * t * y1 + t * t * y;
                    cur.push(ctm.apply_point(px, py));
                }
                last = (x, y);
            }
            SvgPathSegment::CubicTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => {
                for i in 1..=CURVE_STEPS {
                    let t = i as f32 / CURVE_STEPS as f32;
                    let mt = 1.0 - t;
                    let px = mt.powi(3) * last.0
                        + 3.0 * mt.powi(2) * t * x1
                        + 3.0 * mt * t.powi(2) * x2
                        + t.powi(3) * x;
                    let py = mt.powi(3) * last.1
                        + 3.0 * mt.powi(2) * t * y1
                        + 3.0 * mt * t.powi(2) * y2
                        + t.powi(3) * y;
                    cur.push(ctm.apply_point(px, py));
                }
                last = (x, y);
            }
            SvgPathSegment::Close => {
                if !cur.is_empty() {
                    polys.push(std::mem::take(&mut cur));
                }
                last = subpath_start;
            }
        }
    }
    if !cur.is_empty() {
        polys.push(cur);
    }
    polys
}

fn rect_points(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    rx: f32,
    ry: f32,
    ctm: &SvgTransform,
) -> Vec<(f32, f32)> {
    let rx = rx.min(w * 0.5).max(0.0);
    let ry = ry.min(h * 0.5).max(0.0);
    if rx < 1e-3 || ry < 1e-3 {
        return vec![
            ctm.apply_point(x, y),
            ctm.apply_point(x + w, y),
            ctm.apply_point(x + w, y + h),
            ctm.apply_point(x, y + h),
        ];
    }
    let mut pts = Vec::with_capacity(20);
    let corners = [
        (x + w - rx, y + ry, -PI * 0.5, 0.0),
        (x + w - rx, y + h - ry, 0.0, PI * 0.5),
        (x + rx, y + h - ry, PI * 0.5, PI),
        (x + rx, y + ry, PI, PI * 1.5),
    ];
    for (cx, cy, a0, a1) in corners {
        for i in 0..=4 {
            let a = a0 + (a1 - a0) * (i as f32 / 4.0);
            pts.push(ctm.apply_point(cx + a.cos() * rx, cy + a.sin() * ry));
        }
    }
    pts
}

fn ellipse_points(cx: f32, cy: f32, rx: f32, ry: f32, ctm: &SvgTransform) -> Vec<(f32, f32)> {
    (0..ARC_STEPS)
        .map(|i| {
            let a = (i as f32 / ARC_STEPS as f32) * 2.0 * PI;
            ctm.apply_point(cx + a.cos() * rx, cy + a.sin() * ry)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::parse_html_chunked;
    use crate::svg::build_svg_display_list;

    #[test]
    fn cpu_rasterizer_paints_filled_rect_and_circle() {
        let html = r##"<!doctype html><html><body>
            <svg width="32" height="32" viewBox="0 0 32 32">
                <rect x="4" y="4" width="24" height="24" fill="#ff0000"/>
                <circle cx="16" cy="16" r="6" fill="#00ff00"/>
            </svg>
        </body></html>"##;
        let dom = parse_html_chunked(html);
        let svg_slot = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.tag()) == Some("svg"))
            .expect("svg slot");
        let list = build_svg_display_list(&dom, svg_slot, 32.0, 32.0);
        let rgba = rasterize_svg_display_list_cpu(&list, 32, 32);
        assert_eq!(rgba.len(), 32 * 32 * 4);
        // Corner pixel outside rect is transparent.
        assert_eq!(&rgba[0..4], &[0, 0, 0, 0]);
        // Pixel inside rect but outside circle is red.
        let rect_idx = (6 * 32 + 6) * 4;
        assert_eq!(&rgba[rect_idx..rect_idx + 4], &[255, 0, 0, 255]);
        // Center pixel inside circle is green.
        let center_idx = (16 * 32 + 16) * 4;
        assert_eq!(&rgba[center_idx..center_idx + 4], &[0, 255, 0, 255]);
    }

    #[test]
    fn scanline_fill_supports_nonzero_and_evenodd_rules() {
        let outer = [(10.0, 10.0), (50.0, 10.0), (50.0, 50.0), (10.0, 50.0)];
        let inner_same_dir = [(20.0, 20.0), (40.0, 20.0), (40.0, 40.0), (20.0, 40.0)];
        let make_list = |fill_rule: SvgFillRule| {
            let style = SvgStyle {
                fill: SvgPaint::Solid([20, 120, 220, 255]),
                fill_rule,
                ..Default::default()
            };
            SvgDisplayList {
                width: 60.0,
                height: 60.0,
                view_box: None,
                root_transform: SvgTransform::identity(),
                commands: vec![SvgDrawCmd::Path {
                    segments: vec![
                        SvgPathSegment::MoveTo {
                            x: outer[0].0,
                            y: outer[0].1,
                        },
                        SvgPathSegment::LineTo {
                            x: outer[1].0,
                            y: outer[1].1,
                        },
                        SvgPathSegment::LineTo {
                            x: outer[2].0,
                            y: outer[2].1,
                        },
                        SvgPathSegment::LineTo {
                            x: outer[3].0,
                            y: outer[3].1,
                        },
                        SvgPathSegment::Close,
                        SvgPathSegment::MoveTo {
                            x: inner_same_dir[0].0,
                            y: inner_same_dir[0].1,
                        },
                        SvgPathSegment::LineTo {
                            x: inner_same_dir[1].0,
                            y: inner_same_dir[1].1,
                        },
                        SvgPathSegment::LineTo {
                            x: inner_same_dir[2].0,
                            y: inner_same_dir[2].1,
                        },
                        SvgPathSegment::LineTo {
                            x: inner_same_dir[3].0,
                            y: inner_same_dir[3].1,
                        },
                        SvgPathSegment::Close,
                    ],
                    style,
                }],
            }
        };

        let nonzero = rasterize_svg_display_list_cpu(&make_list(SvgFillRule::NonZero), 60, 60);
        let evenodd = rasterize_svg_display_list_cpu(&make_list(SvgFillRule::EvenOdd), 60, 60);

        let ring_idx = (15 * 60 + 15) * 4;
        let hole_idx = (30 * 60 + 30) * 4;
        assert_eq!(&nonzero[ring_idx..ring_idx + 4], &[20, 120, 220, 255]);
        assert_eq!(&nonzero[hole_idx..hole_idx + 4], &[20, 120, 220, 255]);
        assert_eq!(&evenodd[ring_idx..ring_idx + 4], &[20, 120, 220, 255]);
        assert_eq!(&evenodd[hole_idx..hole_idx + 4], &[0, 0, 0, 0]);
    }

    #[test]
    fn scanline_fill_antialias_diagonal_edge_and_clips_out_of_bounds() {
        let tri_style = SvgStyle {
            fill: SvgPaint::Solid([255, 0, 0, 255]),
            ..Default::default()
        };
        let tri = SvgDisplayList {
            width: 32.0,
            height: 32.0,
            view_box: None,
            root_transform: SvgTransform::identity(),
            commands: vec![SvgDrawCmd::Polygon {
                points: vec![[0.0, 0.0], [32.0, 32.0], [0.0, 32.0]],
                style: tri_style,
            }],
        };
        let rgba = rasterize_svg_display_list_cpu(&tri, 32, 32);
        // Diagonal pixels should include partial alpha (anti-aliased) values.
        let has_partial_alpha = (1..31).any(|i| {
            let a = rgba[(i * 32 + i) * 4 + 3];
            a > 0 && a < 255
        });
        assert!(has_partial_alpha, "expected anti-aliased diagonal edge");

        // Polygon entirely outside viewport produces transparent buffer quickly.
        let oob_style = SvgStyle {
            fill: SvgPaint::Solid([0, 255, 0, 255]),
            ..Default::default()
        };
        let oob = SvgDisplayList {
            width: 32.0,
            height: 32.0,
            view_box: None,
            root_transform: SvgTransform::identity(),
            commands: vec![SvgDrawCmd::Polygon {
                points: vec![[100.0, 100.0], [500.0, 100.0], [500.0, 500.0]],
                style: oob_style,
            }],
        };
        let oob_rgba = rasterize_svg_display_list_cpu(&oob, 32, 32);
        assert!(oob_rgba.iter().all(|&b| b == 0));
    }

    #[test]
    fn scanline_fill_2000_edge_polygon_completes_under_20ms() {
        let edges = 2_000usize;
        let cx = 128.0f32;
        let cy = 128.0f32;
        let poly: Vec<(f32, f32)> = (0..edges)
            .map(|i| {
                let ang = (i as f32 / edges as f32) * 2.0 * PI;
                let r = 95.0 + 15.0 * (ang * 6.0).sin();
                (cx + ang.cos() * r, cy + ang.sin() * r)
            })
            .collect();
        let mut buf = vec![0u8; 256 * 256 * 4];
        let mut target = RasterTarget {
            buf: &mut buf,
            w: 256,
            h: 256,
        };
        let start = std::time::Instant::now();
        fill_polys(
            &mut target,
            &[poly],
            &SvgPaint::Solid([10, 200, 100, 255]),
            SvgFillRule::EvenOdd,
            1.0,
            None,
        );
        let elapsed = start.elapsed();
        assert!(
            elapsed.as_millis() < 20,
            "2000-edge scanline fill took {elapsed:?} (budget < 20ms)"
        );
        // Center is inside the star.
        let center_idx = (128 * 256 + 128) * 4;
        assert_eq!(&buf[center_idx..center_idx + 4], &[10, 200, 100, 255]);
    }

    #[test]
    fn svg_raster_cache_returns_identical_pixels_on_hit() {
        let style = SvgStyle {
            fill: SvgPaint::Solid([12, 34, 56, 255]),
            stroke: SvgPaint::Solid([200, 100, 50, 255]),
            stroke_width: 2.0,
            ..Default::default()
        };
        let list = SvgDisplayList {
            width: 48.0,
            height: 48.0,
            view_box: None,
            root_transform: SvgTransform::identity(),
            commands: vec![SvgDrawCmd::Circle {
                cx: 24.0,
                cy: 24.0,
                r: 14.0,
                style,
            }],
        };
        let first = rasterize_svg_display_list_cpu(&list, 48, 48);
        let (entries, bytes) = raster_cache::cache_stats();
        assert!(entries >= 1);
        assert!(bytes >= 48 * 48 * 4);
        let second = rasterize_svg_display_list_cpu(&list, 48, 48);
        assert_eq!(first, second);
    }

    #[test]
    fn svg_stroke_uses_scanline_path_without_double_blending_joints() {
        let style = SvgStyle {
            fill: SvgPaint::None,
            stroke: SvgPaint::Solid([255, 0, 0, 128]),
            stroke_width: 6.0,
            ..Default::default()
        };
        let list = SvgDisplayList {
            width: 40.0,
            height: 40.0,
            view_box: None,
            root_transform: SvgTransform::identity(),
            commands: vec![SvgDrawCmd::Polyline {
                points: vec![[8.0, 20.0], [20.0, 20.0], [20.0, 8.0]],
                style,
            }],
        };
        let rgba = rasterize_svg_display_list_cpu(&list, 40, 40);
        // Joint pixel at (20, 20) should have single-blend alpha ~128, not double-blended ~192.
        let joint_alpha = rgba[(20 * 40 + 20) * 4 + 3];
        assert!(
            (126..=130).contains(&joint_alpha),
            "expected single-blend joint alpha ~128, got {joint_alpha}"
        );
    }
}
