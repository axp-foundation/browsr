//! Frames of [`EngineFrameTree`] that another renderer process holds.

use std::collections::HashMap;

use super::state::origin_from_url_str;
use super::tree::{EngineFrameTree, FrameTreeNode};

impl EngineFrameTree {
    /// Attach or update a remote out-of-process child `<iframe>` in the parent's frame tree.
    pub fn attach_remote_child_frame(
        &mut self,
        parent_frame_id: u64,
        child_frame_id: u64,
        iframe_slot: u32,
        name: &str,
        url: &str,
        origin: &str,
    ) {
        let prev = self.nodes.get(&child_frame_id);
        let next_epoch = prev.map_or(1, |n| n.epoch.wrapping_add(1));
        let node = FrameTreeNode {
            frame_id: child_frame_id,
            doc_id: None,
            parent: Some(parent_frame_id),
            iframe_slot: Some(iframe_slot),
            children: Vec::new(),
            name: name.to_owned(),
            url: url.to_owned(),
            origin: origin.to_owned(),
            opaque_origin: origin == "null",
            allow_scripts: true,
            epoch: next_epoch,
            closed: false,
            viewport_size: (300, 150),
            referrer: String::new(),
            referrer_policy: String::new(),
            remote_process: true,
            remote_loaded: false,
        };
        self.nodes.insert(child_frame_id, node);
        self.by_parent_slot
            .insert((None, iframe_slot), child_frame_id);
        self.insert_child_sorted(parent_frame_id, child_frame_id);
    }

    /// Build a frame tree for a child site renderer process hosting an OOPIF document.
    #[must_use]
    pub fn new_remote_child(
        child_frame_id: u64,
        parent_frame_id: u64,
        top_frame_id: u64,
        parent_length: u32,
        url: &str,
        viewport_size: (u32, u32),
        referrer: &str,
    ) -> Self {
        let origin = origin_from_url_str((!url.is_empty()).then_some(url));
        let mut nodes = HashMap::new();
        let mut by_doc_id = HashMap::new();
        let top_children = if top_frame_id != parent_frame_id {
            vec![parent_frame_id]
        } else {
            Vec::new()
        };
        let mut parent_children = Vec::with_capacity(parent_length.max(1) as usize);
        parent_children.push(child_frame_id);
        for idx in 1..parent_length {
            let sibling_id = u64::MAX - u64::from(idx);
            if sibling_id != child_frame_id
                && sibling_id != parent_frame_id
                && sibling_id != top_frame_id
            {
                parent_children.push(sibling_id);
                nodes.insert(
                    sibling_id,
                    Self::remote_placeholder_node(
                        sibling_id,
                        Some(parent_frame_id),
                        Vec::new(),
                        (300, 150),
                    ),
                );
            }
        }
        nodes.insert(
            parent_frame_id,
            Self::remote_placeholder_node(
                parent_frame_id,
                (top_frame_id != parent_frame_id).then_some(top_frame_id),
                parent_children,
                (1280, 720),
            ),
        );
        if top_frame_id != parent_frame_id {
            nodes.insert(
                top_frame_id,
                Self::remote_placeholder_node(top_frame_id, None, top_children, (1280, 720)),
            );
        }
        nodes.insert(
            child_frame_id,
            FrameTreeNode {
                frame_id: child_frame_id,
                doc_id: None,
                parent: Some(parent_frame_id),
                iframe_slot: None,
                children: Vec::new(),
                name: String::new(),
                url: url.to_owned(),
                origin,
                opaque_origin: false,
                allow_scripts: true,
                epoch: 1,
                closed: false,
                viewport_size: (viewport_size.0.max(1), viewport_size.1.max(1)),
                referrer: referrer.to_owned(),
                referrer_policy: String::new(),
                remote_process: false,
                remote_loaded: false,
            },
        );
        by_doc_id.insert(None, child_frame_id);
        Self {
            root_frame_id: top_frame_id,
            next_frame_id: child_frame_id.wrapping_add(1),
            nodes,
            by_doc_id,
            by_parent_slot: HashMap::new(),
            next_nested_doc_id: 0,
            page_scroll: (0.0, 0.0),
            page_zoom_milli: 1000,
            windows: super::state::RelatedWindows::default(),
            page_focus: Default::default(),
            page_files: super::state::PageFiles::default(),
        }
    }

    pub(crate) fn remote_placeholder_node(
        frame_id: u64,
        parent: Option<u64>,
        children: Vec<u64>,
        viewport_size: (u32, u32),
    ) -> FrameTreeNode {
        FrameTreeNode {
            frame_id,
            doc_id: None,
            parent,
            iframe_slot: None,
            children,
            name: String::new(),
            url: String::new(),
            origin: "null".to_owned(),
            opaque_origin: true,
            allow_scripts: false,
            epoch: 1,
            closed: false,
            viewport_size,
            referrer: String::new(),
            referrer_policy: String::new(),
            remote_process: true,
            remote_loaded: false,
        }
    }

    /// Update the placeholder sibling count reported for `parent.length` in a remote child process.
    pub fn set_remote_parent_length(&mut self, child_frame_id: u64, parent_length: u32) {
        let Some(parent_id) = self.nodes.get(&child_frame_id).and_then(|n| n.parent) else {
            return;
        };
        let Some(mut parent) = self.nodes.remove(&parent_id) else {
            return;
        };
        parent.children.retain(|&cid| cid == child_frame_id);
        if !parent.children.contains(&child_frame_id) {
            parent.children.push(child_frame_id);
        }
        for idx in 1..parent_length {
            let sibling_id = u64::MAX - u64::from(idx);
            if sibling_id != child_frame_id && sibling_id != parent_id {
                parent.children.push(sibling_id);
                self.nodes.entry(sibling_id).or_insert_with(|| {
                    Self::remote_placeholder_node(
                        sibling_id,
                        Some(parent_id),
                        Vec::new(),
                        (300, 150),
                    )
                });
            }
        }
        self.nodes.insert(parent_id, parent);
    }

    /// Return `true` when `frame_id` represents a remote OOPIF browsing context.
    #[must_use]
    pub fn is_remote_frame(&self, frame_id: u64) -> bool {
        self.nodes.get(&frame_id).is_some_and(|n| n.remote_process)
    }

    /// Return the document around `frame_id`, or itself, whose iframe is in a page of another
    /// process. `None` is a document inside the page of this process.
    pub fn entry_of(&self, frame_id: u64) -> Option<u64> {
        let page = self.current_doc_frame_id();
        let mut at = frame_id;
        // A broken tree with a loop still ends.
        for _ in 0..=self.nodes.len() {
            if at == page {
                return None;
            }
            let parent = self.nodes.get(&at)?.parent?;
            if parent != page
                && self
                    .nodes
                    .get(&parent)
                    .is_none_or(|node| node.remote_process)
            {
                return Some(at);
            }
            at = parent;
        }
        None
    }

    /// Return whether the document of this process is in an iframe of another process.
    #[must_use]
    pub fn is_embedded(&self) -> bool {
        self.nodes
            .get(&self.current_doc_frame_id())
            .is_some_and(|node| node.parent.is_some())
    }

    /// Return `(child_frame_id, iframe_slot)` pairs for all remote children of `parent_frame_id`.
    #[must_use]
    pub fn remote_children_of(&self, parent_frame_id: u64) -> Vec<(u64, u32)> {
        self.nodes
            .get(&parent_frame_id)
            .map(|p| {
                p.children
                    .iter()
                    .filter_map(|&cid| {
                        let node = self.nodes.get(&cid)?;
                        (node.remote_process && !node.closed).then_some((cid, node.iframe_slot?))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Return the `frame_id` attached at `(None, iframe_slot)` if it is remote.
    #[must_use]
    pub fn remote_child_for_slot(&self, iframe_slot: u32) -> Option<u64> {
        let fid = self.by_parent_slot.get(&(None, iframe_slot))?;
        self.nodes.get(fid)?.remote_process.then_some(*fid)
    }

    /// Turn the remote child at `(None, iframe_slot)` into a local one that has no document yet.
    ///
    /// The frame keeps its ID, so the page keeps the same `contentWindow`.
    pub fn make_remote_child_local(&mut self, iframe_slot: u32) {
        let Some(frame_id) = self.remote_child_for_slot(iframe_slot) else {
            return;
        };
        if let Some(node) = self.nodes.get_mut(&frame_id) {
            node.remote_process = false;
            node.remote_loaded = false;
            node.doc_id = Some(iframe_slot);
            node.epoch = node.epoch.wrapping_add(1);
            self.by_doc_id.insert(Some(iframe_slot), frame_id);
        }
    }

    /// Record that the remote document at `(None, iframe_slot)` loaded.
    pub fn mark_remote_child_loaded(&mut self, iframe_slot: u32) {
        if let Some(fid) = self.remote_child_for_slot(iframe_slot)
            && let Some(node) = self.nodes.get_mut(&fid)
        {
            node.remote_loaded = true;
        }
    }

    /// Return whether `(None, iframe_slot)` hosts a remote document that loaded.
    #[must_use]
    pub fn remote_child_loaded(&self, iframe_slot: u32) -> bool {
        self.remote_child_for_slot(iframe_slot)
            .and_then(|fid| self.nodes.get(&fid))
            .is_some_and(|n| n.remote_loaded)
    }
}
