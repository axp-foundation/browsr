//! State and event delivery for one input event, in the page and in its iframes.

use std::collections::HashMap;
use std::sync::Arc;

use browsr_ipc::{WireInputOutcome, WireNavigation};

use crate::dom::SlabDom;
use crate::js::JsLimits;
use crate::js::activation::{KeyPhase, UserEvent, focusable_ancestor};
use crate::js::element::ElementHandle;
use crate::js::focus_forms::FocusChange;

use super::agent_pool::AgentKey;
use super::agent_routing::{
    PendingFetchMetaMap, child_agent_limits, drain_agent_messages, record_child_outcome,
    restore_agent_turn_state, sync_agent_local_storage, take_agent_turn_state,
};
use super::child_frames::{
    ChildElement, ChildInput, ChildRef, ChildStore, body_slot, child_by_frame, document_dom,
};
use super::frame_state::{FetchCacheMap, FrameState};
use super::frame_state_scripts::{Dispatched, dispatch_user_event_to_frame};
use super::reveal::reveal;

/// `localStorage` of each `(top-level site, origin)`.
pub(super) type StorageStore = HashMap<(String, String), HashMap<String, String>>;

/// Everything that the handling of one input event needs.
pub(super) struct InputContext<'a> {
    pub(super) frame: &'a mut FrameState,
    pub(super) fetch_cache: &'a Arc<FetchCacheMap>,
    pub(super) storage: &'a mut StorageStore,
    pub(super) fetch_meta: &'a mut PendingFetchMetaMap,
    /// Document that the event is for, when its iframe is in a page of another process. `None` is
    /// the page.
    pub(super) entry: Option<u64>,
}

/// Element of the page (`child` is `None`) or of an iframe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ElementRef {
    pub(super) child: Option<ChildRef>,
    pub(super) slot: u32,
    pub(super) generation: u32,
}

impl InputContext<'_> {
    pub(super) fn dom(&self, child: Option<&ChildRef>) -> Option<&SlabDom> {
        document_dom(self.frame, child)
    }

    /// Return the document that the event is for. `None` is the page.
    pub(super) fn entry_document(&self) -> Option<ChildRef> {
        child_by_frame(self.frame, self.entry?)
    }

    /// Return the element with the focus.
    pub(super) fn focused(&self) -> Option<ElementRef> {
        if let Some(element) = self.frame.child_input.focused {
            let child = child_by_frame(self.frame, element.frame_id)?;
            self.dom(Some(&child))?
                .get_checked(element.slot, element.generation)?;
            return Some(ElementRef {
                child: Some(child),
                slot: element.slot,
                generation: element.generation,
            });
        }
        let (slot, generation) = self.frame.focused_slot?;
        self.frame.dom.get_checked(slot, generation)?;
        Some(ElementRef {
            child: None,
            slot,
            generation,
        })
    }

    /// Return the element that receives key events: the focused one, else the `<body>`.
    pub(super) fn key_target(&self) -> Option<ElementRef> {
        self.focused().or_else(|| {
            let child = self.entry_document();
            let dom = self.dom(child.as_ref())?;
            let slot = body_slot(dom)?;
            Some(ElementRef {
                generation: dom.get(slot)?.generation,
                child,
                slot,
            })
        })
    }

    /// Record the focus without any event.
    pub(super) fn set_focus(&mut self, element: Option<&ElementRef>) {
        let (page, child) = match element {
            None => (None, None),
            Some(e) => match &e.child {
                None => (Some((e.slot, e.generation)), None),
                Some(child) => (
                    None,
                    Some(ChildElement {
                        frame_id: child.frame_id,
                        slot: e.slot,
                        generation: e.generation,
                    }),
                ),
            },
        };
        self.frame.focused_slot = page;
        self.frame.child_input.focused = child;
        if element.is_some() {
            let tree = &mut self.frame.frame_tree;
            let holder = child.map_or(tree.current_doc_frame_id(), |child| child.frame_id);
            tree.focus_frame(holder);
        }
    }

    /// Scroll the focused element into view.
    pub(super) fn show_focused(&mut self) {
        if let Some(element) = self.focused() {
            reveal(self.frame, &element);
        }
    }

    /// Return the nearest element at or above `element` that can take the focus.
    pub(super) fn focusable(&self, element: &ElementRef) -> Option<ElementRef> {
        let dom = self.dom(element.child.as_ref())?;
        let slot = focusable_ancestor(dom, element.slot)?;
        Some(ElementRef {
            child: element.child.clone(),
            slot,
            generation: dom.get(slot)?.generation,
        })
    }

    /// Deliver `event` to `target` in the realm of its document.
    pub(super) fn send(&mut self, target: &ElementRef, event: UserEvent) -> Dispatched {
        let doc_id = match target.child.as_ref().map(|c| (&c.store, c.frame_id)) {
            None => None,
            Some((ChildStore::Local(doc_id), _)) => Some(*doc_id),
            Some((ChildStore::Agent(key), frame_id)) => {
                self.frame.sync_user_state();
                let key = key.clone();
                return self.send_to_agent(&key, frame_id, target, event);
            }
        };
        let handle = ElementHandle {
            slot: target.slot,
            generation: target.generation,
            doc_id,
        };
        let key = self.frame.storage_key();
        let local_storage = self.storage.entry(key).or_default();
        dispatch_user_event_to_frame(self.frame, handle, event, self.fetch_cache, local_storage)
    }

    /// Deliver a plain event that bubbles.
    pub(super) fn send_event(
        &mut self,
        target: &ElementRef,
        event_type: &str,
        cancelable: bool,
    ) -> Dispatched {
        self.send(
            target,
            UserEvent::Event {
                event_type: event_type.to_owned(),
                bubbles: true,
                cancelable,
                key: None,
            },
        )
    }

    /// Deliver one step of a key stroke.
    pub(super) fn send_key(
        &mut self,
        target: &ElementRef,
        phase: KeyPhase,
        key: &str,
    ) -> Dispatched {
        let modifiers = self.frame.keys.modifiers.into();
        self.send(
            target,
            UserEvent::Key {
                phase,
                key: key.to_owned(),
                modifiers,
            },
        )
    }

    fn send_to_agent(
        &mut self,
        key: &AgentKey,
        frame_id: u64,
        target: &ElementRef,
        event: UserEvent,
    ) -> Dispatched {
        let frame = &mut *self.frame;
        let is_move = matches!(
            event,
            UserEvent::PointerMove { .. } | UserEvent::PointerLeave { .. }
        );
        let mut changed = !is_move;
        let limits = JsLimits {
            allow_jit: frame.allow_jit,
            ..JsLimits::default()
        };
        let tree = frame.frame_tree.clone();
        let (raf_mode, farbling_seed) = (frame.js_raf_mode, frame.js_farbling_seed);
        let Some(agent) = frame.agent_pool.get_agent_mut(key) else {
            return Dispatched::default();
        };
        let Some(doc) = agent.docs.get(&frame_id) else {
            return Dispatched::default();
        };
        let (origin, opaque) = (doc.origin.clone(), doc.opaque_origin);
        let handle = ElementHandle {
            slot: target.slot,
            generation: target.generation,
            doc_id: agent.realm_doc_id(doc),
        };
        // The realm belongs to the lead document. Others resolve their URL by document ID.
        let base_url = agent.lead_doc().map(|d| d.url.clone());
        let before = agent.local_storage.clone();
        let turn_state = take_agent_turn_state(agent, &tree);
        let (returned, result) = agent.actor.dispatch_user_event(
            turn_state,
            handle,
            event,
            child_agent_limits(limits),
            base_url,
            Arc::clone(self.fetch_cache),
            raf_mode,
            farbling_seed,
        );
        restore_agent_turn_state(agent, returned);
        let after = agent.local_storage.clone();
        let mut outbound = Vec::new();
        let mut dispatched = Dispatched::default();
        match result {
            Ok(outcome) => {
                changed |= outcome.dom_mutated || !outcome.canvas_frames.is_empty();
                record_child_outcome(frame, &origin, &outcome, self.fetch_meta, &mut outbound);
                frame
                    .pending_dialogs
                    .extend(outcome.dialogs.iter().cloned().map(Into::into));
                dispatched = Dispatched {
                    prevented: outcome.default_prevented,
                    focus_moved: apply_agent_focus_change(frame, key, &outcome.focus_change),
                };
            }
            Err(error) => frame.last_script_error = Some(error.to_string()),
        }
        sync_agent_local_storage(frame, &origin, opaque, &before, &after, self.storage);
        if !outbound.is_empty() {
            drain_agent_messages(
                frame,
                &mut outbound,
                limits,
                self.fetch_cache,
                self.storage,
                self.fetch_meta,
            );
        }
        // Most moves change nothing, so the page keeps its image.
        if changed {
            bump_version(frame);
        }
        dispatched
    }

    /// Tell the realm of the input target that the user interacts with it.
    pub(super) fn record_activation(&mut self, child: Option<&ChildRef>) {
        let now = crate::js::monotonic_now_ms();
        if let Some(actor) = self.frame.js_actor.as_mut() {
            actor.record_user_activation(now);
        }
        if let Some(ChildStore::Agent(key)) = child.map(|c| &c.store)
            && let Some(agent) = self.frame.agent_pool.get_agent_mut(key)
        {
            agent.actor.record_user_activation(now);
        }
    }

    /// Fire `blur` in the realm of `old` when `new` belongs to another realm.
    ///
    /// Inside one realm, the focus change of the script side fires it.
    pub(super) fn blur_other_realm(&mut self, old: &ElementRef, new: Option<&ElementRef>) {
        let realm = |e: &ElementRef| match e.child.as_ref().map(|c| &c.store) {
            Some(ChildStore::Agent(key)) => Some(key.clone()),
            _ => None,
        };
        if new.is_some_and(|new| realm(new) == realm(old)) {
            return;
        }
        let keep = (self.frame.focused_slot, self.frame.child_input.focused);
        self.send(old, UserEvent::Blur);
        (self.frame.focused_slot, self.frame.child_input.focused) = keep;
    }

    /// Return the outcome of the event, with the page load that it asked for.
    pub(super) fn outcome(&mut self, applied: bool) -> WireInputOutcome {
        let navigation: Option<WireNavigation> = self.frame.pending_navigation.take();
        WireInputOutcome {
            applied: applied || navigation.is_some(),
            navigation,
            mutation_seq: self.frame.mutation_seq,
            cursor: self.frame.cursor,
            copied_text: self.frame.keys.copied_text.take(),
            follow_up: None,
            pointer: self.frame.buttons.cursor.take(),
        }
    }
}

pub(super) fn bump_version(frame: &mut FrameState) {
    frame.mutation_seq = frame.mutation_seq.saturating_add(1);
    frame.cursor = frame.cursor.saturating_add(1);
}

/// Let the next frame follow the focus and mouse state using [`crate::css::StyleDamage`].
///
/// Paint-only changes update styles and the retained display list without scheduling layout.
pub(super) fn restyle_for_interaction(frame: &mut FrameState) {
    let old_styles = std::mem::take(&mut frame.styles);
    frame.recompute_styles();
    let (damage, slot, changed) =
        super::pipeline_state::max_style_damage(&old_styles, &frame.styles);
    let boxes_marked = if damage.needs_layout() || damage.needs_reposition() {
        frame.layout_dirty = true;
        changed
    } else {
        frame
            .pipeline
            .sync_from_layout(&frame.layout, &frame.styles);
        0
    };
    frame
        .pipeline
        .record_invalidation(super::pipeline_state::InvalidationRecord {
            seq: frame.mutation_seq,
            trigger: "hover",
            slot,
            damage,
            boxes_marked,
            damage_rect: slot.and_then(|s| frame.layout.get(s).map(|b| b.bounds)),
        });
    bump_version(frame);
}

/// Follow a focus change of the script realm of the page.
pub(super) fn apply_focus_change(frame: &mut FrameState, change: &FocusChange) {
    let (page, child) = match change {
        FocusChange::Unchanged => return,
        FocusChange::Cleared => (None, None),
        FocusChange::To { element, .. } => match element.doc_id {
            None => (Some((element.slot, element.generation)), None),
            Some(_) => {
                let in_child = frame
                    .frame_tree
                    .frame_id_for_doc(element.doc_id)
                    .map(|frame_id| ChildElement {
                        frame_id,
                        slot: element.slot,
                        generation: element.generation,
                    });
                (None, in_child)
            }
        },
    };
    let input = ChildInput {
        focused: child,
        ..frame.child_input
    };
    if frame.focused_slot != page || frame.child_input != input {
        frame.focused_slot = page;
        frame.child_input = input;
        // `:focus` rules depend on it.
        frame.styles_dirty = true;
        bump_version(frame);
    }
    show_child_focus(frame, change);
}

/// Scroll the page around an iframe when a script in it wants to show its focused element.
fn show_child_focus(frame: &mut FrameState, change: &FocusChange) {
    if !matches!(change, FocusChange::To { shows: true, .. }) {
        return;
    }
    let Some(focused) = frame.child_input.focused else {
        return;
    };
    if let Some(child) = child_by_frame(frame, focused.frame_id) {
        let element = ElementRef {
            child: Some(child),
            slot: focused.slot,
            generation: focused.generation,
        };
        reveal(frame, &element);
    }
}

/// Follow a focus change of the script realm of an iframe. Return whether there was one.
fn apply_agent_focus_change(frame: &mut FrameState, key: &AgentKey, change: &FocusChange) -> bool {
    let handle = match change {
        FocusChange::Unchanged => return false,
        FocusChange::Cleared => {
            frame.child_input.focused = None;
            return true;
        }
        FocusChange::To { element, .. } => element,
    };
    let frame_id = frame.agent_pool.get_agent(key).and_then(|agent| {
        agent
            .docs
            .values()
            .find(|doc| agent.realm_doc_id(doc) == handle.doc_id)
            .map(|doc| doc.frame_id)
    });
    let Some(frame_id) = frame_id else {
        return false;
    };
    frame.focused_slot = None;
    frame.frame_tree.focus_frame(frame_id);
    frame.child_input.focused = Some(ChildElement {
        frame_id,
        slot: handle.slot,
        generation: handle.generation,
    });
    show_child_focus(frame, change);
    true
}
