//! The CSS property `user-select`.

use crate::css::StyleMap;
use crate::dom::{NO_NODE, SlabDom};

const MAX_ANCESTOR_HOPS: usize = 512;

/// Return whether the user can select the text in `slot`.
pub(crate) fn is_selectable(dom: &SlabDom, styles: &StyleMap, slot: u32) -> bool {
    let mut cur = slot;
    for _ in 0..MAX_ANCESTOR_HOPS {
        let Some(node) = dom.get(cur) else {
            break;
        };
        let is_editable = node
            .attr("contenteditable")
            .is_some_and(|value| !value.trim().eq_ignore_ascii_case("false"));
        if is_editable {
            return true;
        }
        let value = styles
            .get(&cur)
            .filter(|_| node.tag().is_some())
            .and_then(|style| style.computed_colors.as_deref()?.get("user-select"));
        match value.map(|value| value.trim().to_ascii_lowercase()) {
            Some(value) if value == "none" => return false,
            Some(value) if value == "text" || value == "all" || value == "contain" => return true,
            _ => {}
        }
        cur = match (node.parent, node.shadow_host) {
            (NO_NODE, Some(host)) => host,
            (NO_NODE, None) => break,
            (parent, _) => parent,
        };
    }
    true
}
