//! CSSOM View Module layout geometry queries backed by [`LayoutTree`].

use super::entry::finite_or;
use super::tree::{LayoutBox, LayoutTree, Rect};

/// Resolve `[top, right, bottom, left]` used border widths for `b`.
fn box_border_widths(b: &LayoutBox) -> [f32; 4] {
    if let Some(eff) = b.effects.as_deref() {
        let sides = eff
            .border_sides
            .used_widths()
            .map(|w| finite_or(w, 0.0).max(0.0));
        if sides.iter().any(|&w| w > 0.0) {
            return sides;
        }
    }
    let bw = finite_or(b.border_width, 0.0).max(0.0);
    [bw, bw, bw, bw]
}

/// Maximum descendant traversal depth when computing scroll extents.
const MAX_SCROLL_DEPTH: usize = 256;

/// Element `offset*` metrics relative to its nearest positioned ancestor (`offsetParent`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct OffsetMetrics {
    /// Vertical distance from `offsetParent`'s padding edge in CSS pixels.
    pub offset_top: f32,
    /// Horizontal distance from `offsetParent`'s padding edge in CSS pixels.
    pub offset_left: f32,
    /// Border-box width in CSS pixels.
    pub offset_width: f32,
    /// Border-box height in CSS pixels.
    pub offset_height: f32,
    /// Slot index of the nearest positioned ancestor, if any.
    pub offset_parent_slot: Option<u32>,
}

/// Element `client*` metrics describing the border width and inner padding-box dimensions.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ClientMetrics {
    /// Top border thickness in CSS pixels.
    pub client_top: f32,
    /// Left border thickness in CSS pixels.
    pub client_left: f32,
    /// Inner width excluding borders in CSS pixels.
    pub client_width: f32,
    /// Inner height excluding borders in CSS pixels.
    pub client_height: f32,
}

/// Element `scroll*` metrics describing the scrollable content dimensions.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ScrollMetrics {
    /// Scrollable width in CSS pixels (at least `client_width`).
    pub scroll_width: f32,
    /// Scrollable height in CSS pixels (at least `client_height`).
    pub scroll_height: f32,
}

impl LayoutTree {
    /// Return the viewport-relative border-box rectangle (`getBoundingClientRect`) for `slot`.
    #[must_use]
    pub fn bounding_client_rect(&self, slot: u32, scroll_x: f32, scroll_y: f32) -> Option<Rect> {
        let b = self.get(slot)?;
        let sx = finite_or(scroll_x, 0.0);
        let sy = finite_or(scroll_y, 0.0);
        Some(Rect {
            x: b.bounds.x - sx,
            y: b.bounds.y - sy,
            width: b.bounds.width,
            height: b.bounds.height,
        })
    }

    /// Return `offsetTop`, `offsetLeft`, `offsetWidth`, `offsetHeight`, and `offsetParent` for `slot`.
    #[must_use]
    pub fn offset_metrics(&self, slot: u32) -> Option<OffsetMetrics> {
        let b = self.get(slot)?;
        let (offset_left, offset_top) = if let Some(parent_slot) = b.offset_parent_slot
            && let Some(op) = self.get(parent_slot)
        {
            let [op_t, _, _, op_l] = box_border_widths(op);
            (
                b.bounds.x - (op.bounds.x + op_l),
                b.bounds.y - (op.bounds.y + op_t),
            )
        } else {
            (b.bounds.x, b.bounds.y)
        };
        let (scrolled_x, scrolled_y) = self.scrolled_within(slot, b.offset_parent_slot);
        Some(OffsetMetrics {
            offset_top: (offset_top + scrolled_y).round(),
            offset_left: (offset_left + scrolled_x).round(),
            offset_width: b.bounds.width.round(),
            offset_height: b.bounds.height.round(),
            offset_parent_slot: b.offset_parent_slot,
        })
    }

    /// Return how far the elements around `slot`, up to `outer`, scrolled it.
    fn scrolled_within(&self, slot: u32, outer: Option<u32>) -> (f32, f32) {
        let mut moved = (0.0, 0.0);
        for (area_slot, area) in self.scroll_areas_around(slot) {
            // Areas around `outer` move both elements.
            if outer.is_some_and(|o| {
                area_slot != o
                    && self
                        .scroll_areas_around(o)
                        .iter()
                        .any(|(slot, _)| *slot == area_slot)
            }) {
                break;
            }
            if area_slot != slot {
                moved.0 += area.offset.0;
                moved.1 += area.offset.1;
            }
        }
        moved
    }

    /// Return `clientTop`, `clientLeft`, `clientWidth`, and `clientHeight` for `slot`.
    #[must_use]
    pub fn client_metrics(&self, slot: u32) -> Option<ClientMetrics> {
        let b = self.get(slot)?;
        let [bt, br, bb, bl] = box_border_widths(b);
        Some(ClientMetrics {
            client_top: bt,
            client_left: bl,
            client_width: (b.bounds.width - bl - br).max(0.0),
            client_height: (b.bounds.height - bt - bb).max(0.0),
        })
    }

    pub(super) fn with_used_end_margins(mut self, styles: &crate::css::StyleMap) -> Self {
        let vp = self.viewport();
        let mut margins = crate::opentype_cache::FxHashMap::default();
        for b in self.boxes() {
            if let Some(mr) = self.used_end_margin_for_box(b, styles, vp) {
                margins.insert(b.slot_index, mr);
            }
        }
        self.set_scroll_end_margins(margins);
        self
    }

    fn used_end_margin_for_box(
        &self,
        b: &LayoutBox,
        styles: &crate::css::StyleMap,
        vp: super::tree::Viewport,
    ) -> Option<f32> {
        use crate::css::{Display, Overflow, Position};
        if b.is_text || b.is_pseudo {
            return None;
        }
        let pslot = b.parent_slot?;
        let pstyle = styles.get(&pslot)?;
        let is_scroll =
            |ov: Overflow| matches!(ov, Overflow::Auto | Overflow::Scroll | Overflow::Hidden);
        if !is_scroll(pstyle.overflow_x) && !is_scroll(pstyle.overflow_y) {
            return None;
        }
        let cstyle = styles.get(&b.slot_index)?;
        if matches!(cstyle.position, Position::Absolute | Position::Fixed)
            || cstyle.display == Display::Inline
            || cstyle.margin_auto.right
        {
            return None;
        }
        let pbox = self.get(pslot)?;
        let [_, br, _, bl] = box_border_widths(pbox);
        let pad_base = (pbox.bounds.width - bl - br).max(0.0);
        let pad_r = pstyle.padding_lengths[1]
            .resolve_with_viewport(pad_base, vp.width, vp.height)
            .unwrap_or(0.0)
            .max(0.0);
        let pad_l = pstyle.padding_lengths[3]
            .resolve_with_viewport(pad_base, vp.width, vp.height)
            .unwrap_or(0.0)
            .max(0.0);
        let cb_w = (pad_base - pad_l - pad_r).max(0.0);
        let mr = cstyle.margin_lengths[1].resolve_with_viewport(cb_w, vp.width, vp.height)?;
        (mr.is_finite() && mr > 0.0).then_some(mr)
    }

    /// Return `scrollWidth` and `scrollHeight` for `slot`, accounting for overflowing descendants.
    #[must_use]
    pub fn scroll_metrics(&self, slot: u32) -> Option<ScrollMetrics> {
        if let Some(area) = self.scroll_area(slot) {
            return Some(ScrollMetrics {
                scroll_width: area.content.0,
                scroll_height: area.content.1,
            });
        }
        let b = self.get(slot)?;
        let [bt, br, bb, bl] = box_border_widths(b);
        let origin_x = b.bounds.x + bl;
        let origin_y = b.bounds.y + bt;
        let mut max_w = (b.bounds.width - bl - br).max(0.0);
        let mut max_h = (b.bounds.height - bt - bb).max(0.0);
        let own_oh = self.scroll_overflow_height(slot) - bt - bb;
        if own_oh.is_finite() && own_oh > max_h {
            max_h = own_oh;
        }

        let index = self.child_index();
        if index.first_child(slot).is_none() {
            return Some(ScrollMetrics {
                scroll_width: max_w,
                scroll_height: max_h,
            });
        }

        let boxes = self.boxes();
        let mut stack: Vec<(u32, usize)> = vec![(slot, 0)];
        let mut visited: crate::opentype_cache::FxHashMap<u32, ()> =
            crate::opentype_cache::FxHashMap::default();
        visited.insert(slot, ());

        while let Some((curr, depth)) = stack.pop() {
            if depth >= MAX_SCROLL_DEPTH {
                continue;
            }
            let mut cur_child = index.first_child(curr);
            while let Some(child_idx) = cur_child {
                cur_child = index.next_sibling(child_idx);
                let Some(child) = boxes.get(child_idx) else {
                    continue;
                };
                if visited.insert(child.slot_index, ()).is_some() {
                    continue;
                }
                let right =
                    child.bounds.x + child.bounds.width + self.scroll_end_margin(child.slot_index)
                        - origin_x;
                let bottom = child.bounds.y + child.bounds.height - origin_y;
                if right.is_finite() && right > max_w {
                    max_w = right;
                }
                if bottom.is_finite() && bottom > max_h {
                    max_h = bottom;
                }
                if index.first_child(child.slot_index).is_some()
                    && self.scroll_area(child.slot_index).is_none()
                {
                    stack.push((child.slot_index, depth + 1));
                }
            }
        }

        Some(ScrollMetrics {
            scroll_width: max_w,
            scroll_height: max_h,
        })
    }

    /// Return the topmost visible element slot at `(x, y)` in document coordinates.
    #[must_use]
    pub fn element_from_point(&self, x: f32, y: f32) -> Option<u32> {
        self.boxes().iter().rev().find_map(|b| {
            if !b.visible || b.pointer_events_none || b.is_text {
                return None;
            }
            if let Some(clip) = b.clip_rect
                && !clip.contains(x, y)
            {
                return None;
            }
            if !b.clip_shapes_contain(x, y) {
                return None;
            }
            b.bounds.contains(x, y).then_some(b.slot_index)
        })
    }

    /// Return all visible element slots at `(x, y)` ordered from topmost to bottommost.
    #[must_use]
    pub fn elements_from_point(&self, x: f32, y: f32) -> Vec<u32> {
        self.boxes()
            .iter()
            .rev()
            .filter_map(|b| {
                if !b.visible || b.pointer_events_none || b.is_text {
                    return None;
                }
                if let Some(clip) = b.clip_rect
                    && !clip.contains(x, y)
                {
                    return None;
                }
                if !b.clip_shapes_contain(x, y) {
                    return None;
                }
                b.bounds.contains(x, y).then_some(b.slot_index)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::{Viewport, compute_layout};

    fn find_slot_by_id(dom: &crate::dom::SlabDom, id: &str) -> u32 {
        (0..dom.len() as u32)
            .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some(id))
            .expect("slot with id")
    }

    #[test]
    fn bounding_offset_client_and_scroll_metrics() {
        let html = r#"<!doctype html><html><body style="margin:0;padding:0;">
            <div id="parent" style="position:relative;left:20px;top:10px;width:200px;height:100px;border:4px solid #000;">
                <div id="child" style="position:absolute;left:30px;top:15px;width:260px;height:180px;"></div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());

        let parent = find_slot_by_id(&dom, "parent");
        let child = find_slot_by_id(&dom, "child");

        let bcr = layout
            .bounding_client_rect(parent, 5.0, 3.0)
            .expect("parent bcr");
        assert_eq!(bcr.x, 15.0);
        assert_eq!(bcr.y, 7.0);
        assert_eq!(bcr.width, 208.0);
        assert_eq!(bcr.height, 108.0);

        let cm = layout.client_metrics(parent).expect("parent client");
        assert_eq!(cm.client_top, 4.0);
        assert_eq!(cm.client_left, 4.0);
        assert_eq!(cm.client_width, 200.0);
        assert_eq!(cm.client_height, 100.0);

        let om = layout.offset_metrics(child).expect("child offset");
        assert_eq!(om.offset_parent_slot, Some(parent));
        assert_eq!(om.offset_width, 260.0);
        assert_eq!(om.offset_height, 180.0);

        let sm = layout.scroll_metrics(parent).expect("parent scroll");
        assert!(sm.scroll_width >= 260.0);
        assert!(sm.scroll_height >= 180.0);
    }

    #[test]
    fn client_and_offset_metrics_use_per_side_border_widths() {
        let html = r#"<!doctype html><html><body style="margin:0;padding:0;">
            <div id="cb" style="position:relative;width:368px;height:184px;padding:8px 16px;border-width:16px 32px;border-style:solid;">
                <div id="abs" style="position:absolute;left:10px;top:20px;width:50px;height:50px;"></div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());

        let cb = find_slot_by_id(&dom, "cb");
        let abs = find_slot_by_id(&dom, "abs");

        let cm = layout.client_metrics(cb).expect("cb client");
        assert_eq!(cm.client_top, 16.0);
        assert_eq!(cm.client_left, 32.0);
        assert_eq!(cm.client_width, 400.0);
        assert_eq!(cm.client_height, 200.0);

        let om = layout.offset_metrics(abs).expect("abs offset");
        assert_eq!(om.offset_left, 10.0);
        assert_eq!(om.offset_top, 20.0);
    }

    #[test]
    fn element_and_elements_from_point_respect_stacking_and_pointer_events() {
        let html = r#"<!doctype html><html><body style="margin:0;">
            <div id="low" style="position:absolute;left:0;top:0;width:100px;height:100px;z-index:1;"></div>
            <div id="high" style="position:absolute;left:0;top:0;width:100px;height:100px;z-index:5;"></div>
            <div id="pass" style="position:absolute;left:0;top:0;width:100px;height:100px;z-index:10;pointer-events:none;"></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());

        let low = find_slot_by_id(&dom, "low");
        let high = find_slot_by_id(&dom, "high");
        let pass = find_slot_by_id(&dom, "pass");

        assert_eq!(layout.element_from_point(10.0, 10.0), Some(high));
        let stack = layout.elements_from_point(10.0, 10.0);
        let high_pos = stack
            .iter()
            .position(|&s| s == high)
            .expect("high in stack");
        let low_pos = stack.iter().position(|&s| s == low).expect("low in stack");
        assert!(high_pos < low_pos);
        assert!(!stack.contains(&pass));
        assert_eq!(layout.element_from_point(5000.0, 5000.0), None);
    }

    #[test]
    fn svg_clip_path_child_transform_origin_hittest() {
        let html = r#"<!doctype html><html><body style="margin:0;">
            <style>
            body { margin: 0; }
            svg { display: block; }
            #origin { transform: rotate(45deg); transform-origin: 100px 100px; }
            #fillbox { transform: rotate(45deg); transform-box: fill-box; transform-origin: center; }
            #origin-multi { transform: rotate(45deg); transform-origin: 100px 300px; }
            #fillbox-multi { transform: rotate(45deg); transform-box: fill-box; transform-origin: center; }
            </style>
            <svg width="600" height="400">
              <clipPath id="clip-origin"><rect id="origin" x="50" y="50" width="100" height="100"/></clipPath>
              <clipPath id="clip-fillbox"><rect id="fillbox" x="250" y="50" width="100" height="100"/></clipPath>
              <clipPath id="clip-origin-multi"><rect id="origin-multi" x="50" y="250" width="100" height="100"/><rect x="0" y="390" width="1" height="1"/></clipPath>
              <clipPath id="clip-fillbox-multi"><rect id="fillbox-multi" x="250" y="250" width="100" height="100"/><rect x="200" y="390" width="1" height="1"/></clipPath>
              <clipPath id="clip-attribute"><rect x="450" y="50" width="100" height="100" transform="rotate(45 500 100)"/></clipPath>
              <clipPath id="clip-attribute-multi"><rect x="450" y="250" width="100" height="100" transform="rotate(45 500 300)"/><rect x="400" y="390" width="1" height="1"/></clipPath>
              <rect id="target-origin" width="200" height="200" fill="green" clip-path="url(#clip-origin)"/>
              <rect id="target-fillbox" x="200" width="200" height="200" fill="green" clip-path="url(#clip-fillbox)"/>
              <rect id="target-origin-multi" y="200" width="200" height="200" fill="green" clip-path="url(#clip-origin-multi)"/>
              <rect id="target-fillbox-multi" x="200" y="200" width="200" height="200" fill="green" clip-path="url(#clip-fillbox-multi)"/>
              <rect id="target-attribute" x="400" width="200" height="200" fill="green" clip-path="url(#clip-attribute)"/>
              <rect id="target-attribute-multi" x="400" y="200" width="200" height="200" fill="green" clip-path="url(#clip-attribute-multi)"/>
            </svg>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());

        for (name, cx, cy) in [
            ("origin", 100.0, 100.0),
            ("fillbox", 300.0, 100.0),
            ("origin-multi", 100.0, 300.0),
            ("fillbox-multi", 300.0, 300.0),
            ("attribute", 500.0, 100.0),
            ("attribute-multi", 500.0, 300.0),
        ] {
            let target = find_slot_by_id(&dom, &format!("target-{name}"));
            assert_eq!(
                layout.element_from_point(cx, cy - 65.0),
                Some(target),
                "{name}: inside rotated clip hits target"
            );
            assert_ne!(
                layout.element_from_point(cx - 45.0, cy - 45.0),
                Some(target),
                "{name}: outside rotated clip misses target"
            );
        }
    }

    #[test]
    fn scroll_width_over_constrained_block_in_inline_and_used_end_margin() {
        let html = r#"<!doctype html><html><body style="margin:0;padding:0;">
            <style>
            .host { width: 100px; height: 50px; overflow: hidden; }
            .child { width: 150px; height: 20px; margin-right: 20px; }
            </style>
            <div class="host" id="overConstrained">
                <div>text<span><div class="child"></div></span></div>
            </div>
            <div class="host" id="marginIsUsed">text<div class="child"></div></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());

        let over = find_slot_by_id(&dom, "overConstrained");
        let used = find_slot_by_id(&dom, "marginIsUsed");
        assert_eq!(
            layout
                .scroll_metrics(over)
                .expect("over scroll")
                .scroll_width,
            150.0
        );
        assert_eq!(
            layout
                .scroll_metrics(used)
                .expect("used scroll")
                .scroll_width,
            170.0
        );
    }

    #[test]
    fn scroll_width_grid_item_margin_inline_end_respects_scroll_container() {
        let html = r#"<!doctype html><html><body style="margin:0;padding:0;">
            <style>
            .g { width: 100px; height: 100px; display: grid; }
            .i { width: 50px; height: 50px; margin-inline-end: 950px; }
            </style>
            <div class="g" id="clip" style="overflow: clip;"><div class="i"></div></div>
            <div class="g" id="vis_hid" style="overflow-x: visible; overflow-y: hidden;"><div class="i"></div></div>
            <div class="g" id="vis_auto" style="overflow-x: visible; overflow-y: auto;"><div class="i"></div></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());

        assert_eq!(
            layout
                .scroll_metrics(find_slot_by_id(&dom, "clip"))
                .expect("clip")
                .scroll_width,
            100.0
        );
        assert_eq!(
            layout
                .scroll_metrics(find_slot_by_id(&dom, "vis_hid"))
                .expect("vis_hid")
                .scroll_width,
            1000.0
        );
        let mixed = find_slot_by_id(&dom, "vis_hid");
        let mixed = styles.get(&mixed).expect("style");
        assert_eq!(mixed.overflow_x, crate::css::Overflow::Auto);
        assert_eq!(
            layout
                .scroll_metrics(find_slot_by_id(&dom, "vis_auto"))
                .expect("vis_auto")
                .scroll_width,
            1000.0
        );
    }

    #[test]
    fn scroll_height_includes_end_self_collapsing_block_margins() {
        let html = r#"<!doctype html><html><body style="margin:0;padding:0;">
            <div id="t1" style="width:100px;height:100px;overflow:scroll;">
                <div style="width:50px;height:100px;margin-bottom:10px;"></div>
                <div></div>
            </div>
            <div id="t2" style="width:100px;height:100px;overflow:scroll;">
                <div style="width:50px;height:100px;margin-bottom:10px;"></div>
                <div style="margin-bottom:50px;"></div>
            </div>
            <div id="t3" style="width:100px;height:100px;overflow:scroll;">
                <div style="width:50px;height:100px;margin-bottom:30px;"></div>
                <div style="margin-bottom:100px;"><div style="margin-top:-20px;"></div></div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());

        assert_eq!(
            layout
                .scroll_metrics(find_slot_by_id(&dom, "t1"))
                .expect("t1")
                .scroll_height,
            110.0
        );
        assert_eq!(
            layout
                .scroll_metrics(find_slot_by_id(&dom, "t2"))
                .expect("t2")
                .scroll_height,
            150.0
        );
        assert_eq!(
            layout
                .scroll_metrics(find_slot_by_id(&dom, "t3"))
                .expect("t3")
                .scroll_height,
            180.0
        );
    }

    #[test]
    fn relpos_percentage_offset_inline_with_and_without_sibling_block() {
        let html = r#"<!doctype html><html><body style="margin:0;padding:0;">
            <div id="c1" style="width:400px;height:500px;">
                <span style="position:relative;top:-5%"><img id="i1" style="width:100px;height:40px"></span>
                <div></div>
            </div>
            <div id="c2" style="width:400px;height:500px;">
                <span style="position:relative;top:-5%"><img id="i2" style="width:100px;height:40px"></span>
            </div>
            <div id="c3" style="width:400px;height:500px;">
                <span style="position:relative;left:10%"><img id="i3" style="width:100px;height:40px"></span>
                <div></div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());

        let c1 = layout.get(find_slot_by_id(&dom, "c1")).expect("c1").bounds;
        let i1 = layout.get(find_slot_by_id(&dom, "i1")).expect("i1").bounds;
        let c2 = layout.get(find_slot_by_id(&dom, "c2")).expect("c2").bounds;
        let i2 = layout.get(find_slot_by_id(&dom, "i2")).expect("i2").bounds;
        let c3 = layout.get(find_slot_by_id(&dom, "c3")).expect("c3").bounds;
        let i3 = layout.get(find_slot_by_id(&dom, "i3")).expect("i3").bounds;
        assert_eq!(i1.y - c1.y, -25.0);
        assert_eq!(i2.y - c2.y, -25.0);
        assert_eq!(i3.x - c3.x, 40.0);
    }

    #[test]
    fn orthogonal_inline_with_border_shrink_to_fit_width() {
        let html = r#"<!doctype html><html><body style="margin:0;padding:0;font-size:20px;line-height:1;">
            <div style="display:inline-block;">
                <span id="t" style="height:3em;writing-mode:vertical-rl;border-right:10px solid blue;">HHH</span>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());

        let t = layout.get(find_slot_by_id(&dom, "t")).expect("t").bounds;
        assert!(
            t.width <= 40.2,
            "expected vertical inline box width <= 40.2, got {}",
            t.width
        );
    }
}
