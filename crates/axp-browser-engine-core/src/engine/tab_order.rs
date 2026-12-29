//! Focus steps of the Tab key and of the arrow keys in a group of radio buttons.

use axp_browser_ipc::{WireInputFollowUp, WireInputOutcome, WireModifiers};

use crate::js::activation::{TabStops, UserEvent, next_radio};

use super::child_frames::{ChildElement, ChildRef, body_slot, child_at, child_by_frame};
use super::input_context::{ElementRef, InputContext, restyle_for_interaction};
use super::reveal::{path_to, reveal};

/// Documents that one key press goes through before it gives up.
const MAX_DOCUMENTS: usize = 256;

/// Place that the Tab key starts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum From {
    /// The end of the document where the key enters.
    End,
    Node(u32),
}

impl InputContext<'_> {
    /// Move the focus to the next element, or to the one before it.
    pub(super) fn tab(&mut self, backward: bool) -> WireInputOutcome {
        let last = self.last_place();
        // The body holds the focus after a click on text, and the key goes on from the click.
        let is_waiting = |at: &ElementRef| {
            let body = self.body_of(at.child.clone());
            body.as_ref() == Some(at) && last.as_ref().is_some_and(|last| last.child == at.child)
        };
        let focused = self.focused().filter(|at| !is_waiting(at));
        let (child, from) = match focused.or(last) {
            Some(element) => (element.child, From::Node(element.slot)),
            None => (self.entry_document(), From::End),
        };
        self.tab_from(child, from, backward)
    }

    /// Take the focus from a frame of another process: from the page around this frame for
    /// `None`, else from the iframe `from` of this page.
    pub(super) fn tab_into(&mut self, from: Option<u64>, backward: bool) -> WireInputOutcome {
        let from = match from {
            None => From::End,
            Some(frame_id) => {
                let tree = &self.frame.frame_tree;
                let children = tree.remote_children_of(tree.current_doc_frame_id());
                let iframe = children.into_iter().find(|(id, _)| *id == frame_id);
                iframe.map_or(From::End, |(_, slot)| From::Node(slot))
            }
        };
        self.tab_from(self.entry_document(), from, backward)
    }

    /// Remember `element` as the place from which the next Tab key starts.
    pub(super) fn start_tab_at(&mut self, element: &ElementRef) {
        let page = self.frame.frame_tree.current_doc_frame_id();
        self.frame.child_input.tab_start = Some(ChildElement {
            frame_id: element.child.as_ref().map_or(page, |child| child.frame_id),
            slot: element.slot,
            generation: element.generation,
        });
    }

    /// Return the element that the user clicked or that had the focus last.
    fn last_place(&self) -> Option<ElementRef> {
        let ChildElement {
            frame_id,
            slot,
            generation,
        } = self.frame.child_input.tab_start?;
        let is_page = frame_id == self.frame.frame_tree.current_doc_frame_id();
        let child = if is_page {
            None
        } else {
            Some(child_by_frame(self.frame, frame_id)?)
        };
        self.dom(child.as_ref())?.get_checked(slot, generation)?;
        Some(ElementRef {
            child,
            slot,
            generation,
        })
    }

    fn tab_from(
        &mut self,
        mut child: Option<ChildRef>,
        mut from: From,
        backward: bool,
    ) -> WireInputOutcome {
        self.frame.ensure_layout_fresh();
        let tree = &self.frame.frame_tree;
        let is_in_other_process = tree.current_doc_frame_id() != tree.root_frame_id();
        let mut starts_again = true;
        for _ in 0..MAX_DOCUMENTS {
            let Some(stops) = self.tab_stops(child.as_ref(), from) else {
                break;
            };
            let is_inner = child.is_some() || is_in_other_process;
            if from == From::End && stops.is_empty() && is_inner {
                // Keys scroll a document that has nothing for the focus.
                if let Some(body) = self.body_of(child.clone()) {
                    return self.focus_by_tab(&body);
                }
            }
            let Some(next) = stops.next(backward) else {
                let Some(inner) = child else {
                    if is_in_other_process {
                        let mut outcome = self.outcome(false);
                        outcome.follow_up = Some(WireInputFollowUp::TabOut { backward });
                        return outcome;
                    }
                    if !std::mem::take(&mut starts_again) {
                        break;
                    }
                    (child, from) = (None, From::End);
                    continue;
                };
                if self.frame.frame_tree.entry_of(inner.frame_id) == Some(inner.frame_id) {
                    let mut outcome = self.outcome(false);
                    outcome.follow_up = Some(WireInputFollowUp::TabOut { backward });
                    return outcome;
                }
                let Some(outer) = self.iframe_of(&inner) else {
                    break;
                };
                (child, from) = (outer.child, From::Node(outer.slot));
                continue;
            };
            let Some(generation) = self
                .dom(child.as_ref())
                .and_then(|dom| Some(dom.get(next)?.generation))
            else {
                break;
            };
            if !self.is_iframe(child.as_ref(), next) {
                return self.focus_by_tab(&ElementRef {
                    child,
                    slot: next,
                    generation,
                });
            }
            if let Some(inner) = child_at(self.frame, child.as_ref(), next, generation) {
                (child, from) = (Some(inner), From::End);
                continue;
            }
            if child.is_none()
                && let Some(outcome) = self.tab_to_process(next, generation, backward)
            {
                return outcome;
            }
            from = From::Node(next);
        }
        self.outcome(false)
    }

    /// Ask the browser to move the focus into the iframe `slot` of the page, if another process
    /// renders its document.
    fn tab_to_process(
        &mut self,
        slot: u32,
        generation: u32,
        backward: bool,
    ) -> Option<WireInputOutcome> {
        let tree = &self.frame.frame_tree;
        let children = tree.remote_children_of(tree.current_doc_frame_id());
        let (frame_id, _) = children.into_iter().find(|(_, iframe)| *iframe == slot)?;
        let iframe = ElementRef {
            child: None,
            slot,
            generation,
        };
        self.start_tab_at(&iframe);
        reveal(self.frame, &iframe);
        let mut outcome = self.outcome(true);
        outcome.follow_up = Some(WireInputFollowUp::TabInto { frame_id, backward });
        Some(outcome)
    }

    fn tab_stops(&self, child: Option<&ChildRef>, from: From) -> Option<TabStops> {
        let start = match from {
            From::End => None,
            From::Node(slot) => Some(slot),
        };
        let dom = self.dom(child)?;
        if child.is_none() {
            return Some(TabStops::of(dom, &self.frame.styles, start));
        }
        let path = path_to(self.frame, child)?;
        Some(TabStops::of(dom, &path.last()?.styles, start))
    }

    fn body_of(&self, child: Option<ChildRef>) -> Option<ElementRef> {
        let dom = self.dom(child.as_ref())?;
        let slot = body_slot(dom)?;
        let generation = dom.get(slot)?.generation;
        Some(ElementRef {
            child,
            slot,
            generation,
        })
    }

    /// Return the `<iframe>` element that shows the document `child`.
    fn iframe_of(&self, child: &ChildRef) -> Option<ElementRef> {
        let mut path = path_to(self.frame, Some(child))?;
        let slot = path.pop()?.iframe?;
        let outer = path.pop().map(|outer| outer.child);
        let generation = self.dom(outer.as_ref())?.get(slot)?.generation;
        Some(ElementRef {
            child: outer,
            slot,
            generation,
        })
    }

    fn is_iframe(&self, child: Option<&ChildRef>, slot: u32) -> bool {
        self.dom(child)
            .and_then(|dom| dom.get(slot)?.tag())
            .is_some_and(|tag| tag.eq_ignore_ascii_case("iframe"))
    }

    fn focus_by_tab(&mut self, target: &ElementRef) -> WireInputOutcome {
        let old = self.focused();
        if old.as_ref() == Some(target) {
            return self.outcome(false);
        }
        if !self.is_text_area(target) {
            self.select_in_field(target, true);
        }
        if !self.send(target, UserEvent::Focus).focus_moved {
            self.set_focus(Some(target));
        }
        if let Some(old) = &old {
            self.blur_other_realm(old, Some(target));
        }
        self.start_tab_at(target);
        restyle_for_interaction(self.frame);
        self.frame.history_scroll.cancel_restore();
        self.show_focused();
        self.outcome(true)
    }

    /// Choose the next radio button of the group with an arrow key.
    pub(super) fn step_radio(
        &mut self,
        key: &str,
        modifiers: WireModifiers,
    ) -> Option<WireInputOutcome> {
        let backward = match key {
            "ArrowUp" | "ArrowLeft" => true,
            "ArrowDown" | "ArrowRight" => false,
            _ => return None,
        };
        if modifiers.ctrl || modifiers.alt || modifiers.meta || modifiers.shift {
            return None;
        }
        let from = self.focused()?;
        let dom = self.dom(from.child.as_ref())?;
        let slot = next_radio(dom, from.slot, backward)?;
        if slot == from.slot {
            return Some(self.outcome(false));
        }
        let next = ElementRef {
            generation: dom.get(slot)?.generation,
            slot,
            child: from.child,
        };
        self.focus_by_tab(&next);
        let click = UserEvent::Event {
            event_type: "click".to_owned(),
            bubbles: true,
            cancelable: true,
            key: None,
        };
        self.send(&next, click);
        restyle_for_interaction(self.frame);
        Some(self.outcome(true))
    }
}
