//! Incremental index for HTML `window` named property access.

use std::cmp::Ordering;

use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};
use crate::js::dom_index::FxHashMap;
use crate::js::dom_index_sync::compare_document_order;
use crate::js::element::ElementHandle;

/// Maximum queued incremental named-access events before falling back to a full rebuild.
const MAX_NAMED_EVENTS: usize = 256;

/// One incremental mutation affecting [`WindowNamedIndex`].
#[derive(Debug, Clone)]
pub(crate) enum WindowNamedEvent {
    /// Connected subtree rooted at the given slot contains at least one named element.
    SubtreeInserted(u32),
    /// Connected named element with its former `(id, name)` was removed from the document.
    ElementRemoved {
        slot: u32,
        id: Option<String>,
        name: Option<String>,
    },
    /// Connected element changed its `id` attribute from `old`.
    IdChanged { slot: u32, old: Option<String> },
    /// Connected named-tag element changed its `name` attribute from `old`.
    NameChanged { slot: u32, old: Option<String> },
}

/// Per-[`SlabDom`] changelog tracking incremental updates for [`WindowNamedIndex`].
#[derive(Debug, Clone)]
pub(crate) struct WindowNamedTracker {
    pub(crate) epoch: u64,
    pub(crate) events: Vec<WindowNamedEvent>,
    pub(crate) full_dirty: bool,
}

impl crate::attachments::DomAttachment for WindowNamedTracker {
    fn clone_box(&self) -> Box<dyn crate::attachments::DomAttachment> {
        Box::new(self.clone())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn tracker_full_dirty(dom: &SlabDom) -> bool {
    dom.named_tracker
        .get::<WindowNamedTracker>()
        .is_none_or(|t| t.full_dirty)
}

fn tracker_epoch(dom: &SlabDom) -> u64 {
    dom.named_tracker
        .get::<WindowNamedTracker>()
        .map_or(0, |t| t.epoch)
}

impl Default for WindowNamedTracker {
    fn default() -> Self {
        Self {
            epoch: 0,
            events: Vec::new(),
            full_dirty: true,
        }
    }
}

/// Return `true` when `tag` is an HTML element eligible for `window` named access via `name`.
#[inline]
pub(crate) fn is_named_element_tag(tag: &str) -> bool {
    match tag.len() {
        1 => tag.eq_ignore_ascii_case("a"),
        3 => tag.eq_ignore_ascii_case("img"),
        4 => tag.eq_ignore_ascii_case("area") || tag.eq_ignore_ascii_case("form"),
        5 => tag.eq_ignore_ascii_case("embed") || tag.eq_ignore_ascii_case("frame"),
        6 => {
            tag.eq_ignore_ascii_case("applet")
                || tag.eq_ignore_ascii_case("iframe")
                || tag.eq_ignore_ascii_case("object")
        }
        8 => tag.eq_ignore_ascii_case("frameset"),
        _ => false,
    }
}

fn slot_named_attrs(slot: &NodeSlot) -> (Option<&str>, Option<&str>) {
    let NodeKind::Element { tag } = &slot.kind else {
        return (None, None);
    };
    let id = slot.attr("id").filter(|s| !s.is_empty());
    let name = if is_named_element_tag(tag) {
        slot.attr("name").filter(|s| !s.is_empty())
    } else {
        None
    };
    (id, name)
}

fn is_named_insertion_connected(dom: &SlabDom, parent: u32) -> bool {
    let doc_slot = dom.document_slot();
    let max_hops = dom.slot_capacity().max(1);
    let mut cur = parent;
    for _ in 0..max_hops {
        if cur == doc_slot {
            return true;
        }
        let Some(node) = dom.get(cur) else {
            return false;
        };
        if node
            .tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("template"))
            || node.parent == NO_NODE
        {
            return false;
        }
        cur = node.parent;
    }
    false
}

fn is_named_slot_connected(dom: &SlabDom, slot: u32) -> bool {
    let Some(node) = dom.get(slot) else {
        return false;
    };
    if node.parent == NO_NODE {
        return false;
    }
    is_named_insertion_connected(dom, node.parent)
}

fn subtree_has_named_element(dom: &SlabDom, root: u32) -> bool {
    let Some(first) = dom.get(root) else {
        return false;
    };
    let (id, name) = slot_named_attrs(first);
    if id.is_some() || name.is_some() {
        return true;
    }
    let first_is_template = first
        .tag()
        .is_some_and(|t| t.eq_ignore_ascii_case("template"));
    if first_is_template || first.children.is_empty() {
        return false;
    }
    let mut stack: Vec<u32> = first.children.to_vec();
    let max_visits = dom.len().max(65_536);
    let mut visited = 1usize;
    while let Some(idx) = stack.pop() {
        if visited >= max_visits {
            break;
        }
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        visited = visited.saturating_add(1);
        let (id, name) = slot_named_attrs(slot);
        if id.is_some() || name.is_some() {
            return true;
        }
        let is_template = slot
            .tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("template"));
        if !is_template && !slot.children.is_empty() {
            stack.extend(slot.children.iter().copied());
        }
    }
    false
}

static DOM_HOOKS_INIT: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Register the coordinator's one-time hook initializer without creating an `engine<->js` cycle.
pub fn register_dom_hooks_init(init: fn()) {
    let _ = DOM_HOOKS_INIT.set(init);
}

/// Invoke the registered coordinator hook initializer, or fall back to pure DOM/style hooks.
pub(crate) fn run_dom_hooks_init() {
    if let Some(init) = DOM_HOOKS_INIT.get() {
        init();
        return;
    }
    crate::attachments::register_forget_animations_hook(crate::css::forget_animations);
    crate::attachments::register_named_mutation_hooks(crate::attachments::NamedMutationHooks {
        subtree_inserted: |dom, parent, child| dom.note_subtree_inserted_for_named(parent, child),
        subtree_removed: |dom, parent, child| dom.note_subtree_removed_for_named(parent, child),
        children_cleared: |dom, parent| dom.note_children_cleared_for_named(parent),
        attr_changed: |dom, slot, is_id, old_val| {
            dom.note_attr_changed_for_named(slot, is_id, old_val);
        },
    });
}

/// Incremental `window` named-property tracker hooks on [`SlabDom`].
pub trait SlabDomNamedExt {
    /// Record subtree insertion for named window lookup tracking.
    fn note_subtree_inserted_for_named(&mut self, parent: u32, child: u32);
    /// Record subtree removal for named window lookup tracking.
    fn note_subtree_removed_for_named(&mut self, parent: u32, child: u32);
    /// Record child clearing for named window lookup tracking.
    fn note_children_cleared_for_named(&mut self, parent: u32);
    /// Record attribute change for named window lookup tracking.
    fn note_attr_changed_for_named(&mut self, slot: u32, is_id: bool, old_val: Option<&str>);
}

fn push_named_event(dom: &mut SlabDom, event: WindowNamedEvent) {
    let tracker = dom
        .named_tracker
        .get_or_insert_with(WindowNamedTracker::default);
    tracker.epoch = tracker.epoch.wrapping_add(1);
    if tracker.events.len() >= MAX_NAMED_EVENTS {
        tracker.full_dirty = true;
        tracker.events.clear();
        return;
    }
    tracker.events.push(event);
}

impl SlabDomNamedExt for SlabDom {
    fn note_subtree_inserted_for_named(&mut self, parent: u32, child: u32) {
        if tracker_full_dirty(self)
            || !is_named_insertion_connected(self, parent)
            || !subtree_has_named_element(self, child)
        {
            return;
        }
        push_named_event(self, WindowNamedEvent::SubtreeInserted(child));
    }

    fn note_subtree_removed_for_named(&mut self, parent: u32, child: u32) {
        if tracker_full_dirty(self)
            || parent == NO_NODE
            || !is_named_insertion_connected(self, parent)
        {
            return;
        }
        let mut stack = vec![child];
        let mut removed = Vec::new();
        while let Some(idx) = stack.pop() {
            let Some(slot) = self.get(idx) else {
                continue;
            };
            let (id, name) = slot_named_attrs(slot);
            if id.is_some() || name.is_some() {
                removed.push(WindowNamedEvent::ElementRemoved {
                    slot: idx,
                    id: id.map(str::to_owned),
                    name: name.map(str::to_owned),
                });
            }
            let is_template = slot
                .tag()
                .is_some_and(|t| t.eq_ignore_ascii_case("template"));
            if !is_template && !slot.children.is_empty() {
                stack.extend(slot.children.iter().copied());
            }
        }
        for ev in removed {
            push_named_event(self, ev);
            if tracker_full_dirty(self) {
                return;
            }
        }
    }

    fn note_children_cleared_for_named(&mut self, parent: u32) {
        if tracker_full_dirty(self) || !is_named_insertion_connected(self, parent) {
            return;
        }
        let Some(children) = self.get(parent).map(|p| p.children.clone()) else {
            return;
        };
        for child in children {
            self.note_subtree_removed_for_named(parent, child);
            if tracker_full_dirty(self) {
                return;
            }
        }
    }

    fn note_attr_changed_for_named(&mut self, slot: u32, is_id: bool, old_val: Option<&str>) {
        if tracker_full_dirty(self) || !is_named_slot_connected(self, slot) {
            return;
        }
        let Some(node) = self.get(slot) else {
            return;
        };
        let NodeKind::Element { tag } = &node.kind else {
            return;
        };
        if !is_id && !is_named_element_tag(tag) {
            return;
        }
        let old = old_val.filter(|s| !s.is_empty()).map(str::to_owned);
        let event = if is_id {
            WindowNamedEvent::IdChanged { slot, old }
        } else {
            WindowNamedEvent::NameChanged { slot, old }
        };
        push_named_event(self, event);
    }
}

/// Cached mapping from `id`/`name` keys to tree-ordered [`ElementHandle`] lists for one DOM.
///
/// Updates incrementally when named elements are inserted, removed, or renamed,
/// falling back to a full traversal only on document switch or event overflow.
#[derive(Debug, Default)]
pub(crate) struct WindowNamedIndex {
    dom_id: Option<u64>,
    named_epoch: u64,
    entries: FxHashMap<String, Vec<ElementHandle>>,
    order_a: Vec<u32>,
    order_b: Vec<u32>,
    #[cfg(test)]
    rebuild_count: usize,
    #[cfg(test)]
    incremental_sync_count: usize,
}

fn remove_from_entries(entries: &mut FxHashMap<String, Vec<ElementHandle>>, key: &str, slot: u32) {
    let mut empty = false;
    if let Some(list) = entries.get_mut(key) {
        list.retain(|h| h.slot != slot);
        empty = list.is_empty();
    }
    if empty {
        entries.remove(key);
    }
}

fn insert_sorted_named(
    dom: &SlabDom,
    entries: &mut FxHashMap<String, Vec<ElementHandle>>,
    key: &str,
    handle: ElementHandle,
    path_a: &mut Vec<u32>,
    path_b: &mut Vec<u32>,
) {
    let Some(bucket) = entries.get_mut(key) else {
        entries.insert(key.to_owned(), vec![handle]);
        return;
    };
    if let Some(last) = bucket.last() {
        match compare_document_order(dom, last.slot, handle.slot, path_a, path_b) {
            Ordering::Less => {
                bucket.push(handle);
                return;
            }
            Ordering::Equal => return,
            Ordering::Greater => {}
        }
    } else {
        bucket.push(handle);
        return;
    }
    if let Err(pos) = bucket.binary_search_by(|probe| {
        compare_document_order(dom, probe.slot, handle.slot, path_a, path_b)
    }) {
        bucket.insert(pos, handle);
    }
}

impl WindowNamedIndex {
    fn index_slot(&mut self, dom: &SlabDom, doc_id: Option<u32>, idx: u32) {
        let Some(slot) = dom.get(idx) else {
            return;
        };
        let (id_attr, name_attr) = slot_named_attrs(slot);
        if id_attr.is_none() && name_attr.is_none() {
            return;
        }
        let handle = ElementHandle {
            slot: idx,
            generation: slot.generation,
            doc_id,
        };
        if let Some(id) = id_attr {
            insert_sorted_named(
                dom,
                &mut self.entries,
                id,
                handle.clone(),
                &mut self.order_a,
                &mut self.order_b,
            );
        }
        if let Some(name) = name_attr
            && Some(name) != id_attr
        {
            insert_sorted_named(
                dom,
                &mut self.entries,
                name,
                handle,
                &mut self.order_a,
                &mut self.order_b,
            );
        }
    }

    fn sync_incremental(&mut self, dom: &mut SlabDom, doc_id: Option<u32>) {
        let events = dom
            .named_tracker
            .get_mut::<WindowNamedTracker>()
            .map_or_else(Vec::new, |t| std::mem::take(&mut t.events));
        let mut inserted_roots = Vec::new();
        let mut dirty_slots = Vec::new();

        for event in events {
            match event {
                WindowNamedEvent::SubtreeInserted(root) => inserted_roots.push(root),
                WindowNamedEvent::ElementRemoved { slot, id, name } => {
                    if let Some(old_id) = id.as_deref() {
                        remove_from_entries(&mut self.entries, old_id, slot);
                    }
                    if let Some(old_name) = name.as_deref() {
                        remove_from_entries(&mut self.entries, old_name, slot);
                    }
                }
                WindowNamedEvent::IdChanged { slot, old }
                | WindowNamedEvent::NameChanged { slot, old } => {
                    if let Some(old_key) = old.as_deref() {
                        remove_from_entries(&mut self.entries, old_key, slot);
                    }
                    dirty_slots.push(slot);
                }
            }
        }

        if inserted_roots.len() > 1 {
            inserted_roots.sort_unstable();
            inserted_roots.dedup();
        }
        for root in inserted_roots {
            if !is_named_slot_connected(dom, root) {
                continue;
            }
            let mut stack = vec![root];
            while let Some(idx) = stack.pop() {
                let Some(slot) = dom.get(idx) else {
                    continue;
                };
                self.index_slot(dom, doc_id, idx);
                let is_template = slot
                    .tag()
                    .is_some_and(|t| t.eq_ignore_ascii_case("template"));
                if !is_template && !slot.children.is_empty() {
                    stack.extend(slot.children.iter().rev().copied());
                }
            }
        }

        if dirty_slots.len() > 1 {
            dirty_slots.sort_unstable();
            dirty_slots.dedup();
        }
        for slot in dirty_slots {
            if is_named_slot_connected(dom, slot) {
                self.index_slot(dom, doc_id, slot);
            }
        }

        self.named_epoch = tracker_epoch(dom);
        #[cfg(test)]
        {
            self.incremental_sync_count = self.incremental_sync_count.saturating_add(1);
        }
    }

    fn ensure_fresh(&mut self, dom: &mut SlabDom, doc_id: Option<u32>) {
        let dom_id = dom.dom_id.get();
        if self.dom_id == Some(dom_id) && !tracker_full_dirty(dom) {
            if self.named_epoch == tracker_epoch(dom) {
                return;
            }
            self.sync_incremental(dom, doc_id);
            return;
        }
        self.dom_id = Some(dom_id);
        let tracker = dom
            .named_tracker
            .get_or_insert_with(WindowNamedTracker::default);
        self.named_epoch = tracker.epoch;
        tracker.full_dirty = false;
        tracker.events.clear();
        self.entries.clear();
        #[cfg(test)]
        {
            self.rebuild_count = self.rebuild_count.saturating_add(1);
        }
        visit_named_elements(dom, doc_id, |name, handle| {
            self.entries
                .entry(name.to_owned())
                .or_default()
                .push(handle);
        });
    }

    /// Return all matching elements in tree order for `key`.
    pub(crate) fn lookup(
        &mut self,
        dom: &mut SlabDom,
        doc_id: Option<u32>,
        key: &str,
    ) -> &[ElementHandle] {
        self.ensure_fresh(dom, doc_id);
        self.entries.get(key).map_or(&[], Vec::as_slice)
    }

    /// Return `true` when at least one element matches `key`.
    pub(crate) fn contains(&mut self, dom: &mut SlabDom, doc_id: Option<u32>, key: &str) -> bool {
        self.ensure_fresh(dom, doc_id);
        self.entries.contains_key(key)
    }
}

impl super::dom_bridge::DomBridgeState {
    /// Return cached tree-ordered `window` named-access matches for `key` in `doc_id`.
    pub(crate) fn lookup_window_named(
        &mut self,
        doc_id: Option<u32>,
        key: &str,
    ) -> Vec<ElementHandle> {
        let dom = if self.active_doc == doc_id {
            &mut self.dom
        } else {
            let Some(id) = doc_id.or(self.active_doc) else {
                return Vec::new();
            };
            let Some(frame) = self.child_frames.get_mut(&id) else {
                return Vec::new();
            };
            &mut frame.dom
        };
        let index = self.window_named_indices.entry(doc_id).or_default();
        index.lookup(dom, doc_id, key).to_vec()
    }

    /// Return `true` when `key` matches any `window` named-access element in `doc_id`.
    pub(crate) fn has_window_named(&mut self, doc_id: Option<u32>, key: &str) -> bool {
        let dom = if self.active_doc == doc_id {
            &mut self.dom
        } else {
            let Some(id) = doc_id.or(self.active_doc) else {
                return false;
            };
            let Some(frame) = self.child_frames.get_mut(&id) else {
                return false;
            };
            &mut frame.dom
        };
        let index = self.window_named_indices.entry(doc_id).or_default();
        index.contains(dom, doc_id, key)
    }
}

fn visit_named_elements(
    dom: &SlabDom,
    doc_id: Option<u32>,
    mut f: impl FnMut(&str, ElementHandle),
) {
    let mut stack = vec![dom.document_slot()];
    let max_visits = dom.len().max(65_536);
    let mut visited = 0usize;
    while let Some(idx) = stack.pop() {
        if visited >= max_visits {
            break;
        }
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        visited = visited.saturating_add(1);
        let mut skip_children = false;
        if let NodeKind::Element { tag } = &slot.kind {
            skip_children = tag.eq_ignore_ascii_case("template");
            let handle = ElementHandle {
                slot: idx,
                generation: slot.generation,
                doc_id,
            };
            let id_attr = slot.attr("id").filter(|s| !s.is_empty());
            if let Some(id) = id_attr {
                f(id, handle.clone());
            }
            if is_named_element_tag(tag)
                && let Some(name) = slot.attr("name").filter(|s| !s.is_empty())
                && Some(name) != id_attr
            {
                f(name, handle);
            }
        }
        if !skip_children {
            stack.extend(slot.children.iter().rev().copied());
        }
    }
}

/// Collect all named elements in document order, grouped by key.
pub(crate) fn collect_all_named_elements(
    dom: &SlabDom,
    doc_id: Option<u32>,
) -> Vec<(String, Vec<ElementHandle>)> {
    let mut map: FxHashMap<String, Vec<ElementHandle>> = FxHashMap::default();
    let mut order = Vec::new();
    visit_named_elements(dom, doc_id, |name, handle| {
        if let Some(list) = map.get_mut(name) {
            list.push(handle);
        } else {
            order.push(name.to_owned());
            map.insert(name.to_owned(), vec![handle]);
        }
    });
    order
        .into_iter()
        .filter_map(|k| map.remove(&k).map(|v| (k, v)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::SlabDom;

    fn parse(html: &str) -> SlabDom {
        crate::dom::parse_html_chunked(html)
    }

    #[test]
    fn named_element_tag_matches_spec_case_insensitively() {
        for tag in [
            "a", "A", "applet", "APPLET", "area", "embed", "form", "FORM", "frame", "frameset",
            "iframe", "IFRAME", "img", "IMG", "object", "Object",
        ] {
            assert!(is_named_element_tag(tag), "expected {tag} to match");
        }
        for tag in ["div", "span", "input", "button", "select", "textarea", "p"] {
            assert!(!is_named_element_tag(tag), "expected {tag} not to match");
        }
    }

    #[test]
    fn lookup_reuses_index_across_queries() {
        let mut dom =
            parse(r#"<div id="first"></div><form name="second"></form><iframe name="f"></iframe>"#);
        let mut idx = WindowNamedIndex::default();

        assert_eq!(idx.lookup(&mut dom, None, "first").len(), 1);
        assert_eq!(idx.lookup(&mut dom, None, "second").len(), 1);
        assert_eq!(idx.lookup(&mut dom, None, "f").len(), 1);
        assert!(!idx.contains(&mut dom, None, "missing"));
        assert_eq!(idx.rebuild_count, 1);

        let mut frameset_dom = parse(r#"<html><frameset><frame name="fr"></frameset></html>"#);
        assert_eq!(idx.lookup(&mut frameset_dom, None, "fr").len(), 1);
        assert_eq!(idx.rebuild_count, 2);
    }

    #[test]
    fn lookup_preserves_tree_order_and_dedups_same_id_and_name() {
        let mut dom = parse(
            r#"<a id="dup" name="dup"></a><img name="shared"><div id="shared"></div><form name="shared"></form>"#,
        );
        let mut idx = WindowNamedIndex::default();

        assert_eq!(idx.lookup(&mut dom, None, "dup").len(), 1);
        let shared = idx.lookup(&mut dom, None, "shared");
        assert_eq!(shared.len(), 3);
        let tags: Vec<&str> = shared
            .iter()
            .filter_map(|h| dom.get(h.slot)?.tag())
            .collect();
        assert_eq!(tags, vec!["img", "div", "form"]);
    }

    #[test]
    fn lookup_updates_incrementally_on_insert_rename_and_remove() {
        crate::attachments::register_named_mutation_hooks(crate::attachments::NamedMutationHooks {
            subtree_inserted: |dom, parent, child| {
                dom.note_subtree_inserted_for_named(parent, child)
            },
            subtree_removed: |dom, parent, child| dom.note_subtree_removed_for_named(parent, child),
            children_cleared: |dom, parent| dom.note_children_cleared_for_named(parent),
            attr_changed: |dom, slot, is_id, old_val| {
                dom.note_attr_changed_for_named(slot, is_id, old_val);
            },
        });
        let mut dom = parse(r#"<div id="alpha"></div><a name="beta"></a>"#);
        let mut idx = WindowNamedIndex::default();

        let alpha_slot = idx.lookup(&mut dom, None, "alpha")[0].slot;
        assert_eq!(idx.rebuild_count, 1);
        assert_eq!(idx.incremental_sync_count, 0);

        // Inserting an unnamed element does not trigger rebuild or incremental sync.
        let body = dom.get(alpha_slot).unwrap().parent;
        let plain = dom.alloc_slot(
            NodeKind::Element {
                tag: "div".to_owned(),
            },
            vec![("class".to_owned(), "row".to_owned())],
        );
        dom.append_child(body, plain);
        assert!(!idx.contains(&mut dom, None, "missing"));
        assert_eq!(idx.rebuild_count, 1);
        assert_eq!(idx.incremental_sync_count, 0);

        // Unrelated attribute write does not trigger rebuild or incremental sync.
        if let Some(node) = dom.get_mut(alpha_slot) {
            node.set_attr("class", "cls".to_owned());
        }
        dom.note_index_attr_change(alpha_slot, "class", None, Some("cls".to_owned()));
        assert!(idx.contains(&mut dom, None, "alpha"));
        assert_eq!(idx.rebuild_count, 1);
        assert_eq!(idx.incremental_sync_count, 0);

        // Inserting a named element updates incrementally without full rebuild.
        let inserted = dom.alloc_slot(
            NodeKind::Element {
                tag: "img".to_owned(),
            },
            vec![("name".to_owned(), "pic".to_owned())],
        );
        dom.append_child(body, inserted);
        assert_eq!(idx.lookup(&mut dom, None, "pic").len(), 1);
        assert_eq!(idx.rebuild_count, 1);
        assert_eq!(idx.incremental_sync_count, 1);

        // Renaming `id` updates incrementally without full rebuild.
        if let Some(node) = dom.get_mut(alpha_slot) {
            node.set_attr("id", "gamma".to_owned());
        }
        dom.note_index_attr_change(
            alpha_slot,
            "id",
            Some("alpha".to_owned()),
            Some("gamma".to_owned()),
        );
        assert!(!idx.contains(&mut dom, None, "alpha"));
        assert_eq!(idx.lookup(&mut dom, None, "gamma").len(), 1);
        assert_eq!(idx.rebuild_count, 1);
        assert_eq!(idx.incremental_sync_count, 2);

        // Removing the element updates incrementally without full rebuild.
        dom.detach(alpha_slot);
        assert!(!idx.contains(&mut dom, None, "gamma"));
        assert_eq!(idx.rebuild_count, 1);
        assert_eq!(idx.incremental_sync_count, 3);
    }

    #[test]
    fn incremental_rename_and_remove_handle_same_id_and_name() {
        crate::attachments::register_named_mutation_hooks(crate::attachments::NamedMutationHooks {
            subtree_inserted: |dom, parent, child| {
                dom.note_subtree_inserted_for_named(parent, child)
            },
            subtree_removed: |dom, parent, child| dom.note_subtree_removed_for_named(parent, child),
            children_cleared: |dom, parent| dom.note_children_cleared_for_named(parent),
            attr_changed: |dom, slot, is_id, old_val| {
                dom.note_attr_changed_for_named(slot, is_id, old_val);
            },
        });
        let mut dom = parse(r#"<a id="same" name="same"></a>"#);
        let mut idx = WindowNamedIndex::default();

        let slot = idx.lookup(&mut dom, None, "same")[0].slot;
        assert_eq!(idx.rebuild_count, 1);

        // Removing `id` keeps the element accessible via `name="same"`.
        if let Some(node) = dom.get_mut(slot) {
            node.remove_attr("id");
        }
        dom.note_index_attr_change(slot, "id", Some("same".to_owned()), None);
        assert_eq!(idx.lookup(&mut dom, None, "same").len(), 1);
        assert_eq!(idx.rebuild_count, 1);

        // Removing `name` removes it from the index.
        if let Some(node) = dom.get_mut(slot) {
            node.remove_attr("name");
        }
        dom.note_index_attr_change(slot, "name", Some("same".to_owned()), None);
        assert!(!idx.contains(&mut dom, None, "same"));
        assert_eq!(idx.rebuild_count, 1);
    }
}
