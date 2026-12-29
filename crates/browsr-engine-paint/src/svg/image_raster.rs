//! Pure-Rust CPU compositing for SVG `<image>` elements with `data:` raster URIs.

use std::collections::HashMap;

use browsr_proto::{SvgClipRect, SvgDisplayList, SvgFillRule, SvgPathSegment, SvgTransform};

use crate::dom::{NodeSlot, SlabDom};

/// Decoded RGBA image buffer returned by a caller-supplied raster decoder callback.
struct DecodedRaster {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

/// Callback decoding raw encoded image bytes into `(width, height, rgba8)`.
pub type SvgImageDecoder = fn(&[u8]) -> Option<(u32, u32, Vec<u8>)>;

use super::path_parser::parse_svg_path;
use super::transform_parser::parse_svg_transform;

const MAX_SVG_DEPTH: usize = 128;
const MAX_DATA_IMAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_RASTER_DIM: u32 = 4096;
const CURVE_STEPS: usize = 16;

#[derive(Clone)]
enum ClipShape {
    Rect(SvgClipRect),
    Path {
        polys: Vec<Vec<(f32, f32)>>,
        rule: SvgFillRule,
        bbox: SvgClipRect,
    },
}

#[derive(Clone)]
struct ImageGroupState {
    ctm: SvgTransform,
    opacity: f32,
    clips: Vec<ClipShape>,
}

/// Composite `<image href="data:...">` and `<image xlink:href="data:...">` elements in `svg_slot`
/// onto `rgba` (`target_w * target_h * 4` unpremultiplied RGBA8).
///
/// Returns `true` when at least one `<image>` element is painted.
pub fn composite_svg_images_cpu(
    dom: &SlabDom,
    svg_slot: u32,
    list: &SvgDisplayList,
    target_w: u32,
    target_h: u32,
    rgba: &mut [u8],
    decode_rgba: SvgImageDecoder,
) -> bool {
    let w = target_w.min(MAX_RASTER_DIM);
    let h = target_h.min(MAX_RASTER_DIM);
    let Some(expected_len) = (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return false;
    };
    if w == 0 || h == 0 || rgba.len() < expected_len {
        return false;
    }
    let Some(root) = dom.get(svg_slot) else {
        return false;
    };

    let mut clips = HashMap::new();
    collect_clip_paths(dom, root, &mut clips, 0);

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
    let root_state = ImageGroupState {
        ctm: base_ctm,
        opacity: 1.0,
        clips: Vec::new(),
    };

    let mut target = ImageTarget {
        buf: rgba,
        w,
        h,
        svg_w: list.width.max(1.0),
        svg_h: list.height.max(1.0),
        drew_any: false,
        decode_rgba,
    };
    walk_for_images(dom, svg_slot, &root_state, &clips, &mut target, 0, true);
    target.drew_any
}

struct ImageTarget<'a> {
    buf: &'a mut [u8],
    w: u32,
    h: u32,
    svg_w: f32,
    svg_h: f32,
    drew_any: bool,
    decode_rgba: SvgImageDecoder,
}

fn collect_clip_paths(
    dom: &SlabDom,
    node: &NodeSlot,
    clips: &mut HashMap<String, ClipShape>,
    depth: usize,
) {
    if depth > MAX_SVG_DEPTH {
        return;
    }
    let Some(tag) = node.tag() else {
        return;
    };
    if tag.eq_ignore_ascii_case("clippath")
        && let Some(id) = node.attr("id")
        && let Some(clip) = parse_clip_shape(dom, node)
    {
        clips.insert(id.to_owned(), clip);
        return;
    }
    for &child_idx in &node.children {
        if let Some(child) = dom.get(child_idx) {
            collect_clip_paths(dom, child, clips, depth.saturating_add(1));
        }
    }
}

fn parse_clip_shape(dom: &SlabDom, node: &NodeSlot) -> Option<ClipShape> {
    let parent_tf = node
        .attr("transform")
        .map_or_else(SvgTransform::identity, parse_svg_transform);
    for &child_idx in &node.children {
        let child = dom.get(child_idx)?;
        let Some(tag) = child.tag() else {
            continue;
        };
        if tag.eq_ignore_ascii_case("rect") {
            let x = parse_len(child.attr("x"), 0.0, 0.0);
            let y = parse_len(child.attr("y"), 0.0, 0.0);
            let width = parse_len(child.attr("width"), 0.0, 0.0).max(0.0);
            let height = parse_len(child.attr("height"), 0.0, 0.0).max(0.0);
            let rect = SvgClipRect {
                x,
                y,
                width,
                height,
            };
            let child_tf = child
                .attr("transform")
                .map_or_else(SvgTransform::identity, parse_svg_transform);
            let combined = parent_tf.multiply(&child_tf);
            return transform_clip_rect(rect, &combined).map(ClipShape::Rect);
        }
        if tag.eq_ignore_ascii_case("path")
            && let Some(d) = child.attr("d")
        {
            let segments = parse_svg_path(d);
            if segments.is_empty() {
                continue;
            }
            let child_tf = child
                .attr("transform")
                .map_or_else(SvgTransform::identity, parse_svg_transform);
            let combined = parent_tf.multiply(&child_tf);
            let polys = flatten_path(&segments, &combined);
            let Some(bbox) = polys_bbox(&polys) else {
                continue;
            };
            let rule_attr = attr_or_inline_style(child, "clip-rule")
                .or_else(|| attr_or_inline_style(node, "clip-rule"));
            let rule = if rule_attr.is_some_and(|r| r.trim().eq_ignore_ascii_case("evenodd")) {
                SvgFillRule::EvenOdd
            } else {
                SvgFillRule::NonZero
            };
            return Some(ClipShape::Path { polys, rule, bbox });
        }
    }
    None
}

fn walk_for_images(
    dom: &SlabDom,
    slot_idx: u32,
    parent: &ImageGroupState,
    clips: &HashMap<String, ClipShape>,
    target: &mut ImageTarget<'_>,
    depth: usize,
    is_root: bool,
) {
    if depth > MAX_SVG_DEPTH {
        return;
    }
    let Some(node) = dom.get(slot_idx) else {
        return;
    };
    let Some(tag) = node.tag() else {
        return;
    };
    let lower = tag.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "defs" | "lineargradient" | "radialgradient" | "clippath" | "style" | "title" | "desc"
    ) {
        return;
    }

    let opacity = attr_or_inline_style(node, "opacity")
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .map_or(parent.opacity, |op| {
            (parent.opacity * op.clamp(0.0, 1.0)).clamp(0.0, 1.0)
        });
    let transform = if is_root {
        SvgTransform::identity()
    } else {
        node.attr("transform")
            .map_or_else(SvgTransform::identity, parse_svg_transform)
    };
    let mut next_clips = parent.clips.clone();
    if let Some(local_clip) = node
        .attr("clip-path")
        .and_then(extract_url_id)
        .and_then(|id| clips.get(id))
        .and_then(|c| transform_clip_shape(c, &parent.ctm))
    {
        next_clips.push(local_clip);
    }
    let state = ImageGroupState {
        ctm: parent.ctm.multiply(&transform),
        opacity,
        clips: next_clips,
    };

    if lower == "image" {
        if draw_svg_image(node, &state, target) {
            target.drew_any = true;
        }
        return;
    }
    if matches!(lower.as_str(), "g" | "svg" | "a") {
        for &child in &node.children {
            walk_for_images(dom, child, &state, clips, target, depth + 1, false);
        }
    }
}

fn draw_svg_image(node: &NodeSlot, state: &ImageGroupState, target: &mut ImageTarget<'_>) -> bool {
    if state.opacity <= 1e-4 {
        return false;
    }
    let Some(href) = node.attr("href").or_else(|| node.attr("xlink:href")) else {
        return false;
    };
    let Some(raw_bytes) = decode_raster_data_uri(href.trim(), MAX_DATA_IMAGE_BYTES) else {
        return false;
    };
    let Some((width, height, decoded_rgba)) = (target.decode_rgba)(&raw_bytes) else {
        return false;
    };
    let decoded = DecodedRaster {
        width,
        height,
        rgba: decoded_rgba,
    };
    if decoded.width == 0 || decoded.height == 0 {
        return false;
    }
    let x = parse_len(node.attr("x"), target.svg_w, 0.0);
    let y = parse_len(node.attr("y"), target.svg_h, 0.0);
    let w = parse_len(node.attr("width"), target.svg_w, decoded.width as f32).max(0.0);
    let h = parse_len(node.attr("height"), target.svg_h, decoded.height as f32).max(0.0);
    if w <= 0.0 || h <= 0.0 {
        return false;
    }
    blit_transformed_image(target, &decoded, x, y, w, h, state);
    true
}

fn blit_transformed_image(
    target: &mut ImageTarget<'_>,
    img: &DecodedRaster,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    state: &ImageGroupState,
) {
    let corners = [
        state.ctm.apply_point(x, y),
        state.ctm.apply_point(x + w, y),
        state.ctm.apply_point(x + w, y + h),
        state.ctm.apply_point(x, y + h),
    ];
    let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
    let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for (cx, cy) in corners {
        if !cx.is_finite() || !cy.is_finite() {
            return;
        }
        min_x = min_x.min(cx);
        min_y = min_y.min(cy);
        max_x = max_x.max(cx);
        max_y = max_y.max(cy);
    }
    let Some(inv) = invert_transform(&state.ctm) else {
        return;
    };
    let x0 = (min_x.floor() as i32).max(0);
    let y0 = (min_y.floor() as i32).max(0);
    let x1 = (max_x.ceil() as i32).min(target.w as i32 - 1);
    let y1 = (max_y.ceil() as i32).min(target.h as i32 - 1);
    if x0 > x1 || y0 > y1 {
        return;
    }

    for py in y0..=y1 {
        let sy = py as f32 + 0.5;
        for px in x0..=x1 {
            let sx = px as f32 + 0.5;
            if !point_in_clips(sx, sy, &state.clips) {
                continue;
            }
            let (lx, ly) = inv.apply_point(sx, sy);
            let u = (lx - x) / w;
            let v = (ly - y) / h;
            if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                continue;
            }
            let mut rgba = sample_bilinear(img, u, v);
            rgba[3] = (f32::from(rgba[3]) * state.opacity)
                .round()
                .clamp(0.0, 255.0) as u8;
            blend_pixel(target.buf, target.w, px, py, rgba);
        }
    }
}

fn sample_bilinear(img: &DecodedRaster, u: f32, v: f32) -> [u8; 4] {
    let w = img.width as f32;
    let h = img.height as f32;
    let fx = (u * w - 0.5).clamp(0.0, (w - 1.0).max(0.0));
    let fy = (v * h - 0.5).clamp(0.0, (h - 1.0).max(0.0));
    let x0 = fx.floor() as u32;
    let y0 = fy.floor() as u32;
    let x1 = (x0 + 1).min(img.width.saturating_sub(1));
    let y1 = (y0 + 1).min(img.height.saturating_sub(1));
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;

    let p00 = read_pixel(img, x0, y0);
    let p10 = read_pixel(img, x1, y0);
    let p01 = read_pixel(img, x0, y1);
    let p11 = read_pixel(img, x1, y1);

    let mut out = [0u8; 4];
    for c in 0..4 {
        let top = p00[c] + (p10[c] - p00[c]) * tx;
        let bot = p01[c] + (p11[c] - p01[c]) * tx;
        out[c] = (top + (bot - top) * ty).round().clamp(0.0, 255.0) as u8;
    }
    out
}

fn read_pixel(img: &DecodedRaster, x: u32, y: u32) -> [f32; 4] {
    let idx = ((y as usize) * (img.width as usize) + (x as usize)) * 4;
    let Some(px) = img.rgba.get(idx..idx + 4) else {
        return [0.0; 4];
    };
    [
        f32::from(px[0]),
        f32::from(px[1]),
        f32::from(px[2]),
        f32::from(px[3]),
    ]
}

fn blend_pixel(buf: &mut [u8], w: u32, x: i32, y: i32, rgba: [u8; 4]) {
    if rgba[3] == 0 {
        return;
    }
    let idx = ((y as usize) * (w as usize) + (x as usize)) * 4;
    let Some(dst) = buf.get_mut(idx..idx + 4) else {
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

fn invert_transform(t: &SvgTransform) -> Option<SvgTransform> {
    let [a, b, c, d, e, f] = t.matrix;
    let det = a * d - b * c;
    if !det.is_finite() || det.abs() < 1e-8 {
        return None;
    }
    let inv_det = 1.0 / det;
    Some(SvgTransform::from_matrix(
        d * inv_det,
        -b * inv_det,
        -c * inv_det,
        a * inv_det,
        (c * f - d * e) * inv_det,
        (b * e - a * f) * inv_det,
    ))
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

fn transform_clip_shape(clip: &ClipShape, ctm: &SvgTransform) -> Option<ClipShape> {
    match clip {
        ClipShape::Rect(r) => transform_clip_rect(*r, ctm).map(ClipShape::Rect),
        ClipShape::Path { polys, rule, .. } => {
            let transformed: Vec<Vec<(f32, f32)>> = polys
                .iter()
                .map(|poly| poly.iter().map(|&(x, y)| ctm.apply_point(x, y)).collect())
                .collect();
            let bbox = polys_bbox(&transformed)?;
            Some(ClipShape::Path {
                polys: transformed,
                rule: *rule,
                bbox,
            })
        }
    }
}

fn point_in_clips(x: f32, y: f32, clips: &[ClipShape]) -> bool {
    for clip in clips {
        match clip {
            ClipShape::Rect(c) => {
                if x < c.x || y < c.y || x >= c.x + c.width || y >= c.y + c.height {
                    return false;
                }
            }
            ClipShape::Path { polys, rule, bbox } => {
                if x < bbox.x || y < bbox.y || x >= bbox.x + bbox.width || y >= bbox.y + bbox.height
                {
                    return false;
                }
                let inside = match rule {
                    SvgFillRule::EvenOdd => point_in_polys_evenodd(x, y, polys),
                    SvgFillRule::NonZero => point_in_polys_nonzero(x, y, polys),
                };
                if !inside {
                    return false;
                }
            }
        }
    }
    true
}

fn polys_bbox(polys: &[Vec<(f32, f32)>]) -> Option<SvgClipRect> {
    let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
    let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for poly in polys {
        for &(x, y) in poly {
            if !x.is_finite() || !y.is_finite() {
                return None;
            }
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() {
        return None;
    }
    Some(SvgClipRect {
        x: min_x,
        y: min_y,
        width: (max_x - min_x).max(0.0),
        height: (max_y - min_y).max(0.0),
    })
}

fn point_in_polys_evenodd(x: f32, y: f32, polys: &[Vec<(f32, f32)>]) -> bool {
    let mut inside = false;
    for poly in polys {
        let n = poly.len();
        if n < 3 {
            continue;
        }
        let mut j = n - 1;
        for i in 0..n {
            let (xi, yi) = poly[i];
            let (xj, yj) = poly[j];
            if ((yi > y) != (yj > y)) && (x < (xj - xi) * (y - yi) / (yj - yi) + xi) {
                inside = !inside;
            }
            j = i;
        }
    }
    inside
}

fn point_in_polys_nonzero(x: f32, y: f32, polys: &[Vec<(f32, f32)>]) -> bool {
    let mut winding = 0i32;
    for poly in polys {
        let n = poly.len();
        if n < 3 {
            continue;
        }
        for i in 0..n {
            let (x1, y1) = poly[i];
            let (x2, y2) = poly[(i + 1) % n];
            if y1 <= y {
                if y2 > y && (x2 - x1) * (y - y1) - (x - x1) * (y2 - y1) > 0.0 {
                    winding += 1;
                }
            } else if y2 <= y && (x2 - x1) * (y - y1) - (x - x1) * (y2 - y1) < 0.0 {
                winding -= 1;
            }
        }
    }
    winding != 0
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

fn decode_raster_data_uri(raw: &str, max_bytes: usize) -> Option<Vec<u8>> {
    if !raw
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
    {
        return None;
    }
    let (meta, payload) = raw.get(5..)?.split_once(',')?;
    let mut is_base64 = false;
    let mut mime = "";
    for part in meta.split(';') {
        let trimmed = part.trim();
        if trimmed.eq_ignore_ascii_case("base64") {
            is_base64 = true;
        } else if mime.is_empty() && !trimmed.is_empty() {
            mime = trimmed;
        }
    }
    if !is_base64 || !is_supported_raster_mime(mime) {
        return None;
    }
    let bytes = decode_base64(payload.as_bytes())?;
    (bytes.len() <= max_bytes).then_some(bytes)
}

fn is_supported_raster_mime(mime: &str) -> bool {
    mime.eq_ignore_ascii_case("image/png")
        || mime.eq_ignore_ascii_case("image/jpeg")
        || mime.eq_ignore_ascii_case("image/jpg")
        || mime.eq_ignore_ascii_case("image/webp")
        || mime.eq_ignore_ascii_case("image/gif")
}

pub(crate) fn decode_base64(input: &[u8]) -> Option<Vec<u8>> {
    let mut clean: Vec<u8> = input
        .iter()
        .copied()
        .filter(|b| !matches!(b, b'\t' | b'\n' | b'\x0c' | b'\r' | b' '))
        .collect();
    if clean.len().is_multiple_of(4) {
        if clean.ends_with(b"==") {
            clean.truncate(clean.len() - 2);
        } else if clean.last() == Some(&b'=') {
            clean.pop();
        }
    }
    if clean.is_empty() {
        return None;
    }
    match clean.len() % 4 {
        1 => return None,
        2 => clean.extend_from_slice(b"=="),
        3 => clean.push(b'='),
        _ => {}
    }
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for chunk in clean.as_chunks::<4>().0 {
        let a = b64_val(chunk[0])?;
        let b = b64_val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = b64_val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = b64_val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Some(out)
}

fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn attr_or_inline_style<'a>(node: &'a NodeSlot, prop: &str) -> Option<&'a str> {
    if let Some(style) = node.attr("style") {
        for decl in style.split(';') {
            if let Some((k, v)) = decl.split_once(':')
                && k.trim().eq_ignore_ascii_case(prop)
            {
                return Some(v.trim());
            }
        }
    }
    node.attr(prop)
}

fn extract_url_id(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let inner = trimmed.strip_prefix("url(")?.strip_suffix(')')?.trim();
    inner.trim_matches('"').trim_matches('\'').strip_prefix('#')
}

fn parse_len(raw: Option<&str>, basis: f32, default: f32) -> f32 {
    let Some(s) = raw.map(str::trim) else {
        return default;
    };
    if let Some(pct) = s.strip_suffix('%') {
        return pct
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map_or(default, |v| basis * v / 100.0);
    }
    let num = s
        .strip_suffix("px")
        .or_else(|| s.strip_suffix("pt"))
        .unwrap_or(s)
        .trim();
    num.parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::parse_html_chunked;
    use crate::svg::build_svg_display_list;

    fn test_decode(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
        crate::images::decode_image_rgba(bytes)
            .ok()
            .map(|d| (d.width, d.height, d.rgba))
    }

    #[test]
    fn composites_data_uri_png_image_inside_clip_path() {
        // 1x1 semi-transparent red PNG (RGBA [255, 0, 0, 127]).
        let svg = r##"<svg width="16" height="16" viewBox="0 0 16 16" xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink">
            <defs><clipPath id="c"><rect x="4" y="4" width="8" height="8"/></clipPath></defs>
            <g clip-path="url(#c)">
                <image x="0" y="0" width="16" height="16" xlink:href="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="/>
            </g>
        </svg>"##;
        let dom = parse_html_chunked(svg);
        let svg_slot = dom
            .iter_slots()
            .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("svg")))
            .expect("svg slot")
            .slot_index;
        let list = build_svg_display_list(&dom, svg_slot, 16.0, 16.0);
        let mut rgba = vec![0u8; 16 * 16 * 4];
        assert!(composite_svg_images_cpu(
            &dom,
            svg_slot,
            &list,
            16,
            16,
            &mut rgba,
            test_decode
        ));
        // Outside clip rect remains transparent.
        assert_eq!(&rgba[0..4], &[0, 0, 0, 0]);
        // Inside clip rect is red with source alpha 127.
        let idx = (8 * 16 + 8) * 4;
        assert_eq!(&rgba[idx..idx + 4], &[255, 0, 0, 127]);
    }

    #[test]
    fn composites_data_uri_image_masked_by_clip_path_path() {
        // Triangular path covering bottom-right half (0,16)-(16,16)-(16,0), plus a hole test.
        let svg = r##"<svg width="16" height="16" viewBox="0 0 16 16" xmlns="http://www.w3.org/2000/svg">
            <defs><clipPath id="tri"><path d="M0 16 L16 16 L16 0 Z"/></clipPath></defs>
            <g clip-path="url(#tri)">
                <image x="0" y="0" width="16" height="16" href="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="/>
            </g>
        </svg>"##;
        let dom = parse_html_chunked(svg);
        let svg_slot = dom
            .iter_slots()
            .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("svg")))
            .expect("svg slot")
            .slot_index;
        let list = build_svg_display_list(&dom, svg_slot, 16.0, 16.0);
        let mut rgba = vec![0u8; 16 * 16 * 4];
        assert!(composite_svg_images_cpu(
            &dom,
            svg_slot,
            &list,
            16,
            16,
            &mut rgba,
            test_decode
        ));
        // Top-left pixel is outside triangle -> transparent.
        let out_idx = (2 * 16 + 2) * 4;
        assert_eq!(&rgba[out_idx..out_idx + 4], &[0, 0, 0, 0]);
        // Bottom-right pixel is inside triangle -> red with source alpha 127.
        let in_idx = (13 * 16 + 13) * 4;
        assert_eq!(&rgba[in_idx..in_idx + 4], &[255, 0, 0, 127]);
    }
}
