//! Place of the caret, and fonts of the text around it.

use std::collections::HashMap;

use skrifa::FontRef;

use crate::css::StyleMap;
use crate::dom::{NodeKind, SlabDom};
use crate::font_face::FontFaceRegistry;
use crate::fonts::resolve_bundled_web_font;
use crate::layout::{InlineRun, LayoutBox, LayoutTree, Rect};

use super::model::{TextPoint, byte_offset, shown_children};
use super::runs::{RunFonts, place_runs};

const MAX_DEPTH: usize = 512;

/// Return the font that shows `run`, from the fonts of the page or of the browser.
pub(crate) fn run_font<'f>(
    faces: &'f FontFaceRegistry,
    styles: &StyleMap,
    run: &InlineRun,
) -> Option<FontRef<'f>> {
    let family = styles
        .get(&run.slot_index)
        .and_then(|style| style.font_family.as_deref());
    let (weight, italic) = (run.font_weight, run.font_italic);
    let bytes = family
        .and_then(|family| {
            faces.resolve_family_list_for_text(family, weight, italic, Some(&run.text))
        })
        .unwrap_or_else(|| resolve_bundled_web_font(family, weight, italic));
    FontRef::new(bytes).ok()
}

/// Return the first or the last text node in `slot`.
fn edge_text(dom: &SlabDom, slot: u32, is_last: bool) -> Option<(u32, usize)> {
    let mut stack = vec![(slot, 0usize)];
    while let Some((slot, depth)) = stack.pop() {
        if let NodeKind::Text(text) = &dom.get(slot)?.kind {
            return Some((slot, if is_last { text.len() } else { 0 }));
        }
        if depth < MAX_DEPTH {
            let children = shown_children(dom, slot).iter().map(|&c| (c, depth + 1));
            if is_last {
                stack.extend(children);
            } else {
                stack.extend(children.rev());
            }
        }
    }
    None
}

/// Return the text node and the byte offset next to `point`.
pub(super) fn text_near(dom: &SlabDom, point: TextPoint) -> Option<(u32, usize)> {
    let node = dom.get_checked(point.slot, point.generation)?;
    if let NodeKind::Text(text) = &node.kind {
        return Some((point.slot, byte_offset(text, point.offset)));
    }
    let before = point
        .offset
        .checked_sub(1)
        .and_then(|i| node.children.get(i));
    let after = node.children.get(point.offset);
    before
        .and_then(|&slot| edge_text(dom, slot, true))
        .or_else(|| after.and_then(|&slot| edge_text(dom, slot, false)))
}

/// Place of the caret.
pub(crate) struct Caret {
    /// Element of the layout box that shows the caret.
    pub(crate) owner: u32,
    /// Line of the caret, in document coordinates. Its width is zero.
    pub(crate) line: Rect,
}

pub(super) fn is_break(dom: &SlabDom, slot: u32) -> bool {
    dom.get(slot)
        .and_then(|node| node.tag())
        .is_some_and(|tag| tag.eq_ignore_ascii_case("br"))
}

/// Return how many line breaks are directly before `point`, and the text before those.
///
/// A line break at the end of a block starts no line, so it does not count.
fn breaks_before(dom: &SlabDom, point: TextPoint) -> (u8, Option<(u32, usize)>) {
    let children = shown_children(dom, point.slot);
    let before = children.get(..point.offset).unwrap_or(children);
    let breaks = before
        .iter()
        .rev()
        .take_while(|&&slot| is_break(dom, slot))
        .count();
    let text = before
        .len()
        .checked_sub(breaks + 1)
        .and_then(|i| edge_text(dom, before[i], true));
    let is_at_end = point.offset >= children.len();
    let lines = breaks.saturating_sub(usize::from(is_at_end));
    (u8::try_from(lines).unwrap_or(u8::MAX), text)
}

/// Return the caret at the byte offset of a text node.
fn text_caret(
    dom: &SlabDom,
    boxes: &[LayoutBox],
    styles: &StyleMap,
    fonts: RunFonts,
    (slot, byte): (u32, usize),
) -> Option<Caret> {
    let mut cursors = HashMap::new();
    let mut last = None;
    for layout_box in boxes {
        let runs = layout_box.inline_runs();
        if !runs.iter().any(|run| run.slot_index == slot) {
            continue;
        }
        for placed in place_runs(dom, layout_box, Some(styles), &mut cursors) {
            if placed.run.slot_index != slot || placed.start > byte {
                continue;
            }
            let is_inside = byte < placed.end;
            last = Some(Caret {
                owner: layout_box.slot_index,
                line: placed.caret_at(byte, styles, fonts),
            });
            if is_inside {
                return last;
            }
        }
    }
    last
}

/// Return the caret at the start of the content of `slot`, or of the box around it.
fn start_caret(dom: &SlabDom, boxes: &[LayoutBox], styles: &StyleMap, slot: u32) -> Option<Caret> {
    let mut slot = slot;
    let mut depth = 0;
    let layout_box = loop {
        let found = boxes.iter().find(|b| b.slot_index == slot && !b.is_pseudo);
        if let Some(found) = found.filter(|b| b.bounds.width > 0.0) {
            break found;
        }
        depth += 1;
        if depth > MAX_DEPTH {
            return None;
        }
        slot = dom.get(slot)?.parent;
    };
    let style = styles.get(&slot)?;
    let [top, _, _, left] = style.border_sides.used_widths();
    let line = style
        .line_height
        .resolve_px(style.font_size, style.font_size * 1.2);
    Some(Caret {
        owner: slot,
        line: Rect {
            x: layout_box.bounds.x + left + style.padding.left.max(0.0),
            y: layout_box.bounds.y + top + style.padding.top.max(0.0),
            width: 0.0,
            height: line.max(1.0),
        },
    })
}

/// Return the caret at `point`.
///
/// In an element without text, the caret is at the start of the content.
pub(crate) fn caret_at(
    dom: &SlabDom,
    boxes: &[LayoutBox],
    styles: &StyleMap,
    fonts: RunFonts,
    point: TextPoint,
) -> Option<Caret> {
    if let Some(caret) =
        text_near(dom, point).and_then(|text| text_caret(dom, boxes, styles, fonts, text))
    {
        return Some(caret);
    }
    let node = dom.get(point.slot)?;
    let element = if node.tag().is_some() {
        point.slot
    } else {
        node.parent
    };
    let mut caret = start_caret(dom, boxes, styles, element)?;
    if element != point.slot {
        return Some(caret);
    }
    let (breaks, text) = breaks_before(dom, point);
    let above = text.and_then(|text| text_caret(dom, boxes, styles, fonts, text));
    if let Some(above) = above {
        if breaks == 0 {
            return Some(above);
        }
        caret.line.y = above.line.y;
        caret.line.height = above.line.height;
        caret.owner = above.owner;
    }
    let style = styles.get(&element)?;
    let step = style
        .line_height
        .resolve_px(style.font_size, style.font_size * 1.2);
    caret.line.y += f32::from(breaks) * step;
    Some(caret)
}

/// Return the line of the caret at `point`, in document coordinates. Its width is zero.
pub(crate) fn caret_rect(
    dom: &SlabDom,
    layout: &LayoutTree,
    styles: &StyleMap,
    fonts: RunFonts,
    point: TextPoint,
) -> Option<Rect> {
    caret_at(dom, layout.boxes(), styles, fonts, point).map(|caret| caret.line)
}
