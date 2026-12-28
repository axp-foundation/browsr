//! Page size: the size of the page area, media environment, and content sizes of iframes.

use axp_browser_ipc::RendererToHost;

use super::child_frames::{ChildElement, ChildRef, child_at, child_view};
use super::frame_state::FrameState;
use super::iframe_paint::{compute_iframe_viewport_size, iframe_content_box};
use super::renderer::CoreRenderer;
use crate::css::{
    InteractionState, MediaEnv, StyleMap, compute_styles_with_media, compute_styles_with_state,
};
use crate::dom::SlabDom;
use crate::layout::{LayoutTree, Viewport, compute_layout};

/// Page size in CSS pixels until the host sends another one.
pub(super) const DEFAULT_PAGE_SIZE: (u32, u32) = (1280, 720);

/// Largest page width or height in CSS pixels that the renderer accepts.
const MAX_PAGE_DIM: u32 = 16_384;

const MAX_IFRAME_SIZE_DEPTH: usize = 4;

/// Return the media environment of a document that shows in `viewport`.
pub(super) fn media_env_for(viewport: Viewport) -> MediaEnv {
    MediaEnv {
        viewport_width: viewport.width,
        viewport_height: viewport.height,
        ..MediaEnv::default()
    }
}

/// Compute the styles of a document that shows in `viewport`.
pub(super) fn styles_in_viewport(dom: &SlabDom, viewport: Viewport) -> StyleMap {
    compute_styles_with_media(dom, &media_env_for(viewport))
}

/// Compute the styles of the iframe document `child`, with the focus and the mouse of the user.
pub(super) fn child_styles_in_viewport(
    frame: &FrameState,
    child: &ChildRef,
    dom: &SlabDom,
    viewport: Viewport,
) -> StyleMap {
    let live = |element: Option<ChildElement>| {
        let element = element.filter(|element| element.frame_id == child.frame_id)?;
        dom.get_checked(element.slot, element.generation)
            .map(|node| node.slot_index)
    };
    let input = &frame.child_input;
    let state = InteractionState {
        hovered_slot: live(input.hovered),
        focused_slot: live(input.focused),
        active_slot: live(input.pressed),
    };
    compute_styles_with_state(dom, &media_env_for(viewport), &[], &state)
}

/// Return an unscrolled viewport of `size` CSS pixels.
pub(super) fn viewport_of_size((width, height): (u32, u32)) -> Viewport {
    Viewport {
        width: width as f32,
        height: height as f32,
        scroll_x: 0.0,
        scroll_y: 0.0,
    }
}

impl FrameState {
    /// Return the media environment of the main document.
    pub(super) fn media_env(&self) -> MediaEnv {
        media_env_for(self.viewport)
    }

    /// Lay the main document out at `size`, keeping the scroll offset inside the new limits.
    ///
    /// The next tick tells the scripts. Returns `false` when the size stays the same.
    pub(super) fn resize_viewport(&mut self, size: (u32, u32)) -> bool {
        let doc_frame_id = self.frame_tree.current_doc_frame_id();
        self.frame_tree.set_viewport_size(doc_frame_id, size);
        let next = viewport_of_size(size);
        if self.viewport.width == next.width && self.viewport.height == next.height {
            return false;
        }
        self.viewport.width = next.width;
        self.viewport.height = next.height;
        self.dom.mark_full_style_dirty();
        self.styles_dirty = true;
        self.layout_dirty = true;
        self.ensure_layout_fresh();
        let limit = super::child_frames::max_scroll(&self.layout, next.width, next.height);
        let scroll = (
            self.viewport.scroll_x.clamp(0.0, limit.0),
            self.viewport.scroll_y.clamp(0.0, limit.1),
        );
        if scroll != (self.viewport.scroll_x, self.viewport.scroll_y) {
            (self.viewport.scroll_x, self.viewport.scroll_y) = scroll;
            self.layout_dirty = true;
        }
        super::input_context::bump_version(self);
        true
    }
}

impl CoreRenderer {
    /// Set the size of the page area for every open page and for pages that open later.
    pub(super) fn set_page_size(&mut self, width: u32, height: u32) -> RendererToHost {
        let size = (width.clamp(1, MAX_PAGE_DIM), height.clamp(1, MAX_PAGE_DIM));
        self.page_size = size;
        for frame in self.frames.values_mut() {
            // An iframe of another process gets its size from the page that shows it.
            let tree = &frame.frame_tree;
            if tree.current_doc_frame_id() == tree.root_frame_id() {
                frame.resize_viewport(size);
            }
        }
        RendererToHost::ControlGenAck {
            control_generation: self.live_control_generation,
        }
    }

    /// Give each iframe document of `frame_id` the size of its `<iframe>` box.
    ///
    /// Runs again only after the page changed. Returns `true` when a size changed. The next tick
    /// then tells the scripts of that iframe.
    pub(super) fn refresh_iframe_sizes(&mut self, frame_id: u64) -> bool {
        let Some(frame) = self.frames.get(&frame_id) else {
            return false;
        };
        let doc_frame_id = frame.frame_tree.current_doc_frame_id();
        if frame.iframe_sizes_seq == Some(frame.mutation_seq)
            || frame.frame_tree.children_of(doc_frame_id).is_empty()
        {
            return false;
        }
        if self.refresh_frame_layout_with_resources(frame_id).is_err() {
            return false;
        }
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return false;
        };
        frame.iframe_sizes_seq = Some(frame.mutation_seq);
        let mut sizes = Vec::new();
        collect_iframe_sizes(
            frame,
            None,
            &frame.dom,
            &frame.layout,
            &frame.styles,
            0,
            &mut sizes,
        );
        let mut changed = false;
        for (child_frame_id, size) in sizes {
            if frame.frame_tree.viewport_size(child_frame_id) != size {
                frame.frame_tree.set_viewport_size(child_frame_id, size);
                changed = true;
            }
        }
        changed
    }
}

/// Collect the content size of every laid out iframe of one document and of its iframes.
fn collect_iframe_sizes(
    frame: &FrameState,
    parent: Option<&ChildRef>,
    dom: &SlabDom,
    layout: &LayoutTree,
    styles: &StyleMap,
    depth: usize,
    out: &mut Vec<(u64, (u32, u32))>,
) {
    let tree = &frame.frame_tree;
    let parent_frame_id = parent.map_or_else(|| tree.current_doc_frame_id(), |p| p.frame_id);
    for &child_frame_id in tree.children_of(parent_frame_id) {
        let Some(node) = tree.node(child_frame_id).filter(|n| !n.closed) else {
            continue;
        };
        let Some((slot, box_)) = node
            .iframe_slot
            .and_then(|slot| Some((slot, layout.get(slot)?)))
        else {
            continue;
        };
        let content = iframe_content_box(box_, styles.get(&slot));
        if content.width < 1.0 || content.height < 1.0 {
            continue;
        }
        let size = (content.width.round() as u32, content.height.round() as u32);
        out.push((child_frame_id, size));
        if depth >= MAX_IFRAME_SIZE_DEPTH || tree.children_of(child_frame_id).is_empty() {
            continue;
        }
        let Some(generation) = dom.get(slot).map(|n| n.generation) else {
            continue;
        };
        let Some(child) = child_at(frame, parent, slot, generation) else {
            continue;
        };
        let Some((child_dom, _)) = child_view(frame, &child) else {
            continue;
        };
        let viewport = viewport_of_size(size);
        let child_styles = child_styles_in_viewport(frame, &child, child_dom, viewport);
        let child_layout = compute_layout(child_dom, &child_styles, viewport);
        collect_iframe_sizes(
            frame,
            Some(&child),
            child_dom,
            &child_layout,
            &child_styles,
            depth.saturating_add(1),
            out,
        );
    }
}

/// Give the iframe at `iframe_slot` of the page its size before its first script runs.
pub(super) fn size_new_iframe(frame: &mut FrameState, iframe_slot: u32) {
    let size = compute_iframe_viewport_size(frame, iframe_slot);
    let name = frame
        .dom
        .get(iframe_slot)
        .and_then(|n| n.attr("name"))
        .unwrap_or("");
    let (child_frame_id, _) = frame
        .frame_tree
        .resolve_or_attach_child(None, iframe_slot, name);
    frame.frame_tree.set_viewport_size(child_frame_id, size);
}
