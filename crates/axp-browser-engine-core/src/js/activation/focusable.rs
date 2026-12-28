//! Rules for which elements take the focus.

use super::submit::is_disabled;
use crate::dom::{NO_NODE, NodeSlot, SlabDom};

const MAX_ANCESTOR_HOPS: usize = 512;

/// Return whether the element in `slot` can take the focus.
pub(crate) fn is_focusable(dom: &SlabDom, slot: u32) -> bool {
    let Some(node) = dom.get(slot) else {
        return false;
    };
    let Some(tag) = node.tag().map(str::to_ascii_lowercase) else {
        return false;
    };
    if is_disabled(dom, slot) || dom.is_inert(slot) {
        return false;
    }
    if tab_index(node).is_some() || is_editing_host(node) {
        return true;
    }
    match tag.as_str() {
        "a" | "area" => node.attr("href").is_some(),
        "input" => !node
            .attr("type")
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("hidden")),
        "button" | "select" | "textarea" | "iframe" => true,
        "audio" | "video" => node.attr("controls").is_some(),
        "summary" => dom
            .get(node.parent)
            .and_then(NodeSlot::tag)
            .is_some_and(|t| t.eq_ignore_ascii_case("details")),
        _ => false,
    }
}

/// Return whether the Tab key stops at the element in `slot`.
pub(crate) fn is_tab_stop(dom: &SlabDom, slot: u32) -> bool {
    is_focusable(dom, slot)
        && dom
            .get(slot)
            .is_some_and(|node| tab_index(node).is_none_or(|index| index >= 0))
}

/// Return the nearest element at or above `slot` that can take the focus.
pub(crate) fn focusable_ancestor(dom: &SlabDom, slot: u32) -> Option<u32> {
    let mut cur = slot;
    for _ in 0..MAX_ANCESTOR_HOPS {
        if is_focusable(dom, cur) {
            return Some(cur);
        }
        let node = dom.get(cur)?;
        cur = if node.parent == NO_NODE {
            node.shadow_host?
        } else {
            node.parent
        };
    }
    None
}

pub(super) fn tab_index(node: &NodeSlot) -> Option<i32> {
    node.attr("tabindex")?.trim().parse().ok()
}

fn is_editing_host(node: &NodeSlot) -> bool {
    node.attr("contenteditable").is_some_and(|value| {
        let value = value.trim();
        value.is_empty()
            || value.eq_ignore_ascii_case("true")
            || value.eq_ignore_ascii_case("plaintext-only")
    })
}
