//! Bounded last-remembered-size cache for CSS `contain-intrinsic-size: auto`.

use std::cell::RefCell;
use std::collections::HashMap;

use crate::css::{ComputedStyle, Display, Length};
use crate::dom::{NO_NODE, NodeSlot, SlabDom};

use super::taffy_style::{BoxInsets, content_to_style_px};

const MAX_REMEMBERED_SIZES: usize = 4096;

type CisKey = (usize, u32, u32);
type CisVal = (Option<f32>, Option<f32>);

thread_local! {
    static LAST_REMEMBERED_SIZE: RefCell<HashMap<CisKey, CisVal>> = Default::default();
}

/// Remove entries belonging to `dom` whose slot is freed or disconnected from the document.
pub(super) fn prune_disconnected_cis(dom: &SlabDom) {
    let dom_ptr = dom as *const SlabDom as usize;
    LAST_REMEMBERED_SIZE.with(|cell| {
        cell.borrow_mut().retain(|&(ptr, slot_idx, generation), _| {
            ptr != dom_ptr || cis_connected(dom, slot_idx, generation)
        });
    });
}

fn cis_connected(dom: &SlabDom, slot_idx: u32, generation: u32) -> bool {
    if dom.get_checked(slot_idx, generation).is_none() {
        return false;
    }
    let (doc, mut cur) = (dom.document_slot(), slot_idx);
    for _ in 0..=dom.len() {
        if cur == doc {
            return true;
        }
        let Some(slot) = dom.get(cur) else {
            return false;
        };
        cur = if slot.parent != NO_NODE {
            slot.parent
        } else {
            let Some(host) = slot.shadow_host else {
                return false;
            };
            host
        };
    }
    false
}

/// Override `out.size` with the last remembered logical content-box size when size-contained.
pub(super) fn apply_remembered_cis(
    dom: &SlabDom,
    slot: &NodeSlot,
    style: &ComputedStyle,
    out: &mut taffy::Style,
) {
    if !style.is_size_contained() {
        return;
    }
    let key = (
        dom as *const SlabDom as usize,
        slot.slot_index,
        slot.generation,
    );
    let Some((inl, blk)) = LAST_REMEMBERED_SIZE.with(|cell| cell.borrow().get(&key).copied())
    else {
        return;
    };
    let (rw, rh) = if style.writing_mode.is_vertical() {
        (blk, inl)
    } else {
        (inl, blk)
    };
    let insets = BoxInsets::of(style);
    if style.width == Length::Auto
        && style.contain_intrinsic_width.is_auto()
        && let Some(w) = rw
    {
        out.size.width = taffy::Dimension::length(content_to_style_px(w, insets.x, style));
    }
    if style.height == Length::Auto
        && style.contain_intrinsic_height.is_auto()
        && let Some(h) = rh
    {
        out.size.height = taffy::Dimension::length(content_to_style_px(h, insets.y, style));
    }
}

/// Record the logical content-box size for `auto` axes, or clear axes that lost `auto`.
pub(super) fn record_remembered_cis(
    dom: &SlabDom,
    slot: &NodeSlot,
    style: &ComputedStyle,
    border_box_w: f32,
    border_box_h: f32,
) {
    let key = (
        dom as *const SlabDom as usize,
        slot.slot_index,
        slot.generation,
    );
    let aw = style.contain_intrinsic_width.is_auto();
    let ah = style.contain_intrinsic_height.is_auto();
    let (ai, ab) = if style.writing_mode.is_vertical() {
        (ah, aw)
    } else {
        (aw, ah)
    };
    LAST_REMEMBERED_SIZE.with(|cell| {
        let mut map = cell.borrow_mut();
        if !ai && !ab {
            map.remove(&key);
            return;
        }
        if style.display == Display::Inline {
            return;
        }
        if style.is_size_contained() {
            if let Some(entry) = map.get_mut(&key) {
                if !ai {
                    entry.0 = None;
                }
                if !ab {
                    entry.1 = None;
                }
                if entry.0.is_none() && entry.1.is_none() {
                    map.remove(&key);
                }
            }
            return;
        }
        let insets = BoxInsets::of(style);
        let cw = (border_box_w - insets.x).max(0.0);
        let ch = (border_box_h - insets.y).max(0.0);
        let (ci, cb) = if style.writing_mode.is_vertical() {
            (ch, cw)
        } else {
            (cw, ch)
        };
        if !map.contains_key(&key)
            && map.len() >= MAX_REMEMBERED_SIZES
            && let Some(&old) = map.keys().next()
        {
            map.remove(&old);
        }
        map.insert(key, (ai.then_some(ci), ab.then_some(cb)));
    });
}

#[cfg(test)]
mod tests {
    use crate::css::compute_styles;
    use crate::dom::{SlabDom, parse_html_chunked};
    use crate::layout::{Viewport, compute_layout};

    fn slot_by_id(dom: &SlabDom, id: &str) -> u32 {
        (0..dom.len() as u32)
            .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some(id))
            .expect("slot with id")
    }

    fn size_of(dom: &SlabDom, id: &str) -> (f32, f32) {
        let styles = compute_styles(dom);
        let tree = compute_layout(dom, &styles, Viewport::default());
        let b = tree.get(slot_by_id(dom, id)).expect("layout box");
        (b.bounds.width, b.bounds.height)
    }

    #[test]
    fn cis_auto_remembers_logical_size_and_clears_on_loss_or_disconnect() {
        let html = r#"<!doctype html><html><body>
            <div id="p"><div id="t" style="width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;content-visibility:hidden;"><div id="c" style="width:100px;height:50px;"></div></div></div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let p = slot_by_id(&dom, "p");
        let t = slot_by_id(&dom, "t");
        let c = slot_by_id(&dom, "c");

        assert_eq!(size_of(&dom, "t"), (1.0, 2.0));

        dom.get_mut(t).expect("t").set_attr(
            "style",
            "width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;"
                .to_string(),
        );
        assert_eq!(size_of(&dom, "t"), (100.0, 50.0));

        dom.get_mut(t).expect("t").set_attr(
            "style",
            "width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;content-visibility:hidden;"
                .to_string(),
        );
        dom.get_mut(c)
            .expect("c")
            .set_attr("style", "width:75px;height:25px;".to_string());
        assert_eq!(size_of(&dom, "t"), (100.0, 50.0));

        dom.get_mut(t).expect("t").set_attr(
            "style",
            "width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;content-visibility:hidden;writing-mode:vertical-lr;"
                .to_string(),
        );
        assert_eq!(size_of(&dom, "t"), (50.0, 100.0));

        // Losing cis:auto clears the remembered size.
        dom.get_mut(t).expect("t").set_attr(
            "style",
            "width:max-content;height:max-content;content-visibility:hidden;".to_string(),
        );
        assert_eq!(size_of(&dom, "t"), (0.0, 0.0));
        dom.get_mut(t).expect("t").set_attr(
            "style",
            "width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;content-visibility:hidden;"
                .to_string(),
        );
        assert_eq!(size_of(&dom, "t"), (1.0, 2.0));

        // Re-record 0x0 and verify it overrides fallback.
        dom.get_mut(c)
            .expect("c")
            .set_attr("style", "width:0;height:0;".to_string());
        dom.get_mut(t).expect("t").set_attr(
            "style",
            "width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;"
                .to_string(),
        );
        assert_eq!(size_of(&dom, "t"), (0.0, 0.0));
        dom.get_mut(c)
            .expect("c")
            .set_attr("style", "width:100px;height:50px;".to_string());
        dom.get_mut(t).expect("t").set_attr(
            "style",
            "width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;content-visibility:hidden;"
                .to_string(),
        );
        assert_eq!(size_of(&dom, "t"), (0.0, 0.0));

        // Disconnect clears remembered size.
        dom.detach(t);
        let styles = compute_styles(&dom);
        let _ = compute_layout(&dom, &styles, Viewport::default());
        dom.append_child(p, t);
        assert_eq!(size_of(&dom, "t"), (1.0, 2.0));
    }

    #[test]
    fn cis_auto_survives_becoming_inline() {
        let html = r#"<!doctype html><html><body>
            <div id="t" style="width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;"><div id="c" style="width:100px;height:50px;"></div></div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let t = slot_by_id(&dom, "t");
        let c = slot_by_id(&dom, "c");

        assert_eq!(size_of(&dom, "t"), (100.0, 50.0));

        // Becoming non-atomic inline must not overwrite the remembered size with 0x0.
        dom.get_mut(t).expect("t").set_attr(
            "style",
            "display:inline;width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;"
                .to_string(),
        );
        let _ = size_of(&dom, "t");

        dom.get_mut(c)
            .expect("c")
            .set_attr("style", "width:0;height:0;".to_string());
        dom.get_mut(t).expect("t").set_attr(
            "style",
            "width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;content-visibility:hidden;"
                .to_string(),
        );
        assert_eq!(size_of(&dom, "t"), (100.0, 50.0));

        // After leaving inline and laying out normally at 0x0, 0x0 becomes the remembered size.
        dom.get_mut(t).expect("t").set_attr(
            "style",
            "width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;"
                .to_string(),
        );
        assert_eq!(size_of(&dom, "t"), (0.0, 0.0));
        dom.get_mut(c)
            .expect("c")
            .set_attr("style", "width:100px;height:50px;".to_string());
        dom.get_mut(t).expect("t").set_attr(
            "style",
            "width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;content-visibility:hidden;"
                .to_string(),
        );
        assert_eq!(size_of(&dom, "t"), (0.0, 0.0));
    }
}
