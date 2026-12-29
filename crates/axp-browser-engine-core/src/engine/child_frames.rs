//! Lookup of `<iframe>` documents that this process renders, and hit tests through them.

use std::sync::Arc;

use crate::css::StyleMap;
use crate::dom::{NO_NODE, SlabDom};
use crate::layout::{HitTestOutcome, LayoutTree, ScrollArea, Viewport, compute_layout};

use super::agent_pool::AgentKey;
use super::frame_state::FrameState;
use super::iframe_paint::iframe_content_box;

const MAX_HIT_DEPTH: usize = 8;

/// An `<iframe>` document inside the page of a [`FrameState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ChildRef {
    pub(super) frame_id: u64,
    pub(super) store: ChildStore,
}

/// Place that holds the document of a child frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ChildStore {
    /// `FrameState::child_frames` under this document ID. The page has the same origin.
    Local(u32),
    /// The agent of another origin of the same site.
    Agent(AgentKey),
}

/// Element of a child document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ChildElement {
    pub(super) frame_id: u64,
    pub(super) slot: u32,
    pub(super) generation: u32,
}

/// Child elements that the user interacts with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct ChildInput {
    /// Element with the focus.
    pub(super) focused: Option<ChildElement>,
    /// Element that the primary button went down on.
    pub(super) pressed: Option<ChildElement>,
    /// Element under the pointer.
    pub(super) hovered: Option<ChildElement>,
    /// Element of the page or of a child document from which the Tab key starts.
    pub(super) tab_start: Option<ChildElement>,
    /// Document that the pointer is in, when its iframe is in a page of another process.
    pub(super) entry: Option<u64>,
}

/// Return the child document with `frame_id`.
pub(super) fn child_by_frame(frame: &FrameState, frame_id: u64) -> Option<ChildRef> {
    if let Some(key) = frame.agent_pool.key_for_frame(frame_id) {
        return Some(ChildRef {
            frame_id,
            store: ChildStore::Agent(key.clone()),
        });
    }
    let doc_id = frame.frame_tree.doc_id_for_frame(frame_id)??;
    frame
        .child_frames
        .contains_key(&doc_id)
        .then_some(ChildRef {
            frame_id,
            store: ChildStore::Local(doc_id),
        })
}

/// Return the document inside the `<iframe>` at `slot` of `parent`, or of the page for `None`.
pub(super) fn child_at(
    frame: &FrameState,
    parent: Option<&ChildRef>,
    slot: u32,
    generation: u32,
) -> Option<ChildRef> {
    let tree = &frame.frame_tree;
    let is_current = |doc_id: u32| {
        frame
            .child_frames
            .get(&doc_id)
            .is_some_and(|doc| doc.generation == generation)
    };
    let Some(parent) = parent else {
        let frame_id = tree.frame_id_for_parent_slot(None, slot);
        // The page keeps its same-origin documents and its error pages under the iframe slot.
        // An error page belongs to a frame of another process.
        if is_current(slot) {
            return Some(ChildRef {
                frame_id: frame_id.unwrap_or(frame.frame_id),
                store: ChildStore::Local(slot),
            });
        }
        let hosted = |id: u64| {
            frame.agent_pool.key_for_frame(id).map(|key| ChildRef {
                frame_id: id,
                store: ChildStore::Agent(key.clone()),
            })
        };
        return frame_id.and_then(hosted).or_else(|| {
            frame
                .agent_pool
                .frame_id_for_iframe_slot(slot, generation)
                .and_then(hosted)
        });
    };
    let frame_id = tree
        .children_of(parent.frame_id)
        .iter()
        .copied()
        .find(|&id| tree.node(id).is_some_and(|n| n.iframe_slot == Some(slot)))?;
    child_by_frame(frame, frame_id).filter(|child| match child.store {
        ChildStore::Local(doc_id) => is_current(doc_id),
        ChildStore::Agent(_) => true,
    })
}

/// Return the DOM and the scroll offset of `child`.
pub(super) fn child_view<'f>(
    frame: &'f FrameState,
    child: &ChildRef,
) -> Option<(&'f SlabDom, (f32, f32))> {
    match &child.store {
        ChildStore::Local(doc_id) => {
            let doc = frame.child_frames.get(doc_id)?;
            Some((&doc.dom, doc.scroll))
        }
        ChildStore::Agent(key) => {
            let doc = frame.agent_pool.get_agent(key)?.docs.get(&child.frame_id)?;
            Some((&doc.dom, (doc.scroll_x, doc.scroll_y)))
        }
    }
}

/// Return the DOM of `child`, or of the page for `None`.
pub(super) fn document_dom<'f>(
    frame: &'f FrameState,
    child: Option<&ChildRef>,
) -> Option<&'f SlabDom> {
    match child {
        None => Some(&frame.dom),
        Some(child) => child_view(frame, child).map(|(dom, _)| dom),
    }
}

/// Return the DOM of `child`, or of the page for `None`, for changes.
pub(super) fn document_dom_mut<'f>(
    frame: &'f mut FrameState,
    child: Option<&ChildRef>,
) -> Option<&'f mut SlabDom> {
    let Some(child) = child else {
        return Some(&mut frame.dom);
    };
    match &child.store {
        ChildStore::Local(doc_id) => frame.child_frames.get_mut(doc_id).map(|doc| &mut doc.dom),
        ChildStore::Agent(key) => frame
            .agent_pool
            .get_agent_mut(key)?
            .docs
            .get_mut(&child.frame_id)
            .map(|doc| &mut doc.dom),
    }
}

/// Scroll `child` to `to`.
pub(super) fn set_child_scroll(frame: &mut FrameState, child: &ChildRef, to: (f32, f32)) {
    match &child.store {
        ChildStore::Local(doc_id) => {
            if let Some(doc) = frame.child_frames.get_mut(doc_id) {
                doc.scroll = to;
            }
        }
        ChildStore::Agent(key) => {
            if let Some(doc) = frame
                .agent_pool
                .get_agent_mut(key)
                .and_then(|agent| agent.docs.get_mut(&child.frame_id))
            {
                (doc.scroll_x, doc.scroll_y) = to;
            }
        }
    }
}

/// What a user scrolls inside the page.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Scroller {
    /// The document of an iframe, with its largest scroll offset.
    Document(ChildRef, (f32, f32)),
    /// An element in a document. `None` is the page.
    Element(Option<ChildRef>, u32, ScrollArea),
}

/// Return the elements around `slot` that scroll in `layout`, from outer to inner.
pub(super) fn element_scrollers<'l>(
    layout: &'l LayoutTree,
    child: Option<&'l ChildRef>,
    slot: u32,
) -> impl Iterator<Item = Scroller> + 'l {
    let areas = layout.scroll_areas_around(slot).into_iter().rev();
    areas.map(move |(slot, area)| Scroller::Element(child.cloned(), slot, area))
}

/// Element under a point of the viewport.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Target {
    /// Document of the element. `None` is the page.
    pub(super) child: Option<ChildRef>,
    pub(super) slot: u32,
    pub(super) generation: u32,
    /// The point in the viewport of that document.
    pub(super) at: (f32, f32),
    /// Everything around the element that scrolls it, from outer to inner, without the page.
    pub(super) scrollers: Vec<Scroller>,
}

/// Return how far a document with `layout` can scroll.
pub(super) fn max_scroll(layout: &LayoutTree, width: f32, height: f32) -> (f32, f32) {
    let (right, bottom) = layout.reach();
    ((right - width).max(0.0), (bottom - height).max(0.0))
}

/// Return how far the user can scroll a document with `layout`. Zero is an axis that only
/// scripts scroll.
pub(super) fn user_scroll_limit(layout: &LayoutTree, width: f32, height: f32) -> (f32, f32) {
    let limit = max_scroll(layout, width, height);
    let (on_x, on_y) = layout.page_user_axes();
    (
        if on_x { limit.0 } else { 0.0 },
        if on_y { limit.1 } else { 0.0 },
    )
}

/// Find the element of the page itself at `(x, y)` in its viewport.
///
/// The root element takes the part of the viewport that no box covers.
pub(super) fn page_slot_at(frame: &mut FrameState, x: u32, y: u32) -> Option<u32> {
    frame.ensure_layout_fresh();
    let (x, y) = (x as f32, y as f32);
    let viewport = &frame.viewport;
    let point = (x + viewport.scroll_x, y + viewport.scroll_y);
    // The document has a box too.
    let is_element = |slot| {
        frame
            .dom
            .get(slot)
            .is_some_and(|node| node.is_real_element())
    };
    let slot = match frame.layout.hit_test_point(point.0, point.1) {
        HitTestOutcome::Hit { slot_index } if is_element(slot_index) => slot_index,
        HitTestOutcome::Hit { .. } => root_slot(&frame.dom)?,
        HitTestOutcome::Miss if x < viewport.width && y < viewport.height => root_slot(&frame.dom)?,
        // What is behind an inert element gets the mouse. A disabled element keeps it away.
        HitTestOutcome::BlockedByInert { slot_index } if frame.dom.is_inert(slot_index) => {
            slot_index
        }
        HitTestOutcome::Miss | HitTestOutcome::BlockedByInert { .. } => return None,
    };
    frame.dom.pointer_target(slot)
}

/// Find the element at `(x, y)` in the viewport of the page, inside iframes too.
pub(super) fn locate(frame: &mut FrameState, x: u32, y: u32) -> Option<Target> {
    if let Some(entry) = frame.child_input.entry {
        return locate_in_entry(frame, entry, (x as f32, y as f32));
    }
    let slot_index = page_slot_at(frame, x, y)?;
    let frame = &*frame;
    let at = (x as f32, y as f32);
    let point = (
        at.0 + frame.viewport.scroll_x,
        at.1 + frame.viewport.scroll_y,
    );
    let mut target = Target {
        child: None,
        slot: slot_index,
        generation: frame.dom.get(slot_index)?.generation,
        at,
        scrollers: element_scrollers(&frame.layout, None, slot_index).collect(),
    };
    let mut next = enter_iframe(frame, &mut target, &frame.layout, &frame.styles, point);
    for _ in 1..MAX_HIT_DEPTH {
        let Some((layout, styles, point)) = next else {
            break;
        };
        next = enter_iframe(frame, &mut target, &layout, &styles, point);
    }
    Some(target)
}

/// Find the element at `at` in the viewport of the document `entry`.
fn locate_in_entry(frame: &mut FrameState, entry: u64, at: (f32, f32)) -> Option<Target> {
    frame.ensure_layout_fresh();
    let frame = &*frame;
    let child = child_by_frame(frame, entry)?;
    let mut target = Target {
        child: None,
        slot: NO_NODE,
        generation: 0,
        at,
        scrollers: Vec::new(),
    };
    let size = entry_size(frame, entry);
    let mut next = Some(enter_document(frame, &mut target, child, size, at)?);
    for _ in 1..MAX_HIT_DEPTH {
        let Some((layout, styles, point)) = next else {
            break;
        };
        next = enter_iframe(frame, &mut target, &layout, &styles, point);
    }
    Some(target)
}

/// Return the size of the viewport of the document `entry`.
pub(super) fn entry_size(frame: &FrameState, entry: u64) -> (f32, f32) {
    let (width, height) = frame.frame_tree.viewport_size(entry);
    (width as f32, height as f32)
}

/// Move `target` to the element inside when it is an `<iframe>` with a document.
///
/// `point` is in the coordinates of `layout`. Return the layout, the styles, and the point of the
/// inner document.
fn enter_iframe(
    frame: &FrameState,
    target: &mut Target,
    layout: &LayoutTree,
    styles: &StyleMap,
    point: (f32, f32),
) -> Option<(LayoutTree, Arc<StyleMap>, (f32, f32))> {
    let is_iframe = document_dom(frame, target.child.as_ref())?
        .get(target.slot)?
        .tag()
        .is_some_and(|t| t.eq_ignore_ascii_case("iframe"));
    if !is_iframe {
        return None;
    }
    let content = iframe_content_box(layout.get(target.slot)?, styles.get(&target.slot));
    if !content.contains(point.0, point.1) {
        return None;
    }
    let child = child_at(frame, target.child.as_ref(), target.slot, target.generation)?;
    let at = (point.0 - content.x, point.1 - content.y);
    enter_document(frame, target, child, (content.width, content.height), at)
}

/// Move `target` to the element at `at` in the viewport of `child`, which has the size `size`.
///
/// Return the layout, the styles, and the point of that document.
fn enter_document(
    frame: &FrameState,
    target: &mut Target,
    child: ChildRef,
    size: (f32, f32),
    at: (f32, f32),
) -> Option<(LayoutTree, Arc<StyleMap>, (f32, f32))> {
    let (dom, scroll) = child_view(frame, &child)?;
    let viewport = Viewport {
        width: size.0.max(1.0),
        height: size.1.max(1.0),
        scroll_x: scroll.0,
        scroll_y: scroll.1,
    };
    let styles = super::viewport::styles_in_viewport(dom, viewport);
    let layout = compute_layout(dom, &styles, viewport);
    let inner = (at.0 + scroll.0, at.1 + scroll.1);
    let slot = match layout.hit_test_point(inner.0, inner.1) {
        HitTestOutcome::Hit { slot_index } => slot_index,
        HitTestOutcome::BlockedByInert { slot_index } if dom.is_inert(slot_index) => slot_index,
        HitTestOutcome::Miss | HitTestOutcome::BlockedByInert { .. } => body_slot(dom)?,
    };
    let slot = dom.pointer_target(slot)?;
    target.slot = slot;
    target.generation = dom.get(slot)?.generation;
    target.at = at;
    let limit = user_scroll_limit(&layout, viewport.width, viewport.height);
    let inner_areas = element_scrollers(&layout, Some(&child), slot);
    target
        .scrollers
        .push(Scroller::Document(child.clone(), limit));
    target.scrollers.extend(inner_areas);
    target.child = Some(child);
    Some((layout, styles, inner))
}

/// Return the `<html>` element of `dom`. It takes the part of the viewport that no box covers.
pub(crate) fn root_slot(dom: &SlabDom) -> Option<u32> {
    dom.iter_slots()
        .find(|n| n.tag().is_some_and(|t| t.eq_ignore_ascii_case("html")))
        .map(|n| n.slot_index)
}

/// Return the `<body>` of `dom`.
pub(super) fn body_slot(dom: &SlabDom) -> Option<u32> {
    dom.iter_slots()
        .find(|n| n.tag().is_some_and(|t| t.eq_ignore_ascii_case("body")))
        .map(|n| n.slot_index)
}
