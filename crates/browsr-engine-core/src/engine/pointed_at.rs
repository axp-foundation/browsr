//! What a page has at a place: selected text, text under the mouse, and a place for a menu.

use crate::css::Cursor;
use crate::layout::InlineRun;
use crate::selection::{SelectedText, is_over_text, selected_rects};

use super::child_frames::{Target, body_slot};
use super::input_context::{ElementRef, InputContext};
use super::input_helpers::is_text_field;
use super::page_select::{Press, ancestors, press_kind};

impl InputContext<'_> {
    /// Return whether `target` is a place in the selected text.
    pub(super) fn is_in_selection(&self, target: &Target) -> bool {
        let child = target.child.as_ref();
        let found = self.read_document(child, |document| {
            let dom = document.dom;
            if is_text_field(dom.get_checked(target.slot, target.generation)?) {
                let selection = dom.get(target.slot)?.selection?;
                let offset = document.field_offset(target.slot, target.at)?;
                let is_empty = selection.start == selection.end;
                return Some(!is_empty && (selection.start..=selection.end).contains(&offset));
            }
            let selected = SelectedText::of(dom, Some(document.styles))?;
            let fonts = |run: &InlineRun| document.font(run);
            let (x, y) = (
                target.at.0 + document.scroll.0,
                target.at.1 + document.scroll.1,
            );
            let parts = selected_rects(dom, document.layout, document.styles, &selected, &fonts);
            Some(parts.iter().any(|part| part.contains(x, y)))
        });
        found.flatten() == Some(true)
    }

    /// Return the CSS cursor at `target`, and whether the user can select the text there.
    pub(super) fn cursor_context(&self, target: &Target) -> (Cursor, bool) {
        let found = self.read_document(target.child.as_ref(), |document| {
            let dom = document.dom;
            let point = (
                target.at.0 + document.scroll.0,
                target.at.1 + document.scroll.1,
            );
            let style = ancestors(dom, target.slot).find_map(|slot| document.styles.get(&slot));
            let is_control = press_kind(dom, document.styles, target.slot) == Press::Nothing;
            let is_text = !is_control
                && is_over_text(dom, document.layout, document.styles, target.slot, point);
            (style.map_or(Cursor::Auto, |style| style.cursor), is_text)
        });
        found.unwrap_or_default()
    }

    /// Return the place below `element` for a menu, in the page and in the viewport of its document.
    pub(super) fn menu_place(&mut self, element: &ElementRef) -> Option<((f32, f32), (f32, f32))> {
        self.frame.ensure_layout_fresh();
        self.read_document(element.child.as_ref(), |document| {
            let bounds = document.layout.get(element.slot)?.bounds;
            let is_body = body_slot(document.dom) == Some(element.slot);
            let at = if is_body {
                (0.0, 0.0)
            } else {
                (
                    (bounds.x - document.scroll.0).max(0.0),
                    (bounds.y + bounds.height - document.scroll.1).max(0.0),
                )
            };
            Some(((at.0 + document.origin.0, at.1 + document.origin.1), at))
        })?
    }
}
