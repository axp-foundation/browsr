//! 3D transform and `preserve-3d` point mapping for `document.elementFromPoint`
//! and `document.elementsFromPoint`.

use crate::css::{
    Position, StyleMap, TransformStyle, compose_affine, compose_matrix3d_with_origin,
};
use crate::dom::{NO_NODE, SlabDom};
use crate::js::dom_index::{FxBuildHasher, FxHashMap};
use crate::layout::{LayoutBox, LayoutTree};

const IDENTITY: [f64; 16] = [
    1.0, 0.0, 0.0, 0.0, // col 0
    0.0, 1.0, 0.0, 0.0, // col 1
    0.0, 0.0, 1.0, 0.0, // col 2
    0.0, 0.0, 0.0, 1.0, // col 3
];

fn mul_mat4(a: [f64; 16], b: [f64; 16]) -> [f64; 16] {
    let mut out = [0.0f64; 16];
    for c in 0..4 {
        for r in 0..4 {
            out[c * 4 + r] = a[r] * b[c * 4]
                + a[4 + r] * b[c * 4 + 1]
                + a[8 + r] * b[c * 4 + 2]
                + a[12 + r] * b[c * 4 + 3];
        }
    }
    out
}

fn translate_mat4(x: f64, y: f64) -> [f64; 16] {
    let mut m = IDENTITY;
    m[12] = x;
    m[13] = y;
    m
}

/// Perspective projection matrix with distance `d` centered at `(ox, oy)`.
fn perspective_mat4(d: f64, ox: f64, oy: f64) -> [f64; 16] {
    let mut p = IDENTITY;
    p[11] = -1.0 / d;
    mul_mat4(
        translate_mat4(ox, oy),
        mul_mat4(p, translate_mat4(-ox, -oy)),
    )
}

/// Zero out column 2 (`z` input axis) so child 3D transforms flatten into parent `z = 0`.
fn flatten_z(mut m: [f64; 16]) -> [f64; 16] {
    m[8] = 0.0;
    m[9] = 0.0;
    m[10] = 0.0;
    m[11] = 0.0;
    m
}

/// Invert a 3x3 matrix stored in row-major order.
fn inv_mat3(m: [f64; 9]) -> Option<[f64; 9]> {
    let [a, b, c, d, e, f, g, h, i] = m;
    let c00 = e * i - f * h;
    let c01 = -(d * i - f * g);
    let c02 = d * h - e * g;
    let det = a * c00 + b * c01 + c * c02;
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    Some([
        c00 * inv,
        -(b * i - c * h) * inv,
        (b * f - c * e) * inv,
        c01 * inv,
        (a * i - c * g) * inv,
        -(a * f - c * d) * inv,
        c02 * inv,
        -(a * h - b * g) * inv,
        (a * e - b * d) * inv,
    ])
}

/// Test whether document-space point `(px, py)` hits local rect `[0, w) x [0, h)`
/// transformed by column-major 4x4 matrix `m`. Returns `Some(z_ndc)` on hit.
fn hit_test_plane(m: &[f64; 16], w: f64, h: f64, px: f64, py: f64) -> Option<f64> {
    // 2D homography induced by z = 0: [sx, sy, sw]^T = H * [lx, ly, 1]^T (row-major).
    let hom = [
        m[0], m[4], m[12], // row 0: sx
        m[1], m[5], m[13], // row 1: sy
        m[3], m[7], m[15], // row 2: sw
    ];
    let inv = inv_mat3(hom)?;
    let u = inv[0] * px + inv[1] * py + inv[2];
    let v = inv[3] * px + inv[4] * py + inv[5];
    let t = inv[6] * px + inv[7] * py + inv[8];
    if !t.is_finite() || t.abs() < 1e-12 {
        return None;
    }
    let lx = u / t;
    let ly = v / t;
    if lx < 0.0 || lx >= w || ly < 0.0 || ly >= h {
        return None;
    }
    let sw = m[3] * lx + m[7] * ly + m[15];
    if !sw.is_finite() || sw <= 1e-6 {
        return None;
    }
    let sz = m[2] * lx + m[6] * ly + m[14];
    Some(sz / sw)
}

fn has_any_transform_or_perspective(styles: &StyleMap, boxes: &[LayoutBox]) -> bool {
    boxes.iter().any(|b| {
        if b.is_text {
            return false;
        }
        styles.get(&b.slot_index).is_some_and(|s| {
            !s.transform_ops.is_empty()
                || s.perspective.is_some()
                || s.transform_style == TransformStyle::Preserve3d
        })
    })
}

/// Compute the accumulated 4x4 local-to-document matrix for `slot`.
fn accumulated_matrix(
    dom: &SlabDom,
    styles: &StyleMap,
    bounds_map: &FxHashMap<u32, (f64, f64, f64, f64)>,
    slot: u32,
) -> Option<[f64; 16]> {
    let mut chain = Vec::with_capacity(8);
    let mut cur = Some(slot);
    while let Some(id) = cur {
        if bounds_map.contains_key(&id) {
            chain.push(id);
        }
        cur = dom
            .get(id)
            .and_then(|n| (n.parent != NO_NODE).then_some(n.parent));
    }
    if chain.is_empty() {
        return None;
    }
    chain.reverse();

    let mut acc = IDENTITY;
    let mut parent_origin = (0.0f64, 0.0f64);
    let mut anc_tx = 0.0f64;
    let mut anc_ty = 0.0f64;
    for (idx, &id) in chain.iter().enumerate() {
        let (bx, by, w, h) = *bounds_map.get(&id)?;
        let style = styles.get(&id);
        if style.is_some_and(|s| s.position == Position::Fixed) {
            anc_tx = 0.0;
            anc_ty = 0.0;
        }
        let (tx, ty) = style
            .filter(|s| !s.transform_ops.is_empty())
            .map_or((0.0, 0.0), |s| {
                let m = compose_affine(&s.transform_ops, w, h, s.transform_origin);
                (
                    if m[4].is_finite() { m[4] } else { 0.0 },
                    if m[5].is_finite() { m[5] } else { 0.0 },
                )
            });
        anc_tx += tx;
        anc_ty += ty;
        let (x, y) = (bx - anc_tx, by - anc_ty);
        let dx = x - parent_origin.0;
        let dy = y - parent_origin.1;
        let local = style
            .filter(|s| !s.transform_ops.is_empty())
            .map_or(IDENTITY, |s| {
                compose_matrix3d_with_origin(&s.transform_ops, w, h, s.transform_origin)
            });
        let node_mat = mul_mat4(acc, mul_mat4(translate_mat4(dx, dy), local));
        if idx + 1 == chain.len() {
            return Some(node_mat);
        }
        let persp = style
            .and_then(|s| s.perspective)
            .filter(|d| d.is_finite() && *d > 0.0);
        acc = if let Some(d) = persp {
            mul_mat4(node_mat, perspective_mat4(f64::from(d), w * 0.5, h * 0.5))
        } else if style.is_some_and(|s| s.transform_style == TransformStyle::Preserve3d) {
            node_mat
        } else {
            flatten_z(node_mat)
        };
        parent_origin = (x, y);
    }
    Some(acc)
}

/// Return all visible element slots hit at `(x, y)` ordered topmost to bottommost,
/// accounting for CSS 3D transforms, `perspective`, and `transform-style: preserve-3d`.
pub(super) fn elements_from_point_3d(
    dom: &SlabDom,
    tree: &LayoutTree,
    styles: &StyleMap,
    x: f32,
    y: f32,
) -> Vec<u32> {
    let boxes = tree.boxes();
    if !has_any_transform_or_perspective(styles, boxes) {
        return tree.elements_from_point(x, y);
    }
    let mut bounds_map: FxHashMap<u32, (f64, f64, f64, f64)> =
        FxHashMap::with_capacity_and_hasher(boxes.len(), FxBuildHasher::default());
    for b in boxes {
        if !b.is_text {
            bounds_map.entry(b.slot_index).or_insert((
                f64::from(b.bounds.x),
                f64::from(b.bounds.y),
                f64::from(b.bounds.width),
                f64::from(b.bounds.height),
            ));
        }
    }
    let px = f64::from(x);
    let py = f64::from(y);
    let mut hits: Vec<(f64, usize, u32)> = Vec::new();
    for (paint_idx, b) in boxes.iter().enumerate() {
        if !b.visible || b.pointer_events_none || b.is_text {
            continue;
        }
        let Some(m) = accumulated_matrix(dom, styles, &bounds_map, b.slot_index) else {
            continue;
        };
        if let Some(z) = hit_test_plane(
            &m,
            f64::from(b.bounds.width),
            f64::from(b.bounds.height),
            px,
            py,
        ) {
            hits.push((z, paint_idx, b.slot_index));
        }
    }
    hits.sort_by(|a, b| {
        let a_flat = !styles
            .get(&a.2)
            .is_some_and(|s| s.transform_style == TransformStyle::Preserve3d);
        let b_flat = !styles
            .get(&b.2)
            .is_some_and(|s| s.transform_style == TransformStyle::Preserve3d);
        if a_flat && is_dom_ancestor(dom, a.2, b.2) {
            return std::cmp::Ordering::Greater;
        }
        if b_flat && is_dom_ancestor(dom, b.2, a.2) {
            return std::cmp::Ordering::Less;
        }
        if (b.0 - a.0).abs() > 1e-3 {
            b.0.total_cmp(&a.0)
        } else {
            b.1.cmp(&a.1)
        }
    });
    hits.into_iter().map(|(_, _, slot)| slot).collect()
}

fn is_dom_ancestor(dom: &SlabDom, anc: u32, desc: u32) -> bool {
    let mut cur = dom
        .get(desc)
        .and_then(|n| (n.parent != NO_NODE).then_some(n.parent));
    let mut guard = 0usize;
    while let Some(id) = cur {
        if id == anc {
            return true;
        }
        if guard > 256 {
            return false;
        }
        guard += 1;
        cur = dom
            .get(id)
            .and_then(|n| (n.parent != NO_NODE).then_some(n.parent));
    }
    false
}

/// Return the topmost visible element slot hit at `(x, y)` with 3D transform mapping.
pub(super) fn element_from_point_3d(
    dom: &SlabDom,
    tree: &LayoutTree,
    styles: &StyleMap,
    x: f32,
    y: f32,
) -> Option<u32> {
    if !has_any_transform_or_perspective(styles, tree.boxes()) {
        return tree.element_from_point(x, y);
    }
    elements_from_point_3d(dom, tree, styles, x, y)
        .into_iter()
        .next()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::{Viewport, compute_layout};

    fn id_of(dom: &SlabDom, slot: u32) -> Option<&str> {
        dom.get(slot).and_then(|n| n.attr("id"))
    }

    #[test]
    fn preserve_3d_rotate_y_perspective_point_mapping() {
        let html = r#"<!doctype html><html><body style="margin:0;border:1px solid black;">
            <div style="position:absolute;top:1px;left:1px;margin:20px;border:1px solid black;width:200px;height:200px;">
              <div id="gray" style="width:140px;height:140px;margin:20px;box-sizing:border-box;border:1px solid black;perspective:400px;">
                <div id="green" style="position:relative;width:100px;height:100px;padding:20px;margin:20px;box-sizing:border-box;border:1px solid black;transform-style:preserve-3d;transform:rotateY(-30deg);"></div>
              </div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());

        let hit =
            |x, y| element_from_point_3d(&dom, &tree, &styles, x, y).and_then(|s| id_of(&dom, s));
        assert_eq!(hit(64.0, 64.0), Some("gray"));
        assert_eq!(hit(176.0, 44.0), Some("gray"));
        assert_eq!(hit(64.0, 160.0), Some("gray"));
        assert_eq!(hit(176.0, 174.0), Some("gray"));
        assert_eq!(hit(76.0, 67.0), Some("green"));
        assert_eq!(hit(154.0, 61.0), Some("green"));
        assert_eq!(hit(76.0, 154.0), Some("green"));
        assert_eq!(hit(154.0, 160.0), Some("green"));
    }

    #[test]
    fn preserve_3d_nested_children_do_not_double_count_ancestor_translation() {
        let html = r#"<!doctype html><html><body style="margin:0;border:1px solid black;">
            <div style="position:absolute;top:1px;left:247px;margin:20px;border:1px solid black;width:200px;height:200px;">
              <div id="tm-gray" style="width:140px;height:140px;margin:20px;box-sizing:border-box;border:1px solid black;perspective:400px;">
                <div id="tm-green" style="position:relative;width:100px;height:100px;padding:20px;margin:20px;box-sizing:border-box;border:1px solid black;transform-style:preserve-3d;transform:rotateY(-30deg);">
                  <div id="tm-blue" style="width:90px;height:90px;box-sizing:border-box;border:1px solid black;"></div>
                </div>
              </div>
            </div>
            <div style="position:absolute;top:247px;left:1px;margin:20px;border:1px solid black;width:200px;height:200px;">
              <div id="bl-gray" style="width:140px;height:140px;margin:20px;box-sizing:border-box;border:1px solid black;perspective:400px;">
                <div id="bl-green" style="position:relative;width:100px;height:100px;padding:20px;margin:20px;box-sizing:border-box;border:1px solid black;transform-style:preserve-3d;transform:rotateY(-30deg);">
                  <div id="bl-yellow" style="position:relative;width:100px;height:100px;padding:20px;margin:20px;box-sizing:border-box;border:1px solid black;transform-style:preserve-3d;transform:translateZ(20px) rotateY(50deg);"></div>
                </div>
              </div>
            </div>
            <div style="position:absolute;top:247px;left:493px;margin:20px;border:1px solid black;width:200px;height:200px;">
              <div id="br-gray" style="width:140px;height:140px;margin:20px;box-sizing:border-box;border:1px solid black;perspective:400px;">
                <div id="br-green" style="position:relative;width:100px;height:100px;padding:20px;margin:20px;box-sizing:border-box;border:1px solid black;transform-style:preserve-3d;transform:rotateY(-30deg);">
                  <div id="br-yellow" style="position:relative;width:100px;height:100px;padding:20px;margin:20px;box-sizing:border-box;border:1px solid black;transform-style:preserve-3d;transform:translateZ(10px) rotateY(20deg);">
                    <div id="br-rose" style="position:relative;width:100px;height:100px;padding:20px;margin:20px;box-sizing:border-box;border:1px solid black;transform-style:flat;transform:rotateX(-20deg);">
                      <div id="br-blue" style="width:90px;height:90px;box-sizing:border-box;border:1px solid black;"></div>
                    </div>
                  </div>
                </div>
              </div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());

        let hit =
            |x, y| element_from_point_3d(&dom, &tree, &styles, x, y).and_then(|s| id_of(&dom, s));
        assert_eq!(hit(420.0, 174.0), Some("tm-gray"));
        assert_eq!(hit(337.0, 86.0), Some("tm-blue"));
        assert_eq!(hit(94.0, 351.0), Some("bl-yellow"));
        assert_eq!(hit(588.0, 354.0), Some("br-yellow"));
        assert_eq!(hit(632.0, 400.0), Some("br-rose"));
        assert_eq!(hit(656.0, 422.0), Some("br-blue"));
    }

    #[test]
    fn hit_test_plane_uses_half_open_right_and_bottom_bounds() {
        let m = translate_mat4(108.0, 208.0);
        assert!(hit_test_plane(&m, 50.0, 50.0, 108.0, 208.0).is_some());
        assert!(hit_test_plane(&m, 50.0, 50.0, 157.0, 257.0).is_some());
        assert!(hit_test_plane(&m, 50.0, 50.0, 158.0, 257.0).is_none());
        assert!(hit_test_plane(&m, 50.0, 50.0, 157.0, 258.0).is_none());
        assert!(hit_test_plane(&m, 50.0, 50.0, 158.0, 258.0).is_none());
    }
}
