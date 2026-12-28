//! What the menu of the browser is about: a link, an image, a selection, or a field.

use axp_browser_ipc::{MAX_MENU_TEXT_CHARS, MAX_MENU_URL_BYTES, WireMenuField, WireMenuTarget};

use crate::dom::{NodeSlot, SlabDom};
use crate::js::activation::{first_base_attr, link_around};
use crate::js::location::compute_next_href;

use super::child_frames::ChildRef;
use super::input_context::{ElementRef, InputContext};
use super::input_helpers::{EditableKind, editable_kind, editable_value};

pub(super) fn is_password(node: &NodeSlot) -> bool {
    node.attr("type")
        .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("password"))
}

/// Return the selected part of the text field `slot`.
pub(super) fn selected_in_field(dom: &SlabDom, slot: u32) -> String {
    let Some(selection) = dom.get(slot).and_then(|node| node.selection) else {
        return String::new();
    };
    let units: Vec<u16> = editable_value(dom, slot).encode_utf16().collect();
    let end = selection.end.min(units.len());
    String::from_utf16_lossy(&units[selection.start.min(end)..end])
}

impl InputContext<'_> {
    /// Describe the menu for `element` at `(x, y)` in the viewport of the page.
    pub(super) fn menu_target(&self, element: &ElementRef, (x, y): (i32, i32)) -> WireMenuTarget {
        let child = element.child.as_ref();
        let Some(dom) = self.dom(child) else {
            return WireMenuTarget::default();
        };
        let node = dom.get_checked(element.slot, element.generation);
        let link = link_around(dom, element.slot)
            .and_then(|(slot, _)| dom.get(slot)?.attr("href"))
            .and_then(|href| self.menu_url(child, dom, href));
        let image = node
            .filter(|node| {
                node.tag()
                    .is_some_and(|tag| tag.eq_ignore_ascii_case("img"))
            })
            .and_then(|node| node.attr("src"))
            .and_then(|src| self.menu_url(child, dom, src));
        let is_field = self.is_text_field(element);
        let selected = if is_field {
            selected_in_field(dom, element.slot)
        } else {
            self.selected_text(child)
        };
        let is_secret = is_field && node.is_some_and(is_password);
        let has_text = !selected.is_empty();
        let is_editable = if is_field {
            editable_kind(dom, element.slot, element.generation) == Some(EditableKind::FormControl)
        } else {
            self.editor(element).is_some()
        };
        let field = is_editable.then(|| {
            let value = editable_value(dom, element.slot);
            // The script realm keeps the steps of an editor, so the menu offers both commands.
            let has_step = |redo| !is_field || dom.has_field_step(element.slot, &value, redo);
            WireMenuField {
                can_undo: has_step(false),
                can_redo: has_step(true),
                can_delete: has_text,
                can_copy: has_text && !is_secret,
            }
        });
        WireMenuTarget {
            x,
            y,
            link_url: link,
            image_url: image,
            selected_text: if is_secret {
                String::new()
            } else {
                selected.chars().take(MAX_MENU_TEXT_CHARS).collect()
            },
            field,
        }
    }

    /// Return the address `raw` of a document in full, or `None` when it is too long.
    fn menu_url(&self, child: Option<&ChildRef>, dom: &SlabDom, raw: &str) -> Option<String> {
        let mut url = self.document_url(child);
        if let Some(base) = first_base_attr(dom, "href") {
            url = compute_next_href(&url, base);
        }
        let url = compute_next_href(&url, raw.trim().to_owned());
        (!url.is_empty() && url.len() <= MAX_MENU_URL_BYTES).then_some(url)
    }

    /// Return the address that relative addresses of a document start from.
    fn document_url(&self, child: Option<&ChildRef>) -> String {
        let tree = &self.frame.frame_tree;
        let mut next = child.map(|child| child.frame_id);
        while let Some(node) = next.and_then(|id| tree.node(id)) {
            // Such a document takes the address of the page around it.
            let inherits = node.url.is_empty()
                || node.url.eq_ignore_ascii_case("about:blank")
                || node.url.eq_ignore_ascii_case("about:srcdoc");
            if !inherits {
                return node.url.clone();
            }
            next = node.parent.filter(|&id| id != tree.root_frame_id());
        }
        self.frame.url.clone()
    }
}
