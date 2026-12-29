//! Selection of text with the mouse and the keyboard.

use axp_browser_ipc::{WireInputOutcome, WireModifiers};
use skrifa::FontRef;

use crate::css::{StyleMap, WhiteSpace};
use crate::dom::{NO_NODE, SlabDom, TextSelection};
use crate::js::activation::UserEvent;
use crate::layout::{HitTestOutcome, InlineRun, LayoutTree, Rect};
use crate::raster::{FieldBox, LineMove, field_offset_by_line, field_offset_from_point};
use crate::selection::{
    CaretPage, Motion, PageSelection, SelectedText, TextPoint, Unit, caret_rect, is_selectable,
    run_font, text_point_at, unit_around, whole_node, word_range,
};

use super::child_frames::{
    ChildRef, ChildStore, Target, body_slot, child_by_frame, document_dom_mut,
};
use super::input_context::{ElementRef, InputContext, bump_version};
use super::input_helpers::{editable_value, is_text_field};
use super::reveal::{path_to, reveal_caret};

/// Longest time between two presses of a double click.
const MULTI_CLICK_MS: u64 = 500;

/// Longest distance between two presses of a double click, in CSS pixels.
const MULTI_CLICK_DISTANCE: u32 = 4;

const MAX_ANCESTOR_HOPS: usize = 512;

/// Controls whose text the user cannot select with the mouse.
const CONTROLS: &[&str] = &[
    "button", "select", "input", "textarea", "summary", "video", "audio", "meter", "progress",
];

/// Selection that follows the mouse while its button is down.
#[derive(Debug, Clone, Copy)]
struct Drag {
    /// Frame of the document. `None` is the page.
    frame_id: Option<u64>,
    unit: Unit,
    kind: DragKind,
}

#[derive(Debug, Clone, Copy)]
enum DragKind {
    /// First selected unit of the page.
    Page(TextPoint, TextPoint),
    /// Text field with its first selected unit, in UTF-16 offsets.
    Field {
        slot: u32,
        generation: u32,
        first: (usize, usize),
    },
}

/// Mouse and keyboard state of the selection of one page.
#[derive(Debug, Clone, Default)]
pub(super) struct Selecting {
    /// Button, place, and time of the last press.
    last_press: Option<(u8, (u32, u32), u64)>,
    /// Number of presses at the same place.
    pub(super) clicks: u8,
    drag: Option<Drag>,
    /// Horizontal place that moves up and down keep.
    goal_x: Option<f32>,
    /// The same for moves in a text field.
    pub(super) field_goal_x: Option<f64>,
    /// Selection whose text the browser has for a middle click.
    pub(super) shared: Option<super::primary_selection::Shared>,
}

impl Selecting {
    /// Count a press of `button` at `at`.
    pub(super) fn count_press(&mut self, button: u8, at: (u32, u32), now_ms: u64) {
        let is_repeat = self.last_press.is_some_and(|(last, (x, y), before)| {
            last == button
                && now_ms.saturating_sub(before) <= MULTI_CLICK_MS
                && x.abs_diff(at.0) <= MULTI_CLICK_DISTANCE
                && y.abs_diff(at.1) <= MULTI_CLICK_DISTANCE
        });
        self.clicks = if is_repeat {
            self.clicks.saturating_add(1)
        } else {
            1
        };
        self.last_press = Some((button, at, now_ms));
        self.drag = None;
        self.goal_x = None;
        self.field_goal_x = None;
    }

    /// Forget the last press, so that the next one is a single click.
    pub(super) const fn forget_press(&mut self) {
        self.last_press = None;
    }

    /// Forget the drag, because a listener canceled the press.
    pub(super) const fn cancel(&mut self) {
        self.drag = None;
    }

    const fn unit(&self) -> Unit {
        match self.clicks {
            // Only the primary button selects words and lines.
            _ if !matches!(self.last_press, Some((0, ..))) => Unit::Character,
            0 | 1 => Unit::Character,
            2 => Unit::Word,
            _ => Unit::Paragraph,
        }
    }
}

/// Document of one frame with its layout.
pub(super) struct Document<'a> {
    pub(super) dom: &'a SlabDom,
    pub(super) layout: &'a LayoutTree,
    pub(super) styles: &'a StyleMap,
    /// Place of its viewport in the viewport of the page.
    pub(super) origin: (f32, f32),
    pub(super) scroll: (f32, f32),
    faces: &'a crate::font_face::FontFaceRegistry,
}

impl<'a> Document<'a> {
    pub(super) fn font(&self, run: &InlineRun) -> Option<FontRef<'a>> {
        run_font(self.faces, self.styles, run)
    }

    /// Return the text next to `at` in the viewport of the document.
    fn text_at(&self, at: (f32, f32)) -> Option<TextPoint> {
        let point = (at.0 + self.scroll.0, at.1 + self.scroll.1);
        let within = match self.layout.hit_test_point(point.0, point.1) {
            HitTestOutcome::Hit { slot_index } => slot_index,
            _ => body_slot(self.dom)?,
        };
        let host = editing_host(self.dom, within);
        let fonts = |run: &InlineRun| self.font(run);
        let found = text_point_at(self.dom, self.layout, self.styles, &fonts, within, point);
        let Some(host) = host else {
            return found;
        };
        // An empty line or an empty editor holds the caret itself.
        let element = if self.dom.get(within)?.tag() == Some("br") {
            self.dom.get(within)?.parent
        } else {
            within
        };
        let is_empty = self.dom.text_content(element).trim().is_empty();
        found
            .filter(|point| !is_empty && editing_host(self.dom, point.slot) == Some(host))
            .or_else(|| Some(whole_node(self.dom, element, point_in(self.dom, element)?).0))
    }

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

fn point_in(dom: &SlabDom, slot: u32) -> Option<TextPoint> {
    Some(TextPoint {
        slot,
        generation: dom.get(slot)?.generation,
        offset: 0,
    })
}

pub(super) fn ancestors(dom: &SlabDom, slot: u32) -> impl Iterator<Item = u32> + '_ {
    std::iter::successors(Some(slot), |&cur| {
        let node = dom.get(cur)?;
        if node.parent == NO_NODE {
            node.shadow_host
        } else {
            Some(node.parent)
        }
    })
    .take(MAX_ANCESTOR_HOPS)
}

/// Return the outermost editable element around `slot`.
fn editing_host(dom: &SlabDom, slot: u32) -> Option<u32> {
    let mut host = None;
    for slot in ancestors(dom, slot) {
        match dom.get(slot)?.attr("contenteditable").map(str::trim) {
            Some(value) if value.eq_ignore_ascii_case("false") => break,
            Some(_) => host = Some(slot),
            None => {}
        }
    }
    host
}

/// How a press on an element changes the selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Press {
    /// The selection stays as it is.
    Nothing,
    /// Only the caret moves, because the mouse drags the element.
    Caret,
    Drag,
}

pub(super) fn press_kind(dom: &SlabDom, styles: &StyleMap, slot: u32) -> Press {
    let is_editable = editing_host(dom, slot).is_some();
    for around in ancestors(dom, slot) {
        let Some(node) = dom.get(around) else {
            break;
        };
        let Some(tag) = node.tag() else {
            continue;
        };
        if CONTROLS
            .iter()
            .any(|control| tag.eq_ignore_ascii_case(control))
        {
            return Press::Nothing;
        }
        let is_link = tag.eq_ignore_ascii_case("a") && node.attr("href").is_some();
        let is_image = around == slot && tag.eq_ignore_ascii_case("img");
        let is_draggable = node
            .attr("draggable")
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("true"));
        if is_draggable || ((is_link || is_image) && !is_editable) {
            return Press::Caret;
        }
    }
    if is_selectable(dom, styles, slot) {
        Press::Drag
    } else {
        Press::Nothing
    }
}

/// Return the selected offsets from the unit `first` to the unit `last`.
fn field_selection(first: (usize, usize), last: (usize, usize)) -> TextSelection {
    TextSelection {
        start: first.0.min(last.0),
        end: first.1.max(last.1),
        backward: last.0 < first.0,
    }
}

/// Return the `unit` around `offset` in the text of a field.
fn field_unit(text: &str, offset: usize, unit: Unit) -> (usize, usize) {
    let mut units = 0;
    let byte = text
        .char_indices()
        .find(|(_, ch)| {
            units += ch.len_utf16();
            units > offset
        })
        .map_or(text.len(), |(index, _)| index);
    let (start, end) = match unit {
        Unit::Character => return (offset, offset),
        Unit::Word => word_range(text, byte),
        Unit::Paragraph => (
            text[..byte].rfind('\n').map_or(0, |at| at + 1),
            text[byte..].find('\n').map_or(text.len(), |at| byte + at),
        ),
    };
    let utf16 = |byte: usize| text[..byte].encode_utf16().count();
    (utf16(start), utf16(end))
}

impl InputContext<'_> {
    pub(super) fn read_document<R>(
        &self,
        child: Option<&ChildRef>,
        read: impl FnOnce(&Document<'_>) -> R,
    ) -> Option<R> {
        let frame = &*self.frame;
        let path = path_to(frame, child)?;
        let none = crate::font_face::FontFaceRegistry::default();
        let mut scroll = (frame.viewport.scroll_x, frame.viewport.scroll_y);
        let mut origin = (0.0, 0.0);
        for inner in &path {
            origin.0 += inner.content.x - scroll.0;
            origin.1 += inner.content.y - scroll.1;
            scroll = inner.scroll;
        }
        Some(match path.last() {
            None => read(&Document {
                dom: &frame.dom,
                layout: &frame.layout,
                styles: &frame.styles,
                origin,
                scroll,
                faces: &frame.font_faces,
            }),
            Some(inner) => read(&Document {
                dom: self.dom(child)?,
                layout: &inner.layout,
                styles: &inner.styles,
                origin,
                scroll,
                faces: &none,
            }),
        })
    }

    /// Return the frame and the node where the selection of the mouse started.
    pub(super) fn drag_start(&self) -> Option<(Option<u64>, u32)> {
        let drag = self.frame.selecting.drag?;
        let slot = match drag.kind {
            DragKind::Page(start, _) => start.slot,
            DragKind::Field { slot, .. } => slot,
        };
        Some((drag.frame_id, slot))
    }

    /// Return whether the mouse selects text now.
    pub(super) const fn is_selecting(&self) -> bool {
        self.frame.selecting.drag.is_some()
    }

    /// Return the selected text of the page or iframe `child`.
    pub(super) fn selected_text(&self, child: Option<&ChildRef>) -> String {
        let text = self.read_document(child, |document| {
            SelectedText::of(document.dom, Some(document.styles))
                .map(|text| text.visible_text(document.dom, document.styles))
        });
        text.flatten().unwrap_or_default()
    }

    fn selection_of(&self, child: Option<&ChildRef>) -> Option<PageSelection> {
        self.dom(child)?.page_selection()
    }

    /// Set the selection of a document. Return whether a `selectstart` listener canceled it.
    fn select(
        &mut self,
        element: &ElementRef,
        selection: Option<PageSelection>,
        starts: bool,
    ) -> bool {
        if !starts && self.selection_of(element.child.as_ref()) == selection {
            return false;
        }
        if self
            .send(element, UserEvent::Select { selection, starts })
            .prevented
        {
            return true;
        }
        let is_agent = matches!(
            element.child.as_ref().map(|child| &child.store),
            Some(ChildStore::Agent(_))
        );
        // A script realm keeps the selection itself.
        if self.frame.js_actor.is_none()
            && !is_agent
            && let Some(dom) = document_dom_mut(self.frame, element.child.as_ref())
        {
            dom.set_page_selection(selection);
        }
        bump_version(self.frame);
        false
    }

    /// Put the caret of the text field under a press, or select the word or line there.
    pub(super) fn press_field(&mut self, target: &Target) {
        let extends = self.frame.keys.modifiers.shift;
        let unit = self.frame.selecting.unit();
        let (slot, at) = (target.slot, target.at);
        let is_field = self
            .dom(target.child.as_ref())
            .and_then(|dom| dom.get_checked(slot, target.generation))
            .is_some_and(is_text_field);
        if !is_field {
            return;
        }
        let first = self.read_document(target.child.as_ref(), |document| {
            let offset = document.field_offset(slot, at)?;
            let old = document.dom.get(slot)?.selection;
            let text = editable_value(document.dom, slot);
            let last = field_unit(&text, offset, unit);
            Some(match old {
                Some(old) if extends => {
                    let anchor = if old.backward { old.end } else { old.start };
                    ((anchor, anchor), last)
                }
                _ => (last, last),
            })
        });
        let Some((first, last)) = first.flatten() else {
            return;
        };
        self.set_field_selection(target.child.as_ref(), slot, field_selection(first, last));
        self.frame.selecting.drag = Some(Drag {
            frame_id: target.child.as_ref().map(|child| child.frame_id),
            unit,
            kind: DragKind::Field {
                slot,
                generation: target.generation,
                first,
            },
        });
    }

    fn set_field_selection(
        &mut self,
        child: Option<&ChildRef>,
        slot: u32,
        selection: TextSelection,
    ) {
        if let Some(node) = document_dom_mut(self.frame, child).and_then(|dom| dom.get_mut(slot))
            && node.selection != Some(selection)
        {
            node.selection = Some(selection);
            bump_version(self.frame);
        }
    }

    /// Start a selection of page text at a press that no listener canceled.
    pub(super) fn press_text(&mut self, target: &Target) {
        let element = super::input::element_of(target);
        if self.frame.selecting.drag.is_some() {
            // A text field has the caret now.
            self.select(&element, None, false);
            return;
        }
        let unit = self.frame.selecting.unit();
        let old = self.selection_of(target.child.as_ref());
        let extends = self.frame.keys.modifiers.shift && old.is_some();
        self.frame.ensure_layout_fresh();
        let found = self.read_document(target.child.as_ref(), |document| {
            let dom = document.dom;
            dom.get_checked(target.slot, target.generation)?;
            let kind = press_kind(dom, document.styles, target.slot);
            if kind == Press::Nothing {
                return None;
            }
            let at = document.text_at(target.at);
            Some((
                kind,
                at.map(|at| unit_around(dom, document.styles, at, unit)),
            ))
        });
        let Some((kind, found)) = found.flatten() else {
            return;
        };
        let Some((start, end)) = found else {
            self.select(&element, None, false);
            return;
        };
        if let Some(old) = old.filter(|_| extends) {
            self.frame.selecting.drag = Some(Drag {
                frame_id: target.child.as_ref().map(|child| child.frame_id),
                unit,
                kind: DragKind::Page(old.anchor, old.anchor),
            });
            self.drag_page(
                target.child.as_ref(),
                (old.anchor, old.anchor),
                target.at,
                unit,
            );
            return;
        }
        let selection = PageSelection {
            anchor: start,
            focus: end,
        };
        let is_canceled = self.select(&element, Some(selection), unit == Unit::Character);
        if kind == Press::Drag && !is_canceled {
            self.frame.selecting.drag = Some(Drag {
                frame_id: target.child.as_ref().map(|child| child.frame_id),
                unit,
                kind: DragKind::Page(start, end),
            });
        }
    }

    /// Extend the selection to the pointer at `(x, y)` in the viewport of the page.
    pub(super) fn drag_selection(&mut self, (x, y): (f32, f32)) {
        let Some(drag) = self.frame.selecting.drag else {
            return;
        };
        let child = match drag.frame_id.map(|id| child_by_frame(self.frame, id)) {
            None => None,
            Some(Some(child)) => Some(child),
            Some(None) => {
                self.frame.selecting.drag = None;
                return;
            }
        };
        self.frame.ensure_layout_fresh();
        let origin = self.read_document(child.as_ref(), |document| document.origin);
        let Some(origin) = origin else {
            return;
        };
        let at = (x - origin.0, y - origin.1);
        match drag.kind {
            DragKind::Page(start, end) => {
                self.drag_page(child.as_ref(), (start, end), at, drag.unit);
            }
            DragKind::Field {
                slot,
                generation,
                first,
            } => {
                let last = self.read_document(child.as_ref(), |document| {
                    document.dom.get_checked(slot, generation)?;
                    let offset = document.field_offset(slot, at)?;
                    Some(field_unit(
                        &editable_value(document.dom, slot),
                        offset,
                        drag.unit,
                    ))
                });
                if let Some(last) = last.flatten() {
                    self.set_field_selection(child.as_ref(), slot, field_selection(first, last));
                }
            }
        }
    }

    fn drag_page(
        &mut self,
        child: Option<&ChildRef>,
        first: (TextPoint, TextPoint),
        at: (f32, f32),
        unit: Unit,
    ) {
        let next = self.read_document(child, |document| {
            let dom = document.dom;
            let last = unit_around(dom, document.styles, document.text_at(at)?, unit);
            // The first unit stays selected on both sides of it.
            let goes_back = SelectedText::between(dom, None, first.0, last.0)
                .is_some_and(|text| text.is_backward);
            let selection = if goes_back {
                PageSelection {
                    anchor: first.1,
                    focus: last.0,
                }
            } else {
                PageSelection {
                    anchor: first.0,
                    focus: last.1,
                }
            };
            let body = body_slot(dom)?;
            Some((selection, body, dom.get(body)?.generation))
        });
        if let Some((selection, slot, generation)) = next.flatten() {
            let element = ElementRef {
                child: child.cloned(),
                slot,
                generation,
            };
            self.select(&element, Some(selection), false);
        }
    }

    /// End the selection with the mouse. Tell a field about its selected text.
    pub(super) fn end_drag(&mut self) {
        let Some(drag) = self.frame.selecting.drag.take() else {
            return;
        };
        let DragKind::Field {
            slot, generation, ..
        } = drag.kind
        else {
            return;
        };
        let child = drag.frame_id.and_then(|id| child_by_frame(self.frame, id));
        let has_text = child.is_some() == drag.frame_id.is_some()
            && self
                .dom(child.as_ref())
                .and_then(|dom| dom.get_checked(slot, generation)?.selection)
                .is_some_and(|selection| selection.start != selection.end);
        if has_text {
            let field = ElementRef {
                child,
                slot,
                generation,
            };
            self.send_event(&field, "select", false);
        }
    }

    /// Let the selection of the page use `key`. Return `None` when it does not.
    ///
    /// In an editable element, the arrow keys move the caret.
    pub(super) fn press_in_page(
        &mut self,
        key: &str,
        modifiers: WireModifiers,
    ) -> Option<WireInputOutcome> {
        let target = self.key_target()?;
        let is_command = modifiers.ctrl || modifiers.meta;
        if is_command && !modifiers.alt && key.eq_ignore_ascii_case("a") {
            return self.select_everything(&target);
        }
        let motion = motion_of(key, modifiers)?;
        self.frame.ensure_layout_fresh();
        let host = self.editor(&target);
        if host.is_none() && !modifiers.shift {
            return None;
        }
        let old = self.selection_of(target.child.as_ref())?;
        let keeps_x = matches!(motion, Motion::Up | Motion::Down);
        let goal_x = self.frame.selecting.goal_x.filter(|_| keeps_x);
        let step = self.read_document(target.child.as_ref(), |document| {
            let page = CaretPage {
                dom: document.dom,
                layout: document.layout,
                styles: document.styles,
                fonts: &|run: &InlineRun| document.font(run),
                within: host,
            };
            let text = SelectedText::between(document.dom, None, old.anchor, old.focus);
            // Without Shift, the first arrow key goes to the end of the selection.
            let is_sideways = matches!(motion, Motion::Left | Motion::Right);
            if let Some(text) = text.filter(|_| !modifiers.shift && is_sideways) {
                let to_anchor = (motion == Motion::Left) != text.is_backward;
                let to = if to_anchor { old.anchor } else { old.focus };
                return Some((to, None));
            }
            let goal_x = goal_x.or_else(|| page.caret_x(old.focus))?;
            Some((page.step(old.focus, motion, goal_x)?, Some(goal_x)))
        });
        let Some((focus, goal_x)) = step.flatten() else {
            return Some(self.outcome(true));
        };
        self.frame.selecting.goal_x = goal_x.filter(|_| keeps_x);
        let anchor = if modifiers.shift { old.anchor } else { focus };
        self.select(&target, Some(PageSelection { anchor, focus }), false);
        self.show_caret(target.child.as_ref());
        Some(self.outcome(true))
    }

    /// Return the editable element around `target`.
    pub(super) fn editor(&self, target: &ElementRef) -> Option<u32> {
        editing_host(self.dom(target.child.as_ref())?, target.slot)
    }

    /// Select all text of the page, or of the editable element with the focus.
    fn select_everything(&mut self, target: &ElementRef) -> Option<WireInputOutcome> {
        let dom = self.dom(target.child.as_ref())?;
        let slot = editing_host(dom, target.slot).or_else(|| body_slot(dom))?;
        let (anchor, focus) = whole_node(dom, slot, point_in(dom, slot)?);
        self.select(target, Some(PageSelection { anchor, focus }), true);
        Some(self.outcome(true))
    }

    /// Return whether the editable element around `target` shows all white space.
    pub(super) fn shows_all_spaces(&self, target: &ElementRef) -> bool {
        let host = self.editor(target);
        let shown = self.read_document(target.child.as_ref(), |document| {
            let style = document.styles.get(&host?)?;
            Some(matches!(
                style.white_space,
                WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces
            ))
        });
        shown.flatten() == Some(true)
    }

    /// Scroll until the user sees the moving end of the selection.
    pub(super) fn show_caret(&mut self, child: Option<&ChildRef>) {
        self.frame.ensure_layout_fresh();
        let found = self.read_document(child, |document| {
            let focus = document.dom.page_selection()?.focus;
            let fonts = |run: &InlineRun| document.font(run);
            let (dom, layout) = (document.dom, document.layout);
            let caret = caret_rect(dom, layout, document.styles, &fonts, focus)?;
            let element = ancestors(dom, focus.slot).find(|&slot| {
                dom.get(slot).is_some_and(|node| node.tag().is_some()) && layout.get(slot).is_some()
            })?;
            let bounds = layout.get(element)?.bounds;
            let part = Rect {
                x: caret.x - bounds.x,
                y: caret.y - bounds.y,
                width: 1.0,
                height: caret.height,
            };
            Some((element, dom.get(element)?.generation, part))
        });
        if let Some((slot, generation, part)) = found.flatten() {
            let element = ElementRef {
                child: child.cloned(),
                slot,
                generation,
            };
            reveal_caret(self.frame, &element, part);
        }
    }

    /// Copy the selected text of a document that has no script realm.
    pub(super) fn copy_without_realm(&mut self) -> Option<WireInputOutcome> {
        if self.frame.js_actor.is_some() || self.focused().is_some_and(|t| self.is_field(&t)) {
            return None;
        }
        let child = self.key_target()?.child;
        let text = self.selected_text(child.as_ref());
        self.frame.keys.copied_text = Some(Some(text).filter(|text| !text.is_empty())?);
        Some(self.outcome(true))
    }

    fn is_field(&self, target: &ElementRef) -> bool {
        self.dom(target.child.as_ref())
            .and_then(|dom| dom.get_checked(target.slot, target.generation))
            .is_some_and(is_text_field)
    }
}

fn motion_of(key: &str, modifiers: WireModifiers) -> Option<Motion> {
    if modifiers.alt || modifiers.meta {
        return None;
    }
    Some(match (key, modifiers.ctrl) {
        ("ArrowLeft", false) => Motion::Left,
        ("ArrowLeft", true) => Motion::WordLeft,
        ("ArrowRight", false) => Motion::Right,
        ("ArrowRight", true) => Motion::WordRight,
        ("ArrowUp", _) => Motion::Up,
        ("ArrowDown", _) => Motion::Down,
        ("Home", false) => Motion::LineStart,
        ("Home", true) => Motion::Start,
        ("End", false) => Motion::LineEnd,
        ("End", true) => Motion::End,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use axp_browser_ipc::{RendererToHost, WireInputEvent};

    use super::*;
    use crate::engine::CoreRenderer;

    const FRAME: u64 = 1;

    struct Window {
        renderer: CoreRenderer,
        frame_id: u64,
    }

    impl Window {
        fn open(body: &str) -> Self {
            let html = format!(
                "<!doctype html><body style='margin:0;font-size:20px;line-height:30px'>{body}</body>"
            );
            let mut renderer = CoreRenderer::new();
            let reply = renderer
                .open_url(FRAME, "https://example.test/", Some(&html), Vec::new())
                .expect("open");
            let RendererToHost::Navigated { frame_id, .. } = reply else {
                panic!("unexpected reply: {reply:?}");
            };
            Self { renderer, frame_id }
        }

        fn send(&mut self, event: WireInputEvent) -> WireInputOutcome {
            let reply = self.renderer.handle_input_event(self.frame_id, event);
            match reply.expect("input") {
                RendererToHost::InputOutcome(outcome) => outcome,
                other => panic!("unexpected reply: {other:?}"),
            }
        }

        fn down(&mut self, (x, y): (u32, u32)) {
            self.send(WireInputEvent::PointerDown { x, y, button: 0 });
        }

        fn up(&mut self, (x, y): (u32, u32)) {
            self.send(WireInputEvent::PointerUp { x, y, button: 0 });
        }

        fn drag(&mut self, from: (u32, u32), to: (u32, u32)) {
            self.down(from);
            self.send(WireInputEvent::PointerMove { x: to.0, y: to.1 });
            self.up(to);
        }

        fn key(&mut self, key: &str, modifiers: WireModifiers) -> WireInputOutcome {
            self.send(WireInputEvent::Modifiers(modifiers));
            let outcome = self.send(WireInputEvent::KeyDown {
                key: key.to_owned(),
            });
            self.send(WireInputEvent::KeyUp {
                key: key.to_owned(),
            });
            self.send(WireInputEvent::Modifiers(WireModifiers::default()));
            outcome
        }

        /// Return the selected text of the page.
        fn selected(&self) -> String {
            let dom = self.renderer.dom(self.frame_id).expect("dom");
            let styles = crate::css::compute_styles(dom);
            SelectedText::of(dom, Some(&styles))
                .map(|text| text.visible_text(dom, &styles))
                .unwrap_or_default()
        }

        fn text(&self, id: &str) -> String {
            let dom = self.renderer.dom(self.frame_id).expect("dom");
            let node = dom.iter_slots().find(|n| n.attr("id") == Some(id));
            dom.text_content(node.expect("element").slot_index)
        }
    }

    const CTRL: WireModifiers = WireModifiers {
        ctrl: true,
        alt: false,
        shift: false,
        meta: false,
    };
    const SHIFT: WireModifiers = WireModifiers {
        ctrl: false,
        alt: false,
        shift: true,
        meta: false,
    };
    const TWO_LINES: &str = "<div id=a>First line here</div><div id=b>Second line</div>";

    #[test]
    fn dragging_selects_the_text_between_the_two_places() {
        let mut window = Window::open(TWO_LINES);
        window.drag((0, 15), (399, 45));
        assert_eq!(window.selected(), "First line here\nSecond line");
        window.drag((399, 45), (0, 45));
        assert_eq!(window.selected(), "Second line");
        window.drag((5, 15), (5, 15));
        assert_eq!(window.selected(), "");
    }

    #[test]
    fn more_clicks_select_a_word_and_a_paragraph() {
        let mut window = Window::open(TWO_LINES);
        for expected in ["", "First", "First line here"] {
            window.down((12, 15));
            window.up((12, 15));
            assert_eq!(window.selected(), expected);
        }
    }

    #[test]
    fn keys_select_all_extend_and_copy() {
        let mut window = Window::open(TWO_LINES);
        window.key("a", CTRL);
        assert_eq!(window.selected(), "First line here\nSecond line");
        let copied = window.key("c", CTRL).copied_text;
        assert_eq!(copied.as_deref(), Some("First line here\nSecond line"));
        window.drag((0, 15), (0, 15));
        window.key("ArrowRight", SHIFT);
        window.key("ArrowRight", SHIFT);
        assert_eq!(window.selected(), "Fi");
        window.key("End", SHIFT);
        assert_eq!(window.selected(), "First line here");
        window.key("ArrowLeft", SHIFT);
        assert_eq!(window.selected(), "First line her");
        window.key("ArrowDown", SHIFT);
        assert_eq!(window.selected(), "First line here\nSecond line");
    }

    #[test]
    fn a_press_with_shift_extends_the_selection() {
        let mut window = Window::open(TWO_LINES);
        window.drag((0, 15), (0, 15));
        window.send(WireInputEvent::Modifiers(SHIFT));
        window.drag((399, 15), (399, 15));
        assert_eq!(window.selected(), "First line here");
    }

    #[test]
    fn controls_and_unselectable_text_keep_the_selection() {
        let mut window = Window::open(
            "<div>First</div><div><button style='height:30px'>Go</button></div>\
             <div style='user-select:none'>None</div><div><a href='#x'>Link</a></div>",
        );
        window.drag((0, 15), (399, 15));
        window.drag((10, 45), (10, 45));
        window.drag((0, 75), (30, 75));
        assert_eq!(window.selected(), "First");
        window.drag((2, 105), (30, 105));
        assert_eq!(window.selected(), "");
    }

    const LOG: &str = "<div id=log></div><script>const log = t => \
        document.getElementById('log').textContent += t + ';';</script>";

    #[test]
    fn scripts_see_the_selection_of_the_user() {
        let mut window = Window::open(&format!(
            "{TWO_LINES}{LOG}<script>\
             document.addEventListener('selectstart', e => log('start ' + e.target.nodeName));\
             document.addEventListener('selectionchange', () => log(getSelection().toString()));\
             </script>"
        ));
        window.drag((0, 15), (399, 15));
        assert_eq!(window.selected(), "First line here");
        let log = window.text("log");
        assert!(log.starts_with("start "), "{log}");
        assert!(log.ends_with(";First line here;"), "{log}");
    }

    #[test]
    fn a_script_can_cancel_and_change_the_selection() {
        let mut window = Window::open(&format!(
            "{TWO_LINES}{LOG}<script>\
             a.addEventListener('selectstart', e => e.preventDefault());\
             b.addEventListener('mouseup', () => getSelection().selectAllChildren(a));\
             </script>"
        ));
        window.drag((0, 15), (399, 15));
        assert_eq!(window.selected(), "");
        window.drag((0, 45), (399, 45));
        assert_eq!(window.selected(), "First line here");
    }

    #[test]
    fn a_double_click_tells_scripts_the_number_of_clicks() {
        let mut window = Window::open(&format!(
            "<div id=a style='height:30px'>Text</div>{LOG}<script>\
             for (const t of ['mousedown', 'click', 'dblclick'])\
               a.addEventListener(t, e => log(t + e.detail));\
             </script>"
        ));
        for _ in 0..2 {
            window.down((5, 15));
            window.up((5, 15));
        }
        assert_eq!(
            window.text("log"),
            "mousedown1;click1;mousedown2;click2;dblclick2;"
        );
    }

    #[test]
    fn dragging_in_a_text_field_selects_its_text() {
        let mut window = Window::open(
            "<input id=f value='one two' style='display:block;height:30px;width:200px;\
             font-size:20px;padding:0;border:0'>",
        );
        let field = |window: &Window| {
            let dom = window.renderer.dom(window.frame_id).expect("dom");
            let node = dom.iter_slots().find(|n| n.attr("id") == Some("f"));
            let selection = node.expect("field").selection.expect("selection");
            (selection.start, selection.end)
        };
        window.drag((0, 15), (190, 15));
        assert_eq!(field(&window), (0, 7));
        window.drag((190, 15), (190, 15));
        assert_eq!(field(&window), (7, 7));
        window.down((5, 15));
        window.up((5, 15));
        window.down((5, 15));
        assert_eq!(field(&window), (0, 3));
    }

    #[test]
    fn typing_in_an_editor_goes_to_the_caret() {
        let mut window = Window::open(&format!(
            "<div id=e contenteditable style='height:30px'>onetwo</div>{LOG}"
        ));
        window.drag((0, 15), (0, 15));
        for _ in 0..3 {
            window.key("ArrowRight", WireModifiers::default());
        }
        for text in ["-", "+"] {
            window.send(WireInputEvent::TextInput {
                text: text.to_owned(),
            });
        }
        assert_eq!(window.text("e"), "one-+two");
        window.key("Backspace", WireModifiers::default());
        assert_eq!(window.text("e"), "one-two");
        window.key("ArrowLeft", SHIFT);
        assert_eq!(window.selected(), "-");
        window.key("Delete", WireModifiers::default());
        assert_eq!(window.text("e"), "onetwo");
    }

    #[test]
    fn text_in_an_iframe_can_be_selected() {
        let mut window = Window::open(&format!(
            "<iframe id=i style='border:0;width:300px;height:60px' \
             srcdoc=\"<body style='margin:0;font-size:20px;line-height:30px'>Inner text</body>\">\
             </iframe>{LOG}"
        ));
        window.drag((0, 15), (290, 15));
        assert_eq!(window.key("c", CTRL).copied_text, None);
        let script = "log(document.getElementById('i').contentWindow.getSelection().toString())";
        window
            .renderer
            .eval_script(window.frame_id, script)
            .expect("script");
        assert_eq!(window.text("log"), "Inner text;");
    }
}
