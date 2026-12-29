//! Rules for controls that take typed text.

use crate::dom::{NodeSlot, SlabDom};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EditableKind {
    FormControl,
    ContentEditable,
}

fn is_contenteditable_attr(slot: &NodeSlot) -> bool {
    slot.attr("contenteditable").is_some_and(|val| {
        let trimmed = val.trim();
        trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("true")
            || trimmed.eq_ignore_ascii_case("plaintext-only")
    })
}

/// `<input>` kinds that do not take typed text.
const OTHER_INPUTS: [&str; 10] = [
    "checkbox", "radio", "hidden", "file", "range", "color", "button", "submit", "reset", "image",
];

/// Return whether the control has a caret. It can be read-only.
pub(super) fn is_text_field(slot: &NodeSlot) -> bool {
    let Some(tag) = slot.tag().filter(|_| !slot.disabled) else {
        return false;
    };
    let kind = slot.attr("type").unwrap_or_default().trim();
    tag.eq_ignore_ascii_case("textarea")
        || (tag.eq_ignore_ascii_case("input")
            && !OTHER_INPUTS.iter().any(|k| kind.eq_ignore_ascii_case(k)))
}

pub(super) fn editable_kind(dom: &SlabDom, slot_index: u32, slot_gen: u32) -> Option<EditableKind> {
    let slot = dom.get_checked(slot_index, slot_gen)?;
    if slot.disabled {
        return None;
    }
    if is_text_field(slot) {
        return slot
            .attr("readonly")
            .is_none()
            .then_some(EditableKind::FormControl);
    }
    if slot
        .tag()
        .is_some_and(|tag| tag.eq_ignore_ascii_case("input"))
    {
        return None;
    }
    if is_contenteditable_attr(slot) {
        return Some(EditableKind::ContentEditable);
    }
    None
}

/// Return the text of the field `slot`.
pub(super) fn editable_value(dom: &SlabDom, slot: u32) -> String {
    dom.get(slot)
        .and_then(|node| node.value.clone())
        .unwrap_or_else(|| initial_field_value(dom, slot))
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

/// Return the part of `text` that `maxlength` permits after `value`. The limit counts UTF-16 units.
pub(super) fn limit_to_max_length(dom: &SlabDom, slot: u32, value: &str, text: &str) -> String {
    let limit = dom
        .get(slot)
        .and_then(|n| n.attr("maxlength"))
        .and_then(|raw| raw.trim().parse::<usize>().ok());
    let Some(limit) = limit else {
        return text.to_owned();
    };
    let mut left = limit.saturating_sub(value.encode_utf16().count());
    text.chars()
        .take_while(|ch| {
            let fits = ch.len_utf16() <= left;
            left = left.saturating_sub(ch.len_utf16());
            fits
        })
        .collect()
}
