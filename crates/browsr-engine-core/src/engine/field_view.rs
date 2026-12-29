//! Text fields in the layout of their document: places of the text, and scrolling to the caret.

use skrifa::FontRef;

use crate::layout::Rect;
use crate::raster::{
    FieldBox, LineMove, field_caret_view, field_offset_by_line, field_offset_from_point,
};

use super::child_frames::document_dom_mut;
use super::input_context::{ElementRef, InputContext, bump_version};
use super::input_helpers::editable_value;
use super::page_select::Document;
use super::reveal::reveal_caret;

impl<'a> Document<'a> {
    /// Return the UTF-16 offset next to `at` in the text field `slot`.
    pub(super) fn field_offset(&self, slot: u32, at: (f32, f32)) -> Option<usize> {
        let at = (
            f64::from(at.0 + self.scroll.0),
            f64::from(at.1 + self.scroll.1),
        );
        let field = self.field(slot)?;
        let font = self.field_font(slot);
        Some(field_offset_from_point(field, font.as_ref(), at))
    }

    /// Return where `step` moves a caret from `from` in the field `slot`, and its horizontal place.
    pub(super) fn field_step(
        &self,
        slot: u32,
        from: usize,
        step: LineMove,
        goal_x: Option<f64>,
    ) -> Option<(usize, f64)> {
        let field = self.field(slot)?;
        let font = self.field_font(slot);
        Some(field_offset_by_line(
            field,
            font.as_ref(),
            from,
            step,
            goal_x,
        ))
    }

    /// Return the scroll offset at which the field `slot` shows its caret, and the place of the
    /// caret in its box.
    fn field_caret(&self, slot: u32) -> Option<((f32, f32), Rect)> {
        let field = self.field(slot)?;
        let font = self.field_font(slot);
        let (to, caret) = field_caret_view(field, font.as_ref());
        let part = Rect {
            x: (caret.x0 - field.rect.x0) as f32,
            y: (caret.y0 - field.rect.y0) as f32,
            width: 1.0,
            height: caret.height() as f32,
        };
        Some(((to.0 as f32, to.1 as f32), part))
    }

    fn field(&self, slot: u32) -> Option<FieldBox<'a>> {
        let layout = self.layout.get(slot)?;
        let bounds = layout.bounds;
        Some(FieldBox {
            dom: self.dom,
            slot: self.dom.get(slot)?,
            layout,
            style: self.styles.get(&slot),
            rect: vello_cpu::kurbo::Rect::new(
                f64::from(bounds.x),
                f64::from(bounds.y),
                f64::from(bounds.x + bounds.width),
                f64::from(bounds.y + bounds.height),
            ),
            scale: 1.0,
        })
    }

    fn field_font(&self, slot: u32) -> Option<FontRef<'a>> {
        let style = self.styles.get(&slot);
        let family = style.and_then(|s| s.font_family.as_deref());
        let weight = style.map_or(400, |s| s.font_weight);
        let italic = style.is_some_and(|s| s.font_italic);
        let text = editable_value(self.dom, slot);
        let bytes = family
            .and_then(|family| {
                self.faces
                    .resolve_family_list_for_text(family, weight, italic, Some(&text))
            })
            .unwrap_or_else(|| crate::fonts::resolve_bundled_web_font(family, weight, italic));
        FontRef::new(bytes).ok()
    }
}

impl InputContext<'_> {
    /// Scroll until the user sees the caret in the text field `target`.
    pub(super) fn show_field_caret(&mut self, target: &ElementRef) {
        self.frame.ensure_layout_fresh();
        let slot = target.slot;
        let found = self.read_document(target.child.as_ref(), |document| {
            document.dom.get_checked(slot, target.generation)?;
            document.field_caret(slot)
        });
        let Some((to, part)) = found.flatten() else {
            return;
        };
        if self.is_text_area(target)
            && document_dom_mut(self.frame, target.child.as_ref())
                .is_some_and(|dom| dom.set_element_scroll(slot, to))
        {
            self.frame.layout_dirty = true;
            bump_version(self.frame);
        }
        reveal_caret(self.frame, target, part);
    }
}
