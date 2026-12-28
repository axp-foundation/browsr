//! Scrolling that brings an element into view.

use super::tree::{LayoutTree, Rect};

/// Where an element goes when what is around it scrolls to show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Align {
    /// Stay when all of it is visible. Else move as little as possible, or to the center when
    /// nothing of it is visible.
    IfHidden,
    /// Go to the center.
    Center,
}

impl Align {
    /// Return how far a view at `view_start` scrolls to show the part `start` to `start + size`.
    pub(crate) fn distance(self, start: f32, size: f32, view_start: f32, view_size: f32) -> f32 {
        let to_center = (start + size * 0.5) - (view_start + view_size * 0.5);
        if self == Self::Center {
            return to_center;
        }
        let (before, after) = (start - view_start, start + size - view_start - view_size);
        if (before >= 0.0 && after <= 0.0) || (before <= 0.0 && after >= 0.0) {
            // It is fully visible, or it fills the view.
            0.0
        } else if start + size <= view_start || start >= view_start + view_size {
            if size > view_size { before } else { to_center }
        } else if (before < 0.0) == (size <= view_size) {
            before
        } else {
            after
        }
    }
}

/// What scrolls to show a part of a page.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Reveal {
    /// Slot and new offset of each area that moves, from inner to outer.
    pub(crate) areas: Vec<(u32, (f32, f32))>,
    /// Where the part stands afterwards, in page coordinates.
    pub(crate) part: Rect,
}

impl LayoutTree {
    /// Return the scrolling that shows `part` of the element `slot` in the areas around it.
    pub(crate) fn reveal(&self, slot: u32, mut part: Rect, align: Align) -> Reveal {
        let mut areas = Vec::new();
        for (around, area) in self.scroll_areas_around(slot) {
            let Some(outer) = self.get(around).filter(|_| around != slot) else {
                continue;
            };
            let (port_x, port_y) = (outer.bounds.x + area.port.x, outer.bounds.y + area.port.y);
            let by = (
                align.distance(part.x, part.width, port_x, area.port.width),
                align.distance(part.y, part.height, port_y, area.port.height),
            );
            let to = area.clamp((area.offset.0 + by.0, area.offset.1 + by.1));
            if to != area.offset {
                part.x -= to.0 - area.offset.0;
                part.y -= to.1 - area.offset.1;
                areas.push((around, to));
            }
        }
        Reveal { areas, part }
    }

    /// Return whether `slot` stays at its place in the window when the page scrolls.
    pub(crate) fn is_fixed_to_window(&self, slot: u32) -> bool {
        let mut next = Some(slot);
        for _ in 0..self.boxes().len() {
            let Some(b) = next.and_then(|slot| self.get(slot)) else {
                return false;
            };
            if b.is_fixed {
                return true;
            }
            next = b.parent_slot.filter(|&parent| parent != b.slot_index);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_moves_only_for_what_it_hides() {
        let distance = |start, size| Align::IfHidden.distance(start, size, 100.0, 50.0);
        // Visible, and larger than the view on both sides.
        assert_eq!(distance(110.0, 20.0), 0.0);
        assert_eq!(distance(50.0, 200.0), 0.0);
        // Cut at the start and at the end.
        assert_eq!(distance(90.0, 20.0), -10.0);
        assert_eq!(distance(140.0, 20.0), 10.0);
        // Too large for the view: the nearest edge comes in.
        assert_eq!(distance(120.0, 80.0), 20.0);
        assert_eq!(distance(60.0, 80.0), -10.0);
        // Out of view, before and after.
        assert_eq!(distance(0.0, 20.0), -115.0);
        assert_eq!(distance(300.0, 20.0), 185.0);
        assert_eq!(distance(300.0, 90.0), 200.0);
        assert_eq!(Align::Center.distance(110.0, 20.0, 100.0, 50.0), -5.0);
    }
}
