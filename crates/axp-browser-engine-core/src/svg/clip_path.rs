//! Compiled SVG `<clipPath>` geometry and exact inverse-transform hit-testing.

use std::collections::HashMap;

use axp_browser_proto::{SvgPathSegment, SvgTransform};

use crate::css::{ClipPath, ComputedStyle, StyleMap, compose_affine};
use crate::dom::{NodeSlot, SlabDom};

use super::path_parser::parse_svg_path;
use super::transform_parser::{parse_number_list, parse_svg_transform};

const MAX_SVG_DEPTH: usize = 64;
const CURVE_STEPS: usize = 16;

/// One local-space geometric primitive inside an SVG `<clipPath>`.
#[derive(Debug, Clone, PartialEq)]
pub enum SvgClipShape {
    /// Axis-aligned rectangle in the child element's local space.
    Rect {
        /// Left edge.
        x: f32,
        /// Top edge.
        y: f32,
        /// Non-negative width.
        width: f32,
        /// Non-negative height.
        height: f32,
    },
    /// Circle in the child element's local space.
    Circle {
        /// Center X.
        cx: f32,
        /// Center Y.
        cy: f32,
        /// Non-negative radius.
        r: f32,
    },
    /// Ellipse in the child element's local space.
    Ellipse {
        /// Center X.
        cx: f32,
        /// Center Y.
        cy: f32,
        /// Non-negative horizontal radius.
        rx: f32,
        /// Non-negative vertical radius.
        ry: f32,
    },
    /// Closed polygon or flattened path subpaths in the child element's local space.
    Path {
        /// Flattened closed subpaths.
        subpaths: Vec<Vec<(f32, f32)>>,
        /// `true` for `evenodd`, `false` for `nonzero`.
        even_odd: bool,
    },
}

/// One `<clipPath>` child shape paired with its user-space transform.
#[derive(Debug, Clone, PartialEq)]
pub struct SvgClipChild {
    /// Transform mapping the child's local space into clipPath user space.
    pub transform: SvgTransform,
    /// Local shape geometry.
    pub shape: SvgClipShape,
}

/// Compiled `<clipPath>` entry mapping document coordinates into local shape space.
#[derive(Debug, Clone, PartialEq)]
pub struct SvgClipEntry {
    /// Inverse affine matrix `[a, b, c, d, e, f]` mapping document space to local space.
    pub inv_transform: [f32; 6],
    /// Local shape geometry.
    pub shape: SvgClipShape,
}

/// Union of resolved `<clipPath>` child shapes ready for document-space hit-testing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SvgClipRegion {
    /// Transformed clip children whose union defines the clip region.
    pub entries: Vec<SvgClipEntry>,
}

impl SvgClipRegion {
    /// Return `true` when document point `(x, y)` lies inside at least one clip child.
    #[must_use]
    pub fn contains(&self, x: f32, y: f32) -> bool {
        if !x.is_finite() || !y.is_finite() {
            return false;
        }
        self.entries.iter().any(|entry| {
            let [a, b, c, d, e, f] = entry.inv_transform;
            let lx = a * x + c * y + e;
            let ly = b * x + d * y + f;
            if !lx.is_finite() || !ly.is_finite() {
                return false;
            }
            shape_contains(&entry.shape, lx, ly)
        })
    }
}

/// Resolve a compiled `<clipPath>` child list into document-space hit-test entries.
#[must_use]
pub fn resolve_svg_clip_region(
    children: &[SvgClipChild],
    doc_from_user: &SvgTransform,
) -> SvgClipRegion {
    let mut entries = Vec::with_capacity(children.len());
    for child in children {
        let total = doc_from_user.multiply(&child.transform);
        if let Some(inv_transform) = invert_affine(&total) {
            entries.push(SvgClipEntry {
                inv_transform,
                shape: child.shape.clone(),
            });
        }
    }
    SvgClipRegion { entries }
}

/// Extract a local `#id` fragment from a CSS `clip-path` value or SVG `clip-path` attribute.
#[must_use]
pub fn extract_svg_clip_id<'a>(
    dom_attr: Option<&'a str>,
    css_clip: &'a ClipPath,
) -> Option<&'a str> {
    if let ClipPath::Url(url) = css_clip {
        return url.trim().strip_prefix('#').filter(|s| !s.is_empty());
    }
    let raw = dom_attr?.trim();
    let inner = raw.strip_prefix("url(")?.strip_suffix(')')?.trim();
    let unquoted = inner.trim_matches('"').trim_matches('\'').trim();
    unquoted.strip_prefix('#').filter(|s| !s.is_empty())
}

/// Collect and compile all `<clipPath id="...">` definitions under `svg_root`.
///
/// `view_box_rect` is `(min_x, min_y, width, height)` for `transform-box: view-box`.
#[must_use]
pub fn compile_svg_clip_paths(
    dom: &SlabDom,
    svg_root: &NodeSlot,
    styles: &StyleMap,
    view_box_rect: (f32, f32, f32, f32),
) -> HashMap<String, Vec<SvgClipChild>> {
    let mut out = HashMap::new();
    collect_clip_paths(dom, svg_root, styles, view_box_rect, &mut out, 0);
    out
}

fn collect_clip_paths(
    dom: &SlabDom,
    node: &NodeSlot,
    styles: &StyleMap,
    view_box_rect: (f32, f32, f32, f32),
    out: &mut HashMap<String, Vec<SvgClipChild>>,
    depth: usize,
) {
    if depth > MAX_SVG_DEPTH {
        return;
    }
    let Some(tag) = node.tag() else {
        return;
    };
    if tag.eq_ignore_ascii_case("clippath") {
        if let Some(id) = node.attr("id")
            && !id.is_empty()
        {
            let parent_tf = resolve_element_transform(node, styles, view_box_rect, view_box_rect);
            let mut children = Vec::new();
            for &cid in &node.children {
                if let Some(child) = dom.get(cid)
                    && let Some(compiled) =
                        compile_clip_child(child, styles, &parent_tf, view_box_rect)
                {
                    children.push(compiled);
                }
            }
            out.insert(id.to_owned(), children);
        }
        return;
    }
    for &cid in &node.children {
        if let Some(child) = dom.get(cid) {
            collect_clip_paths(dom, child, styles, view_box_rect, out, depth + 1);
        }
    }
}

fn compile_clip_child(
    child: &NodeSlot,
    styles: &StyleMap,
    parent_tf: &SvgTransform,
    view_box_rect: (f32, f32, f32, f32),
) -> Option<SvgClipChild> {
    let tag = child.tag()?.to_ascii_lowercase();
    let (shape, bbox) = parse_clip_shape(child, &tag)?;
    let local_tf = resolve_element_transform(child, styles, bbox, view_box_rect);
    Some(SvgClipChild {
        transform: parent_tf.multiply(&local_tf),
        shape,
    })
}

fn resolve_element_transform(
    node: &NodeSlot,
    styles: &StyleMap,
    fill_box: (f32, f32, f32, f32),
    view_box: (f32, f32, f32, f32),
) -> SvgTransform {
    if let Some(style) = styles.get(&node.slot_index)
        && !style.transform_ops.is_empty()
    {
        return css_transform_for_svg(style, fill_box, view_box);
    }
    node.attr("transform")
        .map_or_else(SvgTransform::identity, parse_svg_transform)
}

fn css_transform_for_svg(
    style: &ComputedStyle,
    fill_box: (f32, f32, f32, f32),
    view_box: (f32, f32, f32, f32),
) -> SvgTransform {
    let is_fill_box = style
        .computed_colors
        .as_deref()
        .and_then(|m| m.get("transform-box"))
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("fill-box"));
    let (rx, ry, rw, rh) = if is_fill_box { fill_box } else { view_box };
    let m = compose_affine(
        &style.transform_ops,
        f64::from(rw),
        f64::from(rh),
        style.transform_origin,
    );
    let tf = SvgTransform::from_matrix(
        m[0] as f32,
        m[1] as f32,
        m[2] as f32,
        m[3] as f32,
        m[4] as f32,
        m[5] as f32,
    );
    if rx == 0.0 && ry == 0.0 {
        tf
    } else {
        SvgTransform::translate(rx, ry)
            .multiply(&tf)
            .multiply(&SvgTransform::translate(-rx, -ry))
    }
}

fn parse_clip_shape(node: &NodeSlot, tag: &str) -> Option<(SvgClipShape, (f32, f32, f32, f32))> {
    match tag {
        "rect" => {
            let x = parse_len(node.attr("x"), 0.0);
            let y = parse_len(node.attr("y"), 0.0);
            let width = parse_len(node.attr("width"), 0.0).max(0.0);
            let height = parse_len(node.attr("height"), 0.0).max(0.0);
            if width <= 0.0 || height <= 0.0 {
                return None;
            }
            Some((
                SvgClipShape::Rect {
                    x,
                    y,
                    width,
                    height,
                },
                (x, y, width, height),
            ))
        }
        "circle" => {
            let cx = parse_len(node.attr("cx"), 0.0);
            let cy = parse_len(node.attr("cy"), 0.0);
            let r = parse_len(node.attr("r"), 0.0).max(0.0);
            if r <= 0.0 {
                return None;
            }
            Some((
                SvgClipShape::Circle { cx, cy, r },
                (cx - r, cy - r, r * 2.0, r * 2.0),
            ))
        }
        "ellipse" => {
            let cx = parse_len(node.attr("cx"), 0.0);
            let cy = parse_len(node.attr("cy"), 0.0);
            let rx = parse_len(node.attr("rx"), 0.0).max(0.0);
            let ry = parse_len(node.attr("ry"), 0.0).max(0.0);
            if rx <= 0.0 || ry <= 0.0 {
                return None;
            }
            Some((
                SvgClipShape::Ellipse { cx, cy, rx, ry },
                (cx - rx, cy - ry, rx * 2.0, ry * 2.0),
            ))
        }
        "polygon" => {
            let nums = parse_number_list(node.attr("points")?);
            let mut pts = Vec::with_capacity(nums.len() / 2);
            for pair in nums.as_chunks::<2>().0 {
                pts.push((pair[0], pair[1]));
            }
            if pts.len() < 3 {
                return None;
            }
            let even_odd = is_evenodd(node);
            let bbox = points_bbox(std::slice::from_ref(&pts))?;
            Some((
                SvgClipShape::Path {
                    subpaths: vec![pts],
                    even_odd,
                },
                bbox,
            ))
        }
        "path" => {
            let subpaths = flatten_svg_path(&parse_svg_path(node.attr("d")?));
            let bbox = points_bbox(&subpaths)?;
            let even_odd = is_evenodd(node);
            Some((SvgClipShape::Path { subpaths, even_odd }, bbox))
        }
        _ => None,
    }
}

fn is_evenodd(node: &NodeSlot) -> bool {
    node.attr("clip-rule")
        .is_some_and(|r| r.trim().eq_ignore_ascii_case("evenodd"))
}

fn flatten_svg_path(segments: &[SvgPathSegment]) -> Vec<Vec<(f32, f32)>> {
    let mut subpaths = Vec::new();
    let mut cur = Vec::new();
    let mut last = (0.0f32, 0.0f32);
    for &seg in segments {
        match seg {
            SvgPathSegment::MoveTo { x, y } => {
                if cur.len() >= 3 {
                    subpaths.push(std::mem::take(&mut cur));
                } else {
                    cur.clear();
                }
                cur.push((x, y));
                last = (x, y);
            }
            SvgPathSegment::LineTo { x, y } => {
                cur.push((x, y));
                last = (x, y);
            }
            SvgPathSegment::QuadTo { x1, y1, x, y } => {
                for step in 1..=CURVE_STEPS {
                    let t = (step as f32) / (CURVE_STEPS as f32);
                    let u = 1.0 - t;
                    let px = u * u * last.0 + 2.0 * u * t * x1 + t * t * x;
                    let py = u * u * last.1 + 2.0 * u * t * y1 + t * t * y;
                    cur.push((px, py));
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
                for step in 1..=CURVE_STEPS {
                    let t = (step as f32) / (CURVE_STEPS as f32);
                    let u = 1.0 - t;
                    let px = u * u * u * last.0
                        + 3.0 * u * u * t * x1
                        + 3.0 * u * t * t * x2
                        + t * t * t * x;
                    let py = u * u * u * last.1
                        + 3.0 * u * u * t * y1
                        + 3.0 * u * t * t * y2
                        + t * t * t * y;
                    cur.push((px, py));
                }
                last = (x, y);
            }
            SvgPathSegment::Close => {
                if cur.len() >= 3 {
                    subpaths.push(std::mem::take(&mut cur));
                } else {
                    cur.clear();
                }
            }
        }
    }
    if cur.len() >= 3 {
        subpaths.push(cur);
    }
    subpaths
}

fn points_bbox(subpaths: &[Vec<(f32, f32)>]) -> Option<(f32, f32, f32, f32)> {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut any = false;
    for path in subpaths {
        for &(px, py) in path {
            if px.is_finite() && py.is_finite() {
                min_x = min_x.min(px);
                min_y = min_y.min(py);
                max_x = max_x.max(px);
                max_y = max_y.max(py);
                any = true;
            }
        }
    }
    any.then_some((
        min_x,
        min_y,
        (max_x - min_x).max(0.0),
        (max_y - min_y).max(0.0),
    ))
}

fn shape_contains(shape: &SvgClipShape, x: f32, y: f32) -> bool {
    match shape {
        SvgClipShape::Rect {
            x: rx,
            y: ry,
            width,
            height,
        } => x >= *rx && x < rx + width && y >= *ry && y < ry + height,
        SvgClipShape::Circle { cx, cy, r } => {
            let dx = x - cx;
            let dy = y - cy;
            dx * dx + dy * dy <= r * r
        }
        SvgClipShape::Ellipse { cx, cy, rx, ry } => {
            let dx = (x - cx) / rx;
            let dy = (y - cy) / ry;
            dx * dx + dy * dy <= 1.0
        }
        SvgClipShape::Path { subpaths, even_odd } => {
            if *even_odd {
                point_in_subpaths_evenodd(subpaths, x, y)
            } else {
                point_in_subpaths_nonzero(subpaths, x, y)
            }
        }
    }
}

fn point_in_subpaths_evenodd(subpaths: &[Vec<(f32, f32)>], x: f32, y: f32) -> bool {
    let mut inside = false;
    for path in subpaths {
        let len = path.len();
        if len < 3 {
            continue;
        }
        let mut j = len - 1;
        for i in 0..len {
            let (xi, yi) = path[i];
            let (xj, yj) = path[j];
            if ((yi > y) != (yj > y)) && (x < (xj - xi) * (y - yi) / (yj - yi) + xi) {
                inside = !inside;
            }
            j = i;
        }
    }
    inside
}

fn point_in_subpaths_nonzero(subpaths: &[Vec<(f32, f32)>], x: f32, y: f32) -> bool {
    let mut winding = 0i32;
    for path in subpaths {
        let len = path.len();
        if len < 3 {
            continue;
        }
        for i in 0..len {
            let (x1, y1) = path[i];
            let (x2, y2) = path[(i + 1) % len];
            if y1 <= y {
                if y2 > y && is_left(x1, y1, x2, y2, x, y) > 0.0 {
                    winding += 1;
                }
            } else if y2 <= y && is_left(x1, y1, x2, y2, x, y) < 0.0 {
                winding -= 1;
            }
        }
    }
    winding != 0
}

fn is_left(x1: f32, y1: f32, x2: f32, y2: f32, px: f32, py: f32) -> f32 {
    (x2 - x1) * (py - y1) - (px - x1) * (y2 - y1)
}

fn invert_affine(tf: &SvgTransform) -> Option<[f32; 6]> {
    let [a, b, c, d, e, f] = tf.matrix;
    let det = f64::from(a) * f64::from(d) - f64::from(b) * f64::from(c);
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let inv_det = 1.0 / det;
    let ia = f64::from(d) * inv_det;
    let ib = -f64::from(b) * inv_det;
    let ic = -f64::from(c) * inv_det;
    let id = f64::from(a) * inv_det;
    let ie = -(ia * f64::from(e) + ic * f64::from(f));
    let i_f = -(ib * f64::from(e) + id * f64::from(f));
    Some([
        ia as f32, ib as f32, ic as f32, id as f32, ie as f32, i_f as f32,
    ])
}

fn parse_len(raw: Option<&str>, default: f32) -> f32 {
    let Some(s) = raw else {
        return default;
    };
    let trimmed = s.trim();
    let num = trimmed.strip_suffix("px").unwrap_or(trimmed).trim();
    num.parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;

    #[test]
    fn clip_path_child_transform_origin_fill_box_and_attribute() {
        let html = r#"<!doctype html><html><body style="margin:0;">
            <style>
                #origin { transform: rotate(45deg); transform-origin: 100px 100px; }
                #fillbox { transform: rotate(45deg); transform-box: fill-box; transform-origin: center; }
            </style>
            <svg width="600" height="400">
                <clipPath id="clip-origin"><rect id="origin" x="50" y="50" width="100" height="100"/></clipPath>
                <clipPath id="clip-fillbox"><rect id="fillbox" x="250" y="50" width="100" height="100"/></clipPath>
                <clipPath id="clip-attr"><rect x="450" y="50" width="100" height="100" transform="rotate(45 500 100)"/></clipPath>
                <clipPath id="clip-multi"><rect x="50" y="250" width="100" height="100" transform="rotate(45 100 300)"/><rect x="0" y="390" width="1" height="1"/></clipPath>
            </svg>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let svg_slot = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(NodeSlot::tag) == Some("svg"))
            .expect("svg slot");
        let svg = dom.get(svg_slot).expect("svg node");
        let compiled = compile_svg_clip_paths(&dom, svg, &styles, (0.0, 0.0, 600.0, 400.0));
        let id_tf = SvgTransform::identity();

        for (name, cx, cy) in [
            ("clip-origin", 100.0, 100.0),
            ("clip-fillbox", 300.0, 100.0),
            ("clip-attr", 500.0, 100.0),
            ("clip-multi", 100.0, 300.0),
        ] {
            let children = compiled.get(name).expect("compiled clip");
            let region = resolve_svg_clip_region(children, &id_tf);
            assert!(
                region.contains(cx, cy - 65.0),
                "{name} inside rotated diamond"
            );
            assert!(
                !region.contains(cx - 45.0, cy - 45.0),
                "{name} outside rotated diamond"
            );
        }
        let multi = resolve_svg_clip_region(compiled.get("clip-multi").expect("multi"), &id_tf);
        assert!(multi.contains(0.5, 390.5), "second child included in union");
    }
}
