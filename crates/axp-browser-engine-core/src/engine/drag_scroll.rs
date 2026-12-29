//! Scrolling while the user drags a selection out of what shows it.

use axp_browser_ipc::WireInputOutcome;

use crate::layout::{LayoutTree, Rect};

use super::child_frames::{
    ChildRef, Scroller, child_by_frame, element_scrollers, entry_size, user_scroll_limit,
};
use super::input_context::InputContext;
use super::input_scroll::{Moved, ScrollStep, scroll_one, scroll_page};
use super::reveal::path_to;

/// Shortest and longest way that one step scrolls, in CSS pixels.
const STEP: (f32, f32) = (8.0, 200.0);

/// Return how far `at` is outside `rect`, as the way to scroll.
fn way_out(rect: Rect, at: (f32, f32)) -> (f32, f32) {
    let axis = |at: f32, start: f32, len: f32| {
        let out = (at - start).min(0.0) + (at - start - len).max(0.0);
        if out == 0.0 {
            0.0
        } else {
            out.abs().clamp(STEP.0, STEP.1).copysign(out)
        }
    };
    (
        axis(at.0, rect.x, rect.width),
        axis(at.1, rect.y, rect.height),
    )
}

/// Part of the page that scrolls, with its place in the viewport of the page.
pub(super) type Port = (Scroller, Rect);

/// Add the elements around `slot` that scroll, from inner to outer. `offset` turns places in
/// `layout` into places in the viewport of the page.
fn add_elements(
    layout: &LayoutTree,
    child: Option<&ChildRef>,
    slot: u32,
    offset: (f32, f32),
    out: &mut Vec<Port>,
) {
    let mut around: Vec<_> = element_scrollers(layout, child, slot).collect();
    around.reverse();
    out.extend(around.into_iter().filter_map(|scroller| {
        let Scroller::Element(_, slot, area) = &scroller else {
            return None;
        };
        let bounds = layout.get(*slot)?.bounds;
        let rect = Rect {
            x: bounds.x + area.port.x + offset.0,
            y: bounds.y + area.port.y + offset.1,
            ..area.port
        };
        Some((scroller, rect))
    }));
}

impl InputContext<'_> {
    /// Scroll toward the pointer at `(x, y)` when it is outside what shows the selection.
    pub(super) fn drag_step(&mut self, x: i32, y: i32) -> WireInputOutcome {
        let at = (x as f32, y as f32);
        if let Some(outcome) = self.drag_scroll_bar(at) {
            return outcome;
        }
        let Some(ports) = self.drag_ports() else {
            return self.outcome(false);
        };
        let mut is_moved = false;
        for (scroller, rect) in ports {
            let way = way_out(rect, at);
            if way == (0.0, 0.0) {
                continue;
            }
            match scroll_one(self.frame, &scroller, ScrollStep::Pixels(way.0, way.1)) {
                Moved::Yes => {
                    is_moved = true;
                    break;
                }
                Moved::Kept => return self.outcome(false),
                Moved::No => {}
            }
        }
        let entry = self.frame.child_input.entry;
        let viewport = &self.frame.viewport;
        let (width, height) = entry.map_or((viewport.width, viewport.height), |entry| {
            entry_size(self.frame, entry)
        });
        if !is_moved && entry.is_none() {
            // The pointer cannot leave a window that fills the screen, so its last pixels count.
            let page = Rect {
                x: 1.0,
                y: 1.0,
                width: width - 3.0,
                height: height - 3.0,
            };
            let way = way_out(page, at);
            is_moved =
                way != (0.0, 0.0) && scroll_page(self.frame, ScrollStep::Pixels(way.0, way.1));
        }
        if is_moved {
            self.drag_selection((
                at.0.clamp(0.0, (width - 1.0).max(0.0)),
                at.1.clamp(0.0, (height - 1.0).max(0.0)),
            ));
        }
        self.outcome(is_moved)
    }

    /// Return what scrolls the start of the selection, from inner to outer, without the page.
    fn drag_ports(&mut self) -> Option<Vec<Port>> {
        let (frame_id, slot) = self.drag_start()?;
        self.frame.ensure_layout_fresh();
        let child = match frame_id {
            Some(id) => Some(child_by_frame(self.frame, id)?),
            None => None,
        };
        self.ports_around(child.as_ref(), slot)
    }

    /// Return what scrolls the element `slot` of `child`, from inner to outer, without the page.
    pub(super) fn ports_around(
        &self,
        child: Option<&ChildRef>,
        mut slot: u32,
    ) -> Option<Vec<Port>> {
        let frame = &*self.frame;
        let path = path_to(frame, child)?;
        // How far places in each document are from their places in the viewport of the page.
        let mut offsets = vec![(-frame.viewport.scroll_x, -frame.viewport.scroll_y)];
        let mut origins = Vec::with_capacity(path.len());
        for inner in &path {
            let around = offsets.last().copied().unwrap_or_default();
            let origin = (around.0 + inner.content.x, around.1 + inner.content.y);
            origins.push(origin);
            offsets.push((origin.0 - inner.scroll.0, origin.1 - inner.scroll.1));
        }
        let mut ports = Vec::new();
        for ((inner, origin), offset) in path.iter().zip(&origins).zip(&offsets[1..]).rev() {
            add_elements(&inner.layout, Some(&inner.child), slot, *offset, &mut ports);
            let (width, height) = (inner.content.width, inner.content.height);
            let limit = user_scroll_limit(&inner.layout, width, height);
            let rect = Rect {
                x: origin.0,
                y: origin.1,
                width,
                height,
            };
            ports.push((Scroller::Document(inner.child.clone(), limit), rect));
            let Some(iframe) = inner.iframe else {
                return Some(ports);
            };
            slot = iframe;
        }
        add_elements(&frame.layout, None, slot, offsets[0], &mut ports);
        Some(ports)
    }
}
