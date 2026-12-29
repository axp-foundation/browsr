//! Scrolling that shows an element to the user and to agents.

use std::sync::Arc;

use crate::css::StyleMap;
use crate::error::CoreEngineError;
use crate::layout::{Align, LayoutTree, Rect, Viewport, compute_layout};

use super::actions::check_activation_hit_test;
use super::child_frames::{
    ChildRef, child_at, child_by_frame, child_view, document_dom, document_dom_mut, entry_size,
    max_scroll, set_child_scroll,
};
use super::frame_state::FrameState;
use super::iframe_paint::iframe_content_box;
use super::input_context::{ElementRef, bump_version};

const MAX_DEPTH: usize = 8;

/// Document of an iframe on the way to an element, with its place in the document around it.
pub(super) struct Inner {
    pub(super) child: ChildRef,
    /// The `<iframe>` in the document around it. `None` is in a page of another process.
    pub(super) iframe: Option<u32>,
    /// Content box of the `<iframe>`, in coordinates of the document around it.
    pub(super) content: Rect,
    pub(super) scroll: (f32, f32),
    pub(super) layout: LayoutTree,
    pub(super) styles: Arc<StyleMap>,
}

/// Scroll what is around `element` until the user can see it. Return whether something moved.
pub(super) fn reveal(frame: &mut FrameState, element: &ElementRef) -> bool {
    reveal_part(frame, element, None, Align::IfHidden)
}

/// Scroll until the user sees the caret at `part` of the box of `element`.
pub(super) fn reveal_caret(frame: &mut FrameState, element: &ElementRef, part: Rect) -> bool {
    reveal_part(frame, element, Some(part), Align::IfHidden)
}

/// Scroll what is around `element` until `part` of its box is visible.
///
/// `part` is relative to the box. `None` is all of it.
fn reveal_part(
    frame: &mut FrameState,
    element: &ElementRef,
    part: Option<Rect>,
    align: Align,
) -> bool {
    let is_root = document_dom(frame, element.child.as_ref())
        .and_then(|dom| dom.get(element.slot)?.tag())
        .is_some_and(|t| t.eq_ignore_ascii_case("html") || t.eq_ignore_ascii_case("body"));
    if is_root {
        // The page itself is always in view.
        return false;
    }
    frame.ensure_layout_fresh();
    let Some(path) = path_to(frame, element.child.as_ref()) else {
        return false;
    };
    let layout = path.last().map_or(&frame.layout, |inner| &inner.layout);
    let Some(bounds) = layout.get(element.slot).map(|b| b.bounds) else {
        return false;
    };
    let mut part = part.map_or(bounds, |part| Rect {
        x: bounds.x + part.x,
        y: bounds.y + part.y,
        ..part
    });
    let mut slot = element.slot;
    let mut is_moved = false;
    for inner in path.into_iter().rev() {
        let shown = inner.layout.reveal(slot, part, align);
        is_moved |= move_areas(frame, Some(&inner.child), &shown.areas);
        let view = (inner.content.width, inner.content.height);
        let to = if inner.layout.is_fixed_to_window(slot) {
            inner.scroll
        } else {
            page_offset(&inner.layout, shown.part, inner.scroll, view, align)
        };
        if to != inner.scroll {
            set_child_scroll(frame, &inner.child, to);
            is_moved = true;
        }
        let in_content = Rect {
            x: inner.content.x + shown.part.x - to.0,
            y: inner.content.y + shown.part.y - to.1,
            ..shown.part
        };
        part = visible_part(in_content, inner.content);
        let Some(iframe) = inner.iframe else {
            if is_moved {
                frame.layout_dirty = true;
                bump_version(frame);
            }
            return is_moved;
        };
        slot = iframe;
    }
    let shown = frame.layout.reveal(slot, part, align);
    let is_fixed = frame.layout.is_fixed_to_window(slot);
    is_moved |= move_areas(frame, None, &shown.areas);
    if !is_fixed {
        let from = (frame.viewport.scroll_x, frame.viewport.scroll_y);
        let view = (frame.viewport.width, frame.viewport.height);
        let to = page_offset(&frame.layout, shown.part, from, view, align);
        if to != from {
            (frame.viewport.scroll_x, frame.viewport.scroll_y) = to;
            is_moved = true;
        }
    }
    if is_moved {
        frame.layout_dirty = true;
        bump_version(frame);
    }
    is_moved
}

/// Show the element `slot` of the page to an agent that acts on it.
pub(super) fn show_to_agent(frame: &mut FrameState, slot: u32, generation: u32) {
    let element = ElementRef {
        child: None,
        slot,
        generation,
    };
    let is_moved = reveal(frame, &element)
        | reveal_part(frame, &element, center_of(frame, slot), Align::IfHidden);
    if is_moved {
        frame.history_scroll.cancel_restore();
        frame.ensure_layout_fresh();
    }
}

/// Bring the center of the element `slot` of the page to a place where an agent can click it.
///
/// An area whose sticky header covers the element scrolls it to the center.
pub(super) fn bring_to_pointer(
    frame: &mut FrameState,
    slot: u32,
    generation: u32,
) -> Result<(), CoreEngineError> {
    show_to_agent(frame, slot, generation);
    let Err(error) = check_activation_hit_test(frame, slot) else {
        return Ok(());
    };
    let element = ElementRef {
        child: None,
        slot,
        generation,
    };
    let page = (frame.viewport.scroll_x, frame.viewport.scroll_y);
    let areas: Vec<_> = frame
        .layout
        .scroll_areas_around(slot)
        .into_iter()
        .map(|(around, area)| (around, area.offset))
        .collect();
    if !reveal_part(frame, &element, center_of(frame, slot), Align::Center) {
        return Err(error);
    }
    frame.ensure_layout_fresh();
    if check_activation_hit_test(frame, slot).is_ok() {
        frame.history_scroll.cancel_restore();
        return Ok(());
    }
    // Something else covers it, so the page stays as the user left it.
    move_areas(frame, None, &areas);
    (frame.viewport.scroll_x, frame.viewport.scroll_y) = page;
    frame.layout_dirty = true;
    frame.ensure_layout_fresh();
    Err(error)
}

/// Return the pixel in the center of the element `slot` of the page, relative to its box.
fn center_of(frame: &FrameState, slot: u32) -> Option<Rect> {
    frame.layout.get(slot).map(|b| Rect {
        x: b.bounds.width * 0.5,
        y: b.bounds.height * 0.5,
        width: 1.0,
        height: 1.0,
    })
}

/// Return the documents from the page to `child`, from outer to inner.
pub(super) fn path_to(frame: &FrameState, child: Option<&ChildRef>) -> Option<Vec<Inner>> {
    let mut iframes = Vec::new();
    let mut path: Vec<Inner> = Vec::new();
    let mut next = child.cloned();
    while let Some(child) = next {
        if iframes.len() == MAX_DEPTH {
            return None;
        }
        if frame.frame_tree.entry_of(child.frame_id) == Some(child.frame_id) {
            path.push(open_entry(frame, child)?);
            break;
        }
        let node = frame.frame_tree.node(child.frame_id)?;
        iframes.push(node.iframe_slot?);
        next = node
            .parent
            .filter(|&parent| parent != frame.frame_tree.root_frame_id())
            .map(|parent| child_by_frame(frame, parent).ok_or(()))
            .transpose()
            .ok()?;
    }
    for iframe in iframes.into_iter().rev() {
        let inner = open_iframe(frame, path.last(), iframe)?;
        path.push(inner);
    }
    Some(path)
}

/// Lay out the document in the `<iframe>` at `slot` of `outer`, or of the page for `None`.
fn open_iframe(frame: &FrameState, outer: Option<&Inner>, slot: u32) -> Option<Inner> {
    let (layout, styles) = outer.map_or((&frame.layout, &frame.styles), |outer| {
        (&outer.layout, &outer.styles)
    });
    let box_ = layout.get(slot)?;
    let content = iframe_content_box(box_, styles.get(&slot));
    let child = child_at(
        frame,
        outer.map(|outer| &outer.child),
        slot,
        box_.slot_generation,
    )?;
    open_document(frame, child, Some(slot), content)
}

/// Lay out `child`, whose iframe is in a page of another process.
///
/// Its viewport takes the place of the viewport of the page, because its input is relative to it.
fn open_entry(frame: &FrameState, child: ChildRef) -> Option<Inner> {
    let (width, height) = entry_size(frame, child.frame_id);
    let content = Rect {
        x: frame.viewport.scroll_x,
        y: frame.viewport.scroll_y,
        width,
        height,
    };
    open_document(frame, child, None, content)
}

fn open_document(
    frame: &FrameState,
    child: ChildRef,
    iframe: Option<u32>,
    content: Rect,
) -> Option<Inner> {
    let (dom, scroll) = child_view(frame, &child)?;
    let viewport = Viewport {
        width: content.width.max(1.0),
        height: content.height.max(1.0),
        scroll_x: scroll.0,
        scroll_y: scroll.1,
    };
    let styles = super::viewport::styles_in_viewport(dom, viewport);
    let layout = compute_layout(dom, &styles, viewport);
    Some(Inner {
        child,
        iframe,
        content,
        scroll,
        layout,
        styles,
    })
}

fn move_areas(
    frame: &mut FrameState,
    child: Option<&ChildRef>,
    areas: &[(u32, (f32, f32))],
) -> bool {
    let Some(dom) = document_dom_mut(frame, child) else {
        return false;
    };
    let mut is_moved = false;
    for &(slot, to) in areas {
        is_moved |= dom.set_element_scroll(slot, to);
    }
    is_moved
}

/// Return the scroll offset at which a document of the size `view` shows `part`.
fn page_offset(
    layout: &LayoutTree,
    part: Rect,
    from: (f32, f32),
    view: (f32, f32),
    align: Align,
) -> (f32, f32) {
    let limit = max_scroll(layout, view.0, view.1);
    let to =
        |from: f32, start, size, view, limit: f32| match align.distance(start, size, from, view) {
            0.0 => from,
            by => (from + by).clamp(0.0, limit),
        };
    (
        to(from.0, part.x, part.width, view.0, limit.0),
        to(from.1, part.y, part.height, view.1, limit.1),
    )
}

/// Return the piece of `part` inside `view`, or its nearest edge when it is outside.
fn visible_part(part: Rect, view: Rect) -> Rect {
    let axis = |start: f32, size: f32, view_start: f32, view_size: f32| {
        let view_end = view_start + view_size;
        let from = start.clamp(view_start, view_end);
        let to = (start + size).clamp(view_start, view_end);
        (from, to - from)
    };
    let (x, width) = axis(part.x, part.width, view.x, view.width);
    let (y, height) = axis(part.y, part.height, view.y, view.height);
    Rect {
        x,
        y,
        width,
        height,
    }
}
