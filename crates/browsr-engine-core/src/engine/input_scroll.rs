//! Scrolling by the wheel, the keyboard, and agents.

use browsr_ipc::WireInputOutcome;

use crate::js::activation::UserEvent;

use super::child_frames::{
    Scroller, Target, child_view, document_dom_mut, element_scrollers, locate, set_child_scroll,
    user_scroll_limit,
};
use super::frame_state::FrameState;
use super::input::element_of;
use super::input_context::{ElementRef, InputContext, bump_version};
use super::reveal::path_to;

/// How far one step scrolls.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum ScrollStep {
    /// Distance in CSS pixels.
    Pixels(f32, f32),
    /// Vertical distance as a part of the visible height.
    Pages(f32),
}

impl ScrollStep {
    fn pixels(self, height: f32) -> (f32, f32) {
        match self {
            Self::Pixels(dx, dy) => (dx, dy),
            Self::Pages(part) => (0.0, height * part),
        }
    }
}

/// What one element or document did with a step.
pub(super) enum Moved {
    Yes,
    /// It is at its end, and what is around it can scroll.
    No,
    /// It is at its end and keeps the step.
    Kept,
}

impl InputContext<'_> {
    /// Tell the page that the wheel turned. Scroll what is under the pointer when no script stops it.
    pub(super) fn wheel(&mut self, dx: f32, dy: f32) -> WireInputOutcome {
        let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
        let by = (finite(dx), finite(dy));
        let target = self
            .frame
            .last_pointer_xy
            .and_then(|(x, y)| locate(self.frame, x, y));
        if let Some(target) = target {
            let mouse = self.mouse(target.at);
            let sent = self.send(&element_of(&target), UserEvent::Wheel { mouse, by });
            if sent.prevented {
                return self.outcome(false);
            }
        }
        self.scroll_at_pointer(ScrollStep::Pixels(by.0, by.1))
    }

    /// Scroll what is around the focused element, else what is under the pointer.
    pub(super) fn scroll_by_key(&mut self, step: ScrollStep) -> WireInputOutcome {
        self.frame.ensure_layout_fresh();
        let Some(target) = self.focused() else {
            return self.scroll_at_pointer(step);
        };
        let Some((scrollers, has_page)) = self.scrollers_around(&target) else {
            return self.outcome(false);
        };
        let is_moved = scroll_chain(self.frame, &scrollers, step, has_page);
        self.outcome(is_moved)
    }

    /// Return what scrolls `target`, from outer to inner, and whether the page is around it.
    fn scrollers_around(&self, target: &ElementRef) -> Option<(Vec<Scroller>, bool)> {
        let path = path_to(self.frame, target.child.as_ref())?;
        let has_page = path.first().is_none_or(|inner| inner.iframe.is_some());
        let mut scrollers = Vec::new();
        let mut around = has_page.then_some((&self.frame.layout, None));
        for inner in &path {
            if let (Some((layout, child)), Some(iframe)) = (around, inner.iframe) {
                scrollers.extend(element_scrollers(layout, child, iframe));
            }
            let (width, height) = (inner.content.width, inner.content.height);
            let limit = user_scroll_limit(&inner.layout, width, height);
            scrollers.push(Scroller::Document(inner.child.clone(), limit));
            around = Some((&inner.layout, Some(&inner.child)));
        }
        let (layout, child) = around?;
        scrollers.extend(element_scrollers(layout, child, target.slot));
        Some((scrollers, has_page))
    }

    fn scroll_at_pointer(&mut self, step: ScrollStep) -> WireInputOutcome {
        let scrollers = self
            .frame
            .last_pointer_xy
            .and_then(|(x, y)| locate(self.frame, x, y))
            .map(|Target { scrollers, .. }| scrollers)
            .unwrap_or_default();
        let has_page = self.frame.child_input.entry.is_none();
        let is_moved = scroll_chain(self.frame, &scrollers, step, has_page);
        self.outcome(is_moved)
    }
}

/// Scroll the innermost of `scrollers` that can still move, else the page. Return whether one moved.
///
/// Without `has_page`, the page of this process is not around them.
///
/// `scrollers` go from outer to inner.
pub(super) fn scroll_chain(
    frame: &mut FrameState,
    scrollers: &[Scroller],
    step: ScrollStep,
    has_page: bool,
) -> bool {
    for scroller in scrollers.iter().rev() {
        match scroll_one(frame, scroller, step) {
            Moved::Yes => return true,
            Moved::Kept => return false,
            Moved::No => {}
        }
    }
    has_page && scroll_page(frame, step)
}

/// Scroll the element or the document of an iframe within its limits.
pub(super) fn scroll_one(frame: &mut FrameState, scroller: &Scroller, step: ScrollStep) -> Moved {
    let moved = match scroller {
        Scroller::Document(child, limit) => {
            let height = frame.viewport.height;
            let Some((_, from)) = child_view(frame, child) else {
                return Moved::No;
            };
            let to = stepped(from, step.pixels(height), *limit);
            if to == from {
                Moved::No
            } else {
                set_child_scroll(frame, child, to);
                Moved::Yes
            }
        }
        Scroller::Element(child, slot, area) => {
            let (dx, dy) = step.pixels(area.port.height);
            let (dx, dy) = (
                if area.user.0 { dx } else { 0.0 },
                if area.user.1 { dy } else { 0.0 },
            );
            let to = area.clamp((area.offset.0 + dx, area.offset.1 + dy));
            if to != area.offset {
                let delta = (to.0 - area.offset.0, to.1 - area.offset.1);
                if let Some(dom) = document_dom_mut(frame, child.as_ref()) {
                    dom.set_element_scroll(*slot, to);
                }
                if child.is_none() && frame.layout.shift_element_scroll(*slot, delta, to) {
                    frame
                        .pipeline
                        .sync_from_layout(&frame.layout, &frame.styles);
                    frame
                        .pipeline
                        .record_element_scroll(Some(*slot), frame.mutation_seq);
                } else {
                    frame.layout_dirty = true;
                }
                Moved::Yes
            } else if (dy != 0.0 && !area.chains.1) || (dx != 0.0 && !area.chains.0) {
                Moved::Kept
            } else {
                Moved::No
            }
        }
    };
    if matches!(moved, Moved::Yes) {
        if matches!(scroller, Scroller::Document(..)) {
            frame
                .pipeline
                .record_element_scroll(None, frame.mutation_seq);
        }
        bump_version(frame);
    }
    moved
}

/// Scroll the page within its limits. Return whether it moved.
pub(super) fn scroll_page(frame: &mut FrameState, step: ScrollStep) -> bool {
    frame.ensure_layout_fresh();
    let limit = user_scroll_limit(&frame.layout, frame.viewport.width, frame.viewport.height);
    let from = (frame.viewport.scroll_x, frame.viewport.scroll_y);
    let to = stepped(from, step.pixels(frame.viewport.height), limit);
    if to == from {
        return false;
    }
    frame.history_scroll.cancel_restore();
    (frame.viewport.scroll_x, frame.viewport.scroll_y) = to;
    (
        frame.layout.viewport.scroll_x,
        frame.layout.viewport.scroll_y,
    ) = to;
    frame.pipeline.update_root_scroll(to, frame.mutation_seq);
    bump_version(frame);
    true
}

/// Move `from` by `by` up to `limit`. An axis with the limit zero stays.
fn stepped(from: (f32, f32), by: (f32, f32), limit: (f32, f32)) -> (f32, f32) {
    let axis = |from: f32, by: f32, limit: f32| {
        if by == 0.0 || limit <= 0.0 {
            from
        } else {
            (from + by).clamp(0.0, limit)
        }
    };
    (axis(from.0, by.0, limit.0), axis(from.1, by.1, limit.1))
}
