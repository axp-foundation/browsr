//! Bounded last-remembered-size cache for CSS `contain-intrinsic-size: auto`.

use std::cell::RefCell;
use std::collections::HashMap;

use crate::css::{ComputedStyle, ContainIntrinsicAxis, Display, Length, StyleMap};
use crate::dom::{NO_NODE, NodeSlot, SlabDom};

use super::taffy_style::{BoxInsets, content_to_style_px};
use super::tree::LayoutTree;

const MAX_REMEMBERED_SIZES: usize = 4096;

type CisKey = (usize, u32, u32);
type CisVal = (Option<f32>, Option<f32>);

thread_local! {
    static LAST_REMEMBERED_SIZE: RefCell<HashMap<CisKey, CisVal>> = Default::default();
    static PENDING_REMEMBERED_SIZE: RefCell<HashMap<CisKey, CisVal>> = Default::default();
}

/// Return `true` when `LAST_REMEMBERED_SIZE` or `PENDING_REMEMBERED_SIZE` holds any entry for `dom`.
pub(crate) fn has_cis_entries(dom: &SlabDom) -> bool {
    let dom_ptr = dom as *const SlabDom as usize;
    let has_last = LAST_REMEMBERED_SIZE.with(|cell| {
        let map = cell.borrow();
        !map.is_empty() && map.keys().any(|&(ptr, _, _)| ptr == dom_ptr)
    });
    if has_last {
        return true;
    }
    PENDING_REMEMBERED_SIZE.with(|cell| {
        let map = cell.borrow();
        !map.is_empty() && map.keys().any(|&(ptr, _, _)| ptr == dom_ptr)
    })
}

/// Return `true` when CSS `text` contains a `contain-intrinsic-*` declaration whose value
/// includes `auto` or `var(` (ignoring `@supports` feature queries and fixed-size declarations).
pub(crate) fn css_has_cis_auto_declaration(text: &str) -> bool {
    const NEEDLE: &[u8] = b"contain-intrinsic";
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i + NEEDLE.len() <= bytes.len() {
        let Some(rel) = bytes[i..]
            .windows(NEEDLE.len())
            .position(|w| w.eq_ignore_ascii_case(NEEDLE))
        else {
            return false;
        };
        let after = i + rel + NEEDLE.len();
        let end = bytes[after..]
            .iter()
            .position(|&b| matches!(b, b';' | b'}' | b')'))
            .map_or(bytes.len(), |p| after + p);
        if let Some(colon) = bytes[after..end].iter().position(|&b| b == b':') {
            let val = &bytes[after + colon + 1..end];
            if slice_contains_ascii_ident(val, b"auto") || slice_contains_ascii_ci(val, b"var(") {
                return true;
            }
        }
        i = end.max(after);
    }
    false
}

fn slice_contains_ascii_ci(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len()
        && haystack
            .windows(needle.len())
            .any(|w| w.eq_ignore_ascii_case(needle))
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

fn slice_contains_ascii_ident(haystack: &[u8], ident: &[u8]) -> bool {
    let mut pos = 0usize;
    while pos + ident.len() <= haystack.len() {
        let Some(rel) = haystack[pos..]
            .windows(ident.len())
            .position(|w| w.eq_ignore_ascii_case(ident))
        else {
            return false;
        };
        let start = pos + rel;
        let end = start + ident.len();
        let prev_ok = start == 0 || !is_ident_byte(haystack[start - 1]);
        let next_ok = end == haystack.len() || !is_ident_byte(haystack[end]);
        if prev_ok && next_ok {
            return true;
        }
        pos = start + 1;
    }
    false
}

/// Return `true` when `dom` contains any `contain-intrinsic` declaration with `auto` or `var(`
/// in an inline `style` attribute or a `<style>` element.
pub(crate) fn dom_has_cis_declaration(dom: &SlabDom) -> bool {
    for &style_slot in dom.style_slots() {
        if css_has_cis_auto_declaration(&dom.text_content(style_slot)) {
            return true;
        }
    }
    dom.iter_slots()
        .any(|slot| slot.attr("style").is_some_and(css_has_cis_auto_declaration))
}

/// Commit pending last-remembered sizes and prune freed or disconnected entries for `dom`.
///
/// CSS Sizing 4 updates and prunes last remembered sizes once per rendering opportunity
/// (around the `ResizeObserver` / `requestAnimationFrame` step), not on every synchronous layout.
pub(crate) fn flush_cis_for_rendering(dom: &SlabDom) {
    let dom_ptr = dom as *const SlabDom as usize;
    let pending: Vec<(CisKey, CisVal)> = PENDING_REMEMBERED_SIZE.with(|cell| {
        let mut map = cell.borrow_mut();
        let keys: Vec<CisKey> = map
            .keys()
            .copied()
            .filter(|&(ptr, _, _)| ptr == dom_ptr)
            .collect();
        keys.into_iter()
            .filter_map(|k| map.remove(&k).map(|v| (k, v)))
            .collect()
    });
    LAST_REMEMBERED_SIZE.with(|cell| {
        let mut map = cell.borrow_mut();
        for (key, val) in pending {
            if !cis_connected(dom, key.1, key.2) {
                continue;
            }
            if !map.contains_key(&key)
                && map.len() >= MAX_REMEMBERED_SIZES
                && let Some(&old) = map.keys().next()
            {
                map.remove(&old);
            }
            map.insert(key, val);
        }
        map.retain(|&(ptr, slot_idx, generation), _| {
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
#[allow(dead_code)] // Pending re-wire into box_tree after taffy_bridge removal.
pub(super) fn apply_remembered_cis(
    dom: &SlabDom,
    slot: &NodeSlot,
    style: &ComputedStyle,
    out: &mut taffy::Style,
) {
    if !style.is_size_contained() {
        return;
    }
    if style.display == Display::None {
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
#[allow(dead_code)] // Pending re-wire into box_tree after taffy_bridge removal.
pub(super) fn record_remembered_cis(
    dom: &SlabDom,
    slot: &NodeSlot,
    style: &ComputedStyle,
    border_box_w: f32,
    border_box_h: f32,
) {
    if style.display == Display::None {
        return;
    }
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
    if !ai && !ab {
        LAST_REMEMBERED_SIZE.with(|cell| {
            cell.borrow_mut().remove(&key);
        });
        PENDING_REMEMBERED_SIZE.with(|cell| {
            cell.borrow_mut().remove(&key);
        });
        return;
    }
    if style.display == Display::Inline {
        PENDING_REMEMBERED_SIZE.with(|cell| {
            cell.borrow_mut().remove(&key);
        });
        return;
    }
    if style.is_size_contained() {
        PENDING_REMEMBERED_SIZE.with(|cell| {
            cell.borrow_mut().remove(&key);
        });
        LAST_REMEMBERED_SIZE.with(|cell| {
            let mut map = cell.borrow_mut();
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
        });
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
    PENDING_REMEMBERED_SIZE.with(|cell| {
        let mut map = cell.borrow_mut();
        if !map.contains_key(&key)
            && map.len() >= MAX_REMEMBERED_SIZES
            && let Some(&old) = map.keys().next()
        {
            map.remove(&old);
        }
        map.insert(key, (ai.then_some(ci), ab.then_some(cb)));
    });
}

fn is_intrinsic_or_auto(len: Length) -> bool {
    matches!(
        len,
        Length::Auto | Length::MinContent | Length::MaxContent | Length::FitContent(_)
    )
}

fn next_cis_ancestor(slot: &NodeSlot) -> Option<u32> {
    if slot.parent != NO_NODE {
        Some(slot.parent)
    } else {
        slot.shadow_host
    }
}

fn has_display_none_ancestor(dom: &SlabDom, styles: &StyleMap, slot_idx: u32) -> bool {
    let Some(mut slot) = dom.get(slot_idx) else {
        return false;
    };
    for _ in 0..=dom.len() {
        let Some(parent) = next_cis_ancestor(slot) else {
            return false;
        };
        if styles
            .get(&parent)
            .is_some_and(|st| st.display == Display::None)
        {
            return true;
        }
        let Some(parent_slot) = dom.get(parent) else {
            return false;
        };
        slot = parent_slot;
    }
    false
}

/// Apply `contain-intrinsic-size` / remembered CIS sizes to size-contained elements before layout.
///
/// Returns `None` when no element in `styles` requires a CIS override, avoiding any map clone.
pub(crate) fn prepare_cis_styles(dom: &SlabDom, styles: &StyleMap) -> Option<StyleMap> {
    let mut overrides: Option<StyleMap> = None;
    let dom_ptr = dom as *const SlabDom as usize;
    for (slot_idx, style) in styles.iter() {
        if style.display == Display::None || has_display_none_ancestor(dom, styles, slot_idx) {
            continue;
        }
        let aw = style.contain_intrinsic_width.is_auto();
        let ah = style.contain_intrinsic_height.is_auto();
        let Some(slot) = dom.get(slot_idx) else {
            continue;
        };
        let key = (dom_ptr, slot.slot_index, slot.generation);
        if !aw && !ah {
            LAST_REMEMBERED_SIZE.with(|cell| {
                cell.borrow_mut().remove(&key);
            });
            PENDING_REMEMBERED_SIZE.with(|cell| {
                cell.borrow_mut().remove(&key);
            });
        }
        if !style.is_size_contained() {
            continue;
        }
        let remembered = if aw || ah {
            LAST_REMEMBERED_SIZE.with(|cell| cell.borrow().get(&key).copied())
        } else {
            None
        };
        let (inl, blk) = remembered.unwrap_or((None, None));
        let (rw, rh) = if style.writing_mode.is_vertical() {
            (blk, inl)
        } else {
            (inl, blk)
        };
        let is_select = slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("select"));
        let override_w = is_intrinsic_or_auto(style.width)
            && (!is_select || style.contain_intrinsic_width != ContainIntrinsicAxis::None);
        let override_h = is_intrinsic_or_auto(style.height)
            && (!is_select || style.contain_intrinsic_height != ContainIntrinsicAxis::None);
        if !override_w && !override_h {
            continue;
        }
        let insets = BoxInsets::of(style);
        let mut cloned = style.clone();
        if override_w {
            let cw = if aw {
                rw.unwrap_or_else(|| style.contain_intrinsic_width.fallback_px())
            } else {
                style.contain_intrinsic_width.fallback_px()
            };
            cloned.width = Length::Px(content_to_style_px(cw, insets.x, style));
        }
        if override_h {
            let ch = if ah {
                rh.unwrap_or_else(|| style.contain_intrinsic_height.fallback_px())
            } else {
                style.contain_intrinsic_height.fallback_px()
            };
            cloned.height = Length::Px(content_to_style_px(ch, insets.y, style));
        }
        overrides
            .get_or_insert_with(|| styles.clone())
            .insert(slot_idx, cloned);
    }
    overrides
}

/// Record last-remembered sizes for all `contain-intrinsic-size: auto` elements after layout.
pub(crate) fn record_cis_from_layout(dom: &SlabDom, styles: &StyleMap, layout: &LayoutTree) {
    for (slot_idx, style) in styles.iter() {
        if style.display == Display::None || has_display_none_ancestor(dom, styles, slot_idx) {
            continue;
        }
        if !style.is_size_contained()
            && !style.contain_intrinsic_width.is_auto()
            && !style.contain_intrinsic_height.is_auto()
        {
            continue;
        }
        let Some(slot) = dom.get(slot_idx) else {
            continue;
        };
        let (w, h) = layout
            .get(slot_idx)
            .map_or((0.0, 0.0), |b| (b.bounds.width, b.bounds.height));
        record_remembered_cis(dom, slot, style, w, h);
    }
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

    fn size_and_flush(dom: &SlabDom, id: &str) -> (f32, f32) {
        let sz = size_of(dom, id);
        super::flush_cis_for_rendering(dom);
        sz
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
        assert_eq!(size_and_flush(&dom, "t"), (100.0, 50.0));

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

        // Losing cis:auto clears the remembered size immediately.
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

        // Re-record 0x0 and verify it overrides fallback after rendering flush.
        dom.get_mut(c)
            .expect("c")
            .set_attr("style", "width:0;height:0;".to_string());
        dom.get_mut(t).expect("t").set_attr(
            "style",
            "width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;"
                .to_string(),
        );
        assert_eq!(size_and_flush(&dom, "t"), (0.0, 0.0));
        dom.get_mut(c)
            .expect("c")
            .set_attr("style", "width:100px;height:50px;".to_string());
        dom.get_mut(t).expect("t").set_attr(
            "style",
            "width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;content-visibility:hidden;"
                .to_string(),
        );
        assert_eq!(size_of(&dom, "t"), (0.0, 0.0));

        // Disconnect clears remembered size on rendering flush.
        dom.detach(t);
        let styles = compute_styles(&dom);
        let _ = compute_layout(&dom, &styles, Viewport::default());
        super::flush_cis_for_rendering(&dom);
        dom.append_child(p, t);
        assert_eq!(size_of(&dom, "t"), (1.0, 2.0));
    }

    #[test]
    fn cis_auto_defers_commit_and_disconnect_prune_until_rendering_step() {
        let html = r#"<!doctype html><html><body>
            <div id="p"><div id="t" style="width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;"><div id="c" style="width:100px;height:50px;"></div></div></div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let p = slot_by_id(&dom, "p");
        let t = slot_by_id(&dom, "t");
        let c = slot_by_id(&dom, "c");

        assert_eq!(size_and_flush(&dom, "t"), (100.0, 50.0));

        // Change normal size without flushing: going back to skip-contents must keep 100x50.
        dom.get_mut(c)
            .expect("c")
            .set_attr("style", "width:75px;height:25px;".to_string());
        assert_eq!(size_of(&dom, "t"), (75.0, 25.0));
        dom.get_mut(t).expect("t").set_attr(
            "style",
            "width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;content-visibility:hidden;"
                .to_string(),
        );
        assert_eq!(size_of(&dom, "t"), (100.0, 50.0));

        // Detach + layout without rendering flush: reattaching must still keep 100x50.
        dom.detach(t);
        let styles = compute_styles(&dom);
        let _ = compute_layout(&dom, &styles, Viewport::default());
        dom.append_child(p, t);
        assert_eq!(size_of(&dom, "t"), (100.0, 50.0));

        // Detach + rendering flush: reattaching falls back to 1x2.
        dom.detach(t);
        super::flush_cis_for_rendering(&dom);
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

        assert_eq!(size_and_flush(&dom, "t"), (100.0, 50.0));

        // Becoming non-atomic inline must not overwrite the remembered size with 0x0.
        dom.get_mut(t).expect("t").set_attr(
            "style",
            "display:inline;width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;"
                .to_string(),
        );
        let _ = size_and_flush(&dom, "t");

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
        assert_eq!(size_and_flush(&dom, "t"), (0.0, 0.0));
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

    #[test]
    fn cis_auto_survives_losing_cis_auto_during_display_none() {
        let html = r#"<!doctype html><html><body>
            <div id="t" style="width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;"><div id="c" style="width:100px;height:50px;"></div></div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let t = slot_by_id(&dom, "t");
        let c = slot_by_id(&dom, "c");

        assert_eq!(size_and_flush(&dom, "t"), (100.0, 50.0));

        // Removing cis:auto while display:none must not clear the remembered size.
        dom.get_mut(t).expect("t").set_attr(
            "style",
            "display:none;width:max-content;height:max-content;".to_string(),
        );
        let styles = compute_styles(&dom);
        let _ = compute_layout(&dom, &styles, Viewport::default());

        // Restoring cis:auto and size containment keeps 100x50.
        dom.get_mut(c)
            .expect("c")
            .set_attr("style", "width:75px;height:25px;".to_string());
        dom.get_mut(t).expect("t").set_attr(
            "style",
            "width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;content-visibility:hidden;"
                .to_string(),
        );
        assert_eq!(size_of(&dom, "t"), (100.0, 50.0));
    }

    #[test]
    fn cis_auto_survives_losing_cis_auto_under_display_none_ancestor() {
        let html = r#"<!doctype html><html><body>
            <div id="p"><div id="t" style="width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;"><div id="c" style="width:100px;height:50px;"></div></div></div>
        </body></html>"#;
        let mut dom = parse_html_chunked(html);
        let p = slot_by_id(&dom, "p");
        let t = slot_by_id(&dom, "t");
        let c = slot_by_id(&dom, "c");

        assert_eq!(size_and_flush(&dom, "t"), (100.0, 50.0));

        // Hiding the parent and removing cis:auto on the child must not clear the remembered size.
        dom.get_mut(p)
            .expect("p")
            .set_attr("style", "display:none;".to_string());
        dom.get_mut(t)
            .expect("t")
            .set_attr("style", "width:max-content;height:max-content;".to_string());
        let styles = compute_styles(&dom);
        let _ = compute_layout(&dom, &styles, Viewport::default());
        super::flush_cis_for_rendering(&dom);

        // Showing the parent with cis:auto restored and new content size keeps 100x50 when size-contained.
        dom.get_mut(p).expect("p").set_attr("style", String::new());
        dom.get_mut(c)
            .expect("c")
            .set_attr("style", "width:75px;height:25px;".to_string());
        dom.get_mut(t).expect("t").set_attr(
            "style",
            "width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;"
                .to_string(),
        );
        assert_eq!(size_of(&dom, "t"), (75.0, 25.0));

        dom.get_mut(t).expect("t").set_attr(
            "style",
            "width:max-content;height:max-content;contain-intrinsic-size:auto 1px auto 2px;content-visibility:hidden;"
                .to_string(),
        );
        assert_eq!(size_of(&dom, "t"), (100.0, 50.0));
    }

    #[test]
    fn select_contain_size_preserves_default_size_for_none_axis() {
        let html = r#"<!doctype html><html><body>
            <select id="none" style="padding:0;border:0;contain:size;"></select>
            <select id="w0" style="padding:0;border:0;contain:size;contain-intrinsic-width:0px;"></select>
            <select id="h100" style="padding:0;border:0;contain:size;contain-intrinsic-height:100px;"></select>
            <select id="both" style="padding:0;border:0;contain:size;contain-intrinsic-width:100px;contain-intrinsic-height:0px;"></select>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let none = size_of(&dom, "none");
        assert!(none.0 > 0.0 && none.1 > 0.0, "got {none:?}");

        assert_eq!(size_of(&dom, "w0"), (0.0, none.1));
        assert_eq!(size_of(&dom, "h100"), (none.0, 100.0));
        assert_eq!(size_of(&dom, "both"), (100.0, 0.0));
    }

    #[test]
    fn css_has_cis_auto_declaration_ignores_supports_and_fixed_sizes() {
        assert!(!super::css_has_cis_auto_declaration(
            "@supports (contain-intrinsic-size:1px){::placeholder{color:currentColor}}"
        ));
        assert!(!super::css_has_cis_auto_declaration(
            ".a { contain-intrinsic-size: 100px 200px; }"
        ));
        assert!(!super::css_has_cis_auto_declaration(
            ".a { contain-intrinsic-size: automatic; }"
        ));
        assert!(super::css_has_cis_auto_declaration(
            ".a { contain-intrinsic-size: auto 1px auto 2px; }"
        ));
        assert!(super::css_has_cis_auto_declaration(
            "contain-intrinsic-inline-size: AUTO 50px"
        ));
        assert!(super::css_has_cis_auto_declaration(
            ".a { contain-intrinsic-height: var(--h); }"
        ));
    }
}
