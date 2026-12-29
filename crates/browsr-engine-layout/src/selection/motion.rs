//! Moves of the caret with the keyboard.

use std::collections::HashMap;

use crate::css::StyleMap;
use crate::dom::{NodeKind, SlabDom};
use crate::layout::{LayoutTree, Rect};

use super::caret::{caret_rect, is_break, text_near};
use super::empty_lines::{EmptyLine, empty_lines};
use super::model::{TextPoint, shown_children, utf16_offset};
use super::runs::{PlacedRun, RunFonts, around, place_runs};
use super::selectable::is_selectable;

/// One step of the caret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    /// Move left by one character.
    Left,
    /// Move right by one character.
    Right,
    /// Move left to the start of the previous word.
    WordLeft,
    /// Move right to the end of the next word.
    WordRight,
    /// Move up one visual line.
    Up,
    /// Move down one visual line.
    Down,
    /// Move to the start of the current line.
    LineStart,
    /// Move to the end of the current line.
    LineEnd,
    /// Move to the start of the document or editable container.
    Start,
    /// Move to the end of the document or editable container.
    End,
}

/// What a caret move needs to know about the document.
pub struct CaretPage<'a, 'f> {
    /// Document DOM containing the selected nodes.
    pub dom: &'a SlabDom,
    /// Computed layout tree matching `dom`.
    pub layout: &'a LayoutTree,
    /// Computed styles matching `dom`.
    pub styles: &'a StyleMap,
    /// Callback resolving font references for inline runs.
    pub fonts: RunFonts<'a, 'f>,
    /// Element that the caret stays in.
    pub within: Option<u32>,
}

/// Place where the caret can stop.
#[derive(Debug, Clone, Copy)]
struct Stop {
    /// Text node, or the element around an empty line.
    slot: u32,
    /// Byte in the text, or index of the child after the caret.
    byte: usize,
    /// Top and height of the line.
    line: (f32, f32),
}

impl<'a> CaretPage<'a, '_> {
    fn runs(&self) -> Vec<PlacedRun<'a>> {
        let mut cursors = HashMap::new();
        let mut known: HashMap<u32, bool> = HashMap::new();
        let mut runs = Vec::new();
        for layout_box in self.layout.boxes().iter().filter(|b| b.visible) {
            let placed = place_runs(self.dom, layout_box, Some(self.styles), &mut cursors);
            runs.extend(placed.into_iter().filter(|placed| {
                let slot = placed.run.slot_index;
                *known.entry(slot).or_insert_with(|| {
                    is_selectable(self.dom, self.styles, slot)
                        && self
                            .within
                            .is_none_or(|within| around(self.dom, slot).any(|s| s == within))
                })
            }));
        }
        runs
    }

    /// Return the empty lines that the caret can go to.
    fn empty_lines(&self) -> Vec<EmptyLine> {
        let is_reachable = |slot: u32| {
            is_selectable(self.dom, self.styles, slot)
                && self
                    .within
                    .is_none_or(|within| around(self.dom, slot).any(|s| s == within))
        };
        let breaks = self
            .dom
            .iter_slots()
            .map(|node| node.slot_index)
            .filter(|&slot| is_break(self.dom, slot) && is_reachable(slot));
        empty_lines(self.dom, self.layout, self.styles, self.fonts, breaks)
    }

    /// Put the empty lines between the stops in text, in the order of the document.
    fn add_empty_lines(&self, stops: Vec<Stop>) -> Vec<Stop> {
        let lines = self.empty_lines();
        let mut order = HashMap::new();
        let mut stack = vec![self.dom.document_slot()];
        while let Some(slot) = stack.pop() {
            order.insert(slot, order.len());
            stack.extend(shown_children(self.dom, slot).iter().rev());
        }
        let place = |slot: u32| order.get(&slot).copied().unwrap_or(usize::MAX);
        let text = stops.into_iter().map(|stop| (place(stop.slot), stop));
        let empty = lines.into_iter().map(|line| {
            let stop = Stop {
                slot: line.point.slot,
                byte: line.point.offset,
                line: (line.rect.y, line.rect.height),
            };
            (place(line.line_break), stop)
        });
        let mut all: Vec<(usize, Stop)> = text.chain(empty).collect();
        // The sort is stable, so the letters of a node stay in order.
        all.sort_by_key(|&(place, _)| place);
        all.into_iter().map(|(_, stop)| stop).collect()
    }

    fn stops(&self) -> Vec<Stop> {
        let mut stops: Vec<Stop> = Vec::new();
        let mut end: Option<Rect> = None;
        for placed in self.runs() {
            let rect = placed.rect;
            let slot = placed.run.slot_index;
            let continues =
                end.is_some_and(|end| end.y == rect.y && (end.x + end.width - rect.x).abs() < 0.5);
            end = Some(rect);
            for (index, (_, byte)) in placed.letters().into_iter().enumerate() {
                let is_same = stops
                    .last()
                    .is_some_and(|last| (last.slot, last.byte) == (slot, byte));
                // The end of a run and the start of the next one are one place.
                if index == 0 && continues && !is_same {
                    continue;
                }
                if is_same {
                    stops.pop();
                }
                stops.push(Stop {
                    slot,
                    byte,
                    line: (rect.y, rect.height),
                });
            }
        }
        self.add_empty_lines(stops)
    }

    fn point(&self, slot: u32, byte: usize) -> Option<TextPoint> {
        let node = self.dom.get(slot)?;
        let offset = match &node.kind {
            NodeKind::Text(text) => utf16_offset(text, byte),
            _ => byte,
        };
        Some(TextPoint {
            slot,
            generation: node.generation,
            offset,
        })
    }

    /// Return whether the caret at `stop` is where a word starts, or ends for `is_end`.
    fn is_word_edge(&self, stop: Stop, is_end: bool) -> bool {
        let Some(NodeKind::Text(text)) = self.dom.get(stop.slot).map(|node| &node.kind) else {
            return true;
        };
        let (before, after) = text.split_at_checked(stop.byte).unwrap_or((text, ""));
        let is_word = |ch: Option<char>| ch.is_some_and(|ch| ch.is_alphanumeric() || ch == '_');
        let (before, after) = (
            is_word(before.chars().next_back()),
            is_word(after.chars().next()),
        );
        if is_end {
            before && !after
        } else {
            after && !before
        }
    }

    /// Return the horizontal place of the caret at `point`.
    pub fn caret_x(&self, point: TextPoint) -> Option<f32> {
        caret_rect(self.dom, self.layout, self.styles, self.fonts, point).map(|rect| rect.x)
    }

    /// Move the caret from `from`. `goal_x` is where a move up or down wants to be.
    ///
    /// Return `None` when the caret cannot move there.
    pub fn step(&self, from: TextPoint, motion: Motion, goal_x: f32) -> Option<TextPoint> {
        if matches!(motion, Motion::Up | Motion::Down) {
            return self.other_line(from, motion == Motion::Up, goal_x);
        }
        let stops = self.stops();
        let index = || {
            let Some((slot, byte)) = text_near(self.dom, from) else {
                // The caret is in an empty line.
                return stops
                    .iter()
                    .position(|stop| stop.slot == from.slot && stop.byte >= from.offset)
                    .or_else(|| stops.iter().rposition(|stop| stop.slot == from.slot));
            };
            stops
                .iter()
                .position(|stop| stop.slot == slot && stop.byte >= byte)
                .or_else(|| stops.iter().rposition(|stop| stop.slot == slot))
        };
        let to = match motion {
            Motion::Start => stops.first(),
            Motion::End => stops.last(),
            Motion::Left => stops.get(index()?.checked_sub(1)?),
            Motion::Right => stops.get(index()? + 1),
            Motion::WordLeft => {
                let before = stops.get(..index()?)?;
                let edge = before.iter().rfind(|stop| self.is_word_edge(**stop, false));
                edge.or(before.first())
            }
            Motion::WordRight => {
                let after = stops.get(index()? + 1..)?;
                let edge = after.iter().find(|stop| self.is_word_edge(**stop, true));
                edge.or(after.last())
            }
            Motion::LineStart | Motion::LineEnd => {
                let index = index()?;
                let line = stops.get(index)?.line;
                let is_other = |stop: &Stop| stop.line != line;
                if motion == Motion::LineStart {
                    let first = stops[..index].iter().rposition(is_other);
                    stops.get(first.map_or(0, |other| other + 1))
                } else {
                    let next = stops[index..].iter().position(is_other);
                    stops.get(next.map_or(stops.len(), |other| index + other) - 1)
                }
            }
            Motion::Up | Motion::Down => None,
        }?;
        self.point(to.slot, to.byte)
    }

    fn other_line(&self, from: TextPoint, is_up: bool, goal_x: f32) -> Option<TextPoint> {
        let caret = caret_rect(self.dom, self.layout, self.styles, self.fonts, from)?;
        let middle = caret.y + caret.height * 0.5;
        // Distance to a line above or below.
        let distance = |rect: &Rect| {
            if is_up {
                middle - rect.y - rect.height
            } else {
                rect.y - middle
            }
        };
        let aside = |rect: &Rect| (rect.x - goal_x).max(goal_x - rect.x - rect.width).max(0.0);
        let text = self.runs().into_iter().map(|run| (run.rect, Ok(run)));
        let empty = self
            .empty_lines()
            .into_iter()
            .map(|line| (line.rect, Err(line.point)));
        let (_, to) = text
            .chain(empty)
            .filter(|(rect, _)| distance(rect) >= 0.0)
            .min_by(|(a, _), (b, _)| {
                let by_line = distance(a).total_cmp(&distance(b));
                by_line.then(aside(a).total_cmp(&aside(b)))
            })?;
        match to {
            Ok(run) => {
                let byte = run.byte_at(goal_x, self.styles, self.fonts);
                self.point(run.run.slot_index, byte)
            }
            Err(point) => Some(point),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::tests::{element_point, text_point};
    use super::super::runs::tests::{Page, fonts, page};
    use super::*;

    fn step(page: &Page, from: TextPoint, motion: Motion) -> Option<TextPoint> {
        let caret = CaretPage {
            dom: &page.dom,
            layout: &page.layout,
            styles: &page.styles,
            fonts: &fonts,
            within: None,
        };
        let goal_x = caret.caret_x(from).expect("caret");
        caret.step(from, motion, goal_x)
    }

    #[test]
    fn the_caret_moves_over_nodes_and_lines() {
        let page = page("<p id=a>one <b id=b>two</b></p><p id=c>three four</p>");
        let at = |id, offset| text_point(&page.dom, id, offset);
        let to = |from, motion| step(&page, from, motion);
        assert_eq!(to(at("a", 1), Motion::Right), Some(at("a", 2)));
        assert_eq!(to(at("a", 4), Motion::Right), Some(at("b", 1)));
        assert_eq!(to(at("b", 3), Motion::Right), Some(at("c", 0)));
        assert_eq!(to(at("c", 0), Motion::Left), Some(at("b", 3)));
        assert_eq!(to(at("a", 0), Motion::Left), None);
        assert_eq!(to(at("a", 1), Motion::WordRight), Some(at("a", 3)));
        assert_eq!(to(at("c", 8), Motion::WordLeft), Some(at("c", 6)));
        assert_eq!(to(at("b", 1), Motion::LineStart), Some(at("a", 0)));
        assert_eq!(to(at("a", 1), Motion::LineEnd), Some(at("b", 3)));
        assert_eq!(to(at("a", 0), Motion::Down), Some(at("c", 0)));
        assert_eq!(to(at("c", 0), Motion::Up), Some(at("a", 0)));
        assert_eq!(to(at("a", 1), Motion::End), Some(at("c", 10)));
        assert_eq!(to(at("c", 1), Motion::Down), None);
    }

    #[test]
    fn the_caret_stops_in_empty_lines() {
        let page = page("<p id=a>one</p><p id=b><br></p><p id=c>two<br><br>six</p>");
        let at = |id, offset| text_point(&page.dom, id, offset);
        let line = |id, offset| element_point(&page.dom, id, offset);
        let to = |from, motion| step(&page, from, motion);
        assert_eq!(to(at("a", 3), Motion::Right), Some(line("b", 0)));
        assert_eq!(to(at("a", 1), Motion::Down), Some(line("b", 0)));
        assert_eq!(to(line("b", 0), Motion::Right), Some(at("c", 0)));
        assert_eq!(to(line("b", 0), Motion::Left), Some(at("a", 3)));
        assert_eq!(to(at("c", 3), Motion::Right), Some(line("c", 2)));
        assert_eq!(to(at("c", 0), Motion::Down), Some(line("c", 2)));
        assert_eq!(to(line("c", 2), Motion::Up), Some(at("c", 0)));
    }
}
