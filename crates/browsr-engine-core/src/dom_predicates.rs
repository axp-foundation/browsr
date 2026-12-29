//! Pure DOM element and attribute predicates shared across layout, raster, JS, and engine.

use crate::dom::{NO_NODE, NodeSlot, SlabDom};

const MAX_EDITING_ANCESTOR_HOPS: usize = 64;

/// Return `true` when `slot` is a text-editable `<input>` or `<textarea>` that supports caret/selection.
#[must_use]
pub(crate) fn is_text_field_slot(slot: &NodeSlot) -> bool {
    let Some(tag) = slot.tag() else {
        return false;
    };
    if tag.eq_ignore_ascii_case("textarea") {
        return true;
    }
    if !tag.eq_ignore_ascii_case("input") {
        return false;
    }
    !slot.attr("type").is_some_and(|ty| {
        ty.eq_ignore_ascii_case("hidden")
            || ty.eq_ignore_ascii_case("checkbox")
            || ty.eq_ignore_ascii_case("radio")
            || ty.eq_ignore_ascii_case("range")
            || ty.eq_ignore_ascii_case("color")
            || ty.eq_ignore_ascii_case("image")
            || ty.eq_ignore_ascii_case("button")
            || ty.eq_ignore_ascii_case("submit")
            || ty.eq_ignore_ascii_case("reset")
            || ty.eq_ignore_ascii_case("file")
    })
}

/// Return the text that the field `slot` has before an edit.
pub(crate) fn initial_field_value(dom: &SlabDom, slot: u32) -> String {
    let Some(node) = dom.get(slot) else {
        return String::new();
    };
    let is_textarea = node
        .tag()
        .is_some_and(|tag| tag.eq_ignore_ascii_case("textarea"));
    if is_textarea {
        dom.text_content(slot)
    } else {
        node.attr("value").unwrap_or_default().to_owned()
    }
}

/// Return the text on the `<input>` button `node`. `None` when it is no such button.
pub(crate) fn input_button_label(node: &NodeSlot) -> Option<&str> {
    if !node.tag()?.eq_ignore_ascii_case("input") {
        return None;
    }
    let kind = node.attr("type")?;
    let default = [("submit", "Submit"), ("reset", "Reset"), ("button", "")]
        .iter()
        .find(|(name, _)| kind.eq_ignore_ascii_case(name))
        .map(|&(_, label)| label)?;
    let value = node.value.as_deref().or_else(|| node.attr("value"));
    Some(value.unwrap_or(default))
}

/// Return the outermost editable element at or around `slot`.
pub(crate) fn editing_host(dom: &SlabDom, slot: u32) -> Option<u32> {
    let mut host = None;
    for cur in std::iter::successors(Some(slot), |&cur| {
        dom.get(cur).map(|n| n.parent).filter(|&p| p != NO_NODE)
    })
    .take(MAX_EDITING_ANCESTOR_HOPS)
    {
        match dom
            .get(cur)
            .and_then(|n| n.attr("contenteditable"))
            .map(str::trim)
        {
            Some(value) if value.eq_ignore_ascii_case("false") => break,
            Some(value) if !value.eq_ignore_ascii_case("inherit") => host = Some(cur),
            _ => {}
        }
    }
    host
}

/// Return the `<html>` element of `dom`. It takes the part of the viewport that no box covers.
pub(crate) fn root_slot(dom: &SlabDom) -> Option<u32> {
    dom.iter_slots()
        .find(|n| n.tag().is_some_and(|t| t.eq_ignore_ascii_case("html")))
        .map(|n| n.slot_index)
}
