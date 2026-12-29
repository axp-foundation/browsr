//! Animation part of a frame in the engine: documents without scripts, and new transitions.

use super::frame_state::FrameState;
use super::viewport::{styles_in_viewport, viewport_of_size};
use crate::css::{
    Display, FrameTime, StyleMap, animation_key, animations_due_ms, block_animations,
    finish_transition_pass, follow_rendered_boxes, frame_time_ms, mark_first_transition_pass,
    needs_transition_pass, run_animation_frame,
};
use crate::dom::{NO_NODE, SlabDom};

/// Frame time of each document of a page before its scripts ran, by document record.
pub(super) struct FrameTimes(Vec<(usize, Option<f64>)>);

impl FrameTimes {
    /// Return `true` when the scripts did not move the time of `dom`.
    fn is_still(&self, dom: &SlabDom) -> bool {
        let key = animation_key(dom);
        let old = self.0.iter().find(|(known, _)| *known == key);
        old.is_some_and(|(_, time)| *time == frame_time_ms(dom))
    }
}

/// Return the page and the documents of its iframes in this process.
fn documents(frame: &FrameState) -> impl Iterator<Item = &SlabDom> {
    let children = frame.child_frames.values().map(|child| &child.dom);
    let hosted = frame.agent_pool.docs().map(|doc| &doc.dom);
    std::iter::once(&frame.dom).chain(children).chain(hosted)
}

impl FrameState {
    /// Prepare the animations for a turn of the scripts.
    ///
    /// The time of a document does not start before its style sheets are here.
    pub(super) fn before_animation_frame(&mut self, advance_ms: u64) -> FrameTimes {
        self.style_waits.unseen_ms = self.style_waits.unseen_ms.saturating_add(advance_ms);
        let waits = !self.pending_stylesheet_urls.is_empty();
        FrameTimes(
            documents(self)
                .map(|dom| {
                    block_animations(dom, waits);
                    (animation_key(dom), frame_time_ms(dom))
                })
                .collect(),
        )
    }

    /// Finish the animation frame after a turn of the scripts.
    ///
    /// Returns the milliseconds until an animation needs the next frame.
    pub(super) fn after_animation_frame(
        &mut self,
        before: &FrameTimes,
        is_frame: bool,
    ) -> Option<u64> {
        if is_frame {
            self.move_documents_without_scripts(before);
        }
        self.start_new_transitions();
        documents(self).filter_map(animations_due_ms).min()
    }

    fn move_documents_without_scripts(&mut self, before: &FrameTimes) {
        let time = FrameTime::Advance(std::mem::take(&mut self.style_waits.unseen_ms) as f64);
        let children = self.child_frames.values_mut().map(|child| &mut child.dom);
        let hosted = self.agent_pool.docs_mut().map(|doc| &mut doc.dom);
        let mut moved = false;
        for dom in std::iter::once(&mut self.dom).chain(children).chain(hosted) {
            if before.is_still(dom) {
                let seq = dom.style_change_seq();
                // No script listens for the events here.
                let _ = run_animation_frame(dom, time);
                moved |= dom.style_change_seq() != seq;
            }
        }
        if moved {
            self.styles_dirty = true;
            self.layout_dirty = true;
            self.mutation_seq = self.mutation_seq.saturating_add(1);
        }
    }

    /// Compute the styles after a change, so that new transitions start with the next frame.
    fn start_new_transitions(&mut self) {
        if needs_transition_pass(&self.dom) {
            mark_first_transition_pass(&mut self.dom, &self.styles);
            self.recompute_styles();
            follow_boxes(&self.dom, &self.styles);
            finish_transition_pass(&self.dom);
        }
        let tree = &self.frame_tree;
        let children = self
            .child_frames
            .iter_mut()
            .filter_map(|(&id, child)| Some((tree.frame_id_for_doc(Some(id))?, &mut child.dom)));
        let hosted = self
            .agent_pool
            .docs_mut()
            .map(|doc| (doc.frame_id, &mut doc.dom));
        for (frame_id, dom) in children.chain(hosted) {
            if needs_transition_pass(dom) {
                let viewport = viewport_of_size(tree.viewport_size(frame_id));
                mark_first_transition_pass(dom, &styles_in_viewport(dom, viewport));
                follow_boxes(dom, &styles_in_viewport(dom, viewport));
                finish_transition_pass(dom);
            }
        }
    }
}

/// Stop the animations of elements that have no box any more.
fn follow_boxes(dom: &SlabDom, styles: &StyleMap) {
    follow_rendered_boxes(dom, |slot| {
        let mut current = Some(slot);
        while let Some(at) = current {
            if styles.get(&at).is_some_and(|s| s.display == Display::None) {
                return false;
            }
            current = dom.get(at).map(|n| n.parent).filter(|&p| p != NO_NODE);
        }
        true
    });
}
