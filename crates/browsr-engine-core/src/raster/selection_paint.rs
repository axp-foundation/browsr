//! Paint the background of selected page text.

use vello_cpu::RenderContext;
use vello_cpu::kurbo::Rect as KRect;

use crate::css::{Color, ColorParseContext, parse_color_ext_with_context};
use crate::dom_predicates::editing_host;
use crate::layout::{InlineRun, LayoutBox};
use crate::selection::{Caret, SlabDomSelectionExt, box_highlights, caret_at};

use super::backend::{DEFAULT_TEXT_COLOR, color_with_opacity};
use super::control_paint::HIGHLIGHT_COLOR;
use super::field_layout::CARET_WIDTH_PX;
use super::scaled::SceneResources;

/// Paint the highlight behind the selected text of `layout_box`.
///
/// `origin` is the painted place of the box and `scale` the size of a CSS pixel.
pub(super) fn paint_highlights(
    ctx: &mut RenderContext,
    layout_box: &LayoutBox,
    origin: (f64, f64),
    (sx, sy): (f32, f32),
    resources: &SceneResources<'_, '_, '_>,
) {
    let (Some(dom), Some(selected)) = (resources.dom, resources.selected.as_ref()) else {
        return;
    };
    let color = resources.selection_bg.unwrap_or(HIGHLIGHT_COLOR);
    let Some(paint) = color_with_opacity(color, 1.0) else {
        return;
    };
    let highlights = box_highlights(
        dom,
        layout_box,
        resources.styles,
        selected,
        &|run| resources.resolve_element_font(run.slot_index, Some(&run.text)),
        &mut resources.text_cursors.borrow_mut(),
    );
    ctx.set_paint(paint);
    for part in highlights {
        let x = origin.0 + f64::from((part.x - layout_box.bounds.x) * sx);
        let y = origin.1 + f64::from((part.y - layout_box.bounds.y) * sy);
        ctx.fill_rect(&KRect::new(
            x,
            y,
            x + f64::from(part.width * sx),
            y + f64::from(part.height * sy),
        ));
    }
}

/// Return the caret of the rich text editor with the focus. Selected text shows no caret.
pub(super) fn editor_caret(
    boxes: &[LayoutBox],
    resources: &SceneResources<'_, '_, '_>,
) -> Option<Caret> {
    let (dom, styles, focused) = (resources.dom?, resources.styles?, resources.focused_slot?);
    let selection = dom.page_selection()?;
    if resources.hides_caret
        || selection.anchor != selection.focus
        || editing_host(dom, selection.focus.slot)? != editing_host(dom, focused)?
    {
        return None;
    }
    let fonts = |run: &InlineRun| resources.resolve_element_font(run.slot_index, Some(&run.text));
    caret_at(dom, boxes, styles, &fonts, selection.focus)
}

/// Return the color of a caret in the element `slot`, where text has the color `text`.
pub(super) fn caret_color(
    slot: u32,
    text: Option<Color>,
    resources: &SceneResources<'_, '_, '_>,
) -> Color {
    resources
        .styles
        .and_then(|styles| {
            styles
                .get(&slot)?
                .computed_colors
                .as_deref()?
                .get("caret-color")
        })
        .and_then(|raw| parse_color_ext_with_context(raw, ColorParseContext::default()))
        .or(text)
        .unwrap_or(DEFAULT_TEXT_COLOR)
}

/// Paint the caret when `layout_box` shows it.
pub(super) fn paint_caret(
    ctx: &mut RenderContext,
    layout_box: &LayoutBox,
    origin: (f64, f64),
    (sx, sy): (f32, f32),
    resources: &SceneResources<'_, '_, '_>,
) {
    let Some(caret) = resources.caret.as_ref() else {
        return;
    };
    if caret.owner != layout_box.slot_index || layout_box.is_pseudo {
        return;
    }
    let color = caret_color(caret.owner, layout_box.color, resources);
    let Some(paint) = color_with_opacity(color, layout_box.opacity) else {
        return;
    };
    let x = (origin.0 + f64::from((caret.line.x - layout_box.bounds.x) * sx)).round();
    let y = origin.1 + f64::from((caret.line.y - layout_box.bounds.y) * sy);
    let width = CARET_WIDTH_PX * f64::from(sx.min(sy));
    ctx.set_paint(paint);
    ctx.fill_rect(&KRect::new(
        x,
        y,
        x + width,
        y + f64::from(caret.line.height * sy),
    ));
}
