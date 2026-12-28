//! Generational slab DOM and `64 KiB` chunked `html5ever` `TreeSink`.

use html5ever::{parse_document, tendril::TendrilSink};
use markup5ever::interface::tree_builder::QuirksMode;
use tendril::StrTendril;

pub use crate::dom_offsets::{utf8_to_utf16_offset, utf16_to_utf8_offset};
pub(crate) use crate::dom_tree_sink::{DomHandle, SlabDomSink};

/// Chunk size fed incrementally into `html5ever` (`64 KiB`).
pub const HTML_CHUNK_BYTES: usize = 64 * 1024;

/// Sentinel indicating no parent node slot.
pub const NO_NODE: u32 = u32::MAX;

/// Encapsulation mode for an attached shadow root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowMode {
    /// Shadow root is exposed via `element.shadowRoot` and semantic projection.
    Open,
    /// Shadow root is hidden from `element.shadowRoot` and semantic projection.
    Closed,
}

/// Metadata describing an attached shadow root and its host element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShadowRootMeta {
    /// Encapsulation mode (`open` or `closed`).
    pub mode: ShadowMode,
    /// Host element slot index owning this shadow root.
    pub host_slot: u32,
}

/// Structural node classification inside `SlabDom`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeKind {
    /// Root document node.
    Document,
    /// HTML element node with lowercase tag name.
    Element {
        /// Element tag name.
        tag: String,
    },
    /// Attached shadow root node with encapsulation mode.
    ShadowRoot(ShadowMode),
    /// Merged character data text node.
    Text(String),
    /// XML CDATA section node.
    CDataSection(String),
    /// Processing instruction node (`<?target data?>`).
    ProcessingInstruction {
        /// Processing instruction target name.
        target: String,
        /// Processing instruction data payload.
        data: String,
    },
    /// HTML comment node.
    Comment(String),
}

pub use crate::dom_ops::TextSelection;

/// One generational slot inside `SlabDom`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeSlot {
    /// Dense slab slot index.
    pub slot_index: u32,
    /// Monotonic generation incremented on reuse.
    pub generation: u32,
    /// Parent slot index, or `NO_NODE`.
    pub parent: u32,
    /// Previous sibling slot index, or `NO_NODE`.
    pub prev_sibling: u32,
    /// Next sibling slot index, or `NO_NODE`.
    pub next_sibling: u32,
    /// Ordered child slot indices.
    pub children: Vec<u32>,
    /// Node kind and payload.
    pub kind: NodeKind,
    /// Element attributes as `(name, value)` pairs.
    pub attrs: Vec<(String, String)>,
    /// Live control value for `<input>` or `<textarea>`.
    pub value: Option<String>,
    /// Live text selection and caret state in UTF-16 code units (`None` = caret at end).
    pub selection: Option<TextSelection>,
    /// Live state of a checkbox or radio button. `None` follows the `checked` attribute.
    pub checked: Option<bool>,
    /// Whether the control is disabled.
    pub disabled: bool,
    /// Whether open as a popover (`:popover-open`).
    pub popover_open: bool,
    /// Whether open as a modal dialog via `showModal()` (`:modal`).
    pub dialog_modal: bool,
    /// Live dirty `checked` state written via `HTMLInputElement.prototype.checked`.
    pub(crate) dirty_checked: Option<bool>,
    /// Live dirty `selected` state written via `HTMLOptionElement.prototype.selected`.
    pub(crate) dirty_selected: Option<bool>,
    /// Attached shadow root slot index, if this element is a shadow host.
    pub shadow_root: Option<u32>,
    /// Host element slot index, if this node is a shadow root.
    pub shadow_host: Option<u32>,
    /// Width and height of a loaded video in pixels.
    pub natural_size: Option<(u32, u32)>,
    /// HTML `<script>` "already started" flag (copied by `cloneNode`, set by fragment parsing).
    pub script_already_started: bool,
}

impl NodeSlot {
    /// Return whether the checkbox or radio button is checked.
    #[must_use]
    pub fn is_checked(&self) -> bool {
        self.checked
            .unwrap_or_else(|| self.attr("checked").is_some())
    }

    /// Return the element tag name if this node is an element.
    #[must_use]
    pub fn tag(&self) -> Option<&str> {
        match &self.kind {
            NodeKind::Element { tag } => Some(tag.as_str()),
            _ => None,
        }
    }

    /// Look up an attribute value by ASCII case-insensitive name.
    #[must_use]
    pub fn attr(&self, name: &str) -> Option<&str> {
        if self.attrs.is_empty() {
            return None;
        }
        self.attrs
            .iter()
            .find(|(k, _)| k.as_str() == name || k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Insert or replace an attribute value and update derived flags.
    pub fn set_attr(&mut self, name: &str, value: String) {
        if name.eq_ignore_ascii_case("disabled") {
            self.disabled = true;
        }
        if name.eq_ignore_ascii_case("value") && self.value.is_none() {
            self.value = Some(value.clone());
        }
        if let Some((_, existing)) = self
            .attrs
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
        {
            *existing = value;
        } else {
            let key = if name.bytes().any(|b| b.is_ascii_uppercase()) {
                name.to_ascii_lowercase()
            } else {
                name.to_owned()
            };
            self.attrs.push((key, value));
        }
    }

    /// Remove an attribute by ASCII case-insensitive name and update derived flags.
    pub fn remove_attr(&mut self, name: &str) -> bool {
        let before = self.attrs.len();
        self.attrs.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
        let removed = self.attrs.len() < before;
        if removed && name.eq_ignore_ascii_case("disabled") {
            self.disabled = false;
        }
        removed
    }
}

/// Generational slab-backed DOM tree with free-list slot reuse.
#[derive(Debug, Clone)]
pub struct SlabDom {
    pub(crate) slots: Vec<Option<NodeSlot>>,
    generations: Vec<u32>,
    pub(crate) free_list: Vec<u32>,
    document_slot: u32,
    pub(crate) live_count: usize,
    pub(crate) quirks_mode: QuirksMode,
    pub(crate) mutation_epoch: u64,
    pub(crate) structure_epoch: u64,
    pub(crate) form_named_epoch: u64,
    pub(crate) form_named_epoch_shared: crate::dom_mutate::SharedEpoch,
    pub(crate) style_slots: Vec<u32>,
    pub(crate) style_epoch: u64,
    pub(crate) has_element_in_style: bool,
    pub(crate) dom_id: crate::dom_style_dirty::DomInstanceId,
    pub(crate) style_dirty: crate::dom_style_dirty::StyleDirtyLog,
    pub(crate) has_utf8_bom: bool,
    pub(crate) index_tracker: crate::dom_ops::DomIndexTracker,
    pub(crate) named_tracker: crate::js::window_named_index::WindowNamedTracker,
    pub(crate) css_imports: Option<Box<crate::css::CssImportStore>>,
    pub(crate) readiness: crate::dom_readiness::DocumentReadiness,
}

impl Default for SlabDom {
    fn default() -> Self {
        Self::new()
    }
}

impl SlabDom {
    /// Create an empty `SlabDom` containing a single root `Document` node.
    #[must_use]
    pub fn new() -> Self {
        let mut dom = Self {
            slots: Vec::new(),
            generations: Vec::new(),
            free_list: Vec::new(),
            document_slot: 0,
            live_count: 0,
            quirks_mode: QuirksMode::NoQuirks,
            mutation_epoch: 0,
            structure_epoch: 0,
            form_named_epoch: 0,
            form_named_epoch_shared: crate::dom_mutate::SharedEpoch::new(0),
            style_slots: Vec::new(),
            style_epoch: 0,
            has_element_in_style: false,
            dom_id: crate::dom_style_dirty::DomInstanceId::next(),
            style_dirty: crate::dom_style_dirty::StyleDirtyLog::new(),
            has_utf8_bom: false,
            index_tracker: crate::dom_ops::DomIndexTracker::default(),
            named_tracker: crate::js::window_named_index::WindowNamedTracker::default(),
            css_imports: None,
            readiness: crate::dom_readiness::DocumentReadiness::default(),
        };
        dom.document_slot = dom.alloc_slot(NodeKind::Document, Vec::new());
        dom
    }

    /// Return the root document slot index.
    #[must_use]
    pub fn document_slot(&self) -> u32 {
        self.document_slot
    }

    /// Return the number of live allocated nodes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.live_count
    }

    /// Return the total number of backing slot entries, including freed slots.
    #[must_use]
    pub fn slot_capacity(&self) -> usize {
        self.slots.len()
    }

    /// Return `true` when zero live nodes are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.live_count == 0
    }

    /// Return the current quirks mode recorded during parsing.
    #[must_use]
    pub fn quirks_mode(&self) -> QuirksMode {
        self.quirks_mode
    }

    /// Return the monotonic mutation epoch incremented on every DOM write.
    #[must_use]
    pub fn mutation_epoch(&self) -> u64 {
        self.mutation_epoch
    }

    /// Increment the form-named epoch after a direct `id`/`name`/`form` attribute write.
    pub fn bump_form_named_epoch(&mut self) {
        let next = self.form_named_epoch.wrapping_add(1);
        self.form_named_epoch = next;
        self.form_named_epoch_shared.store(next);
    }

    /// Increment the monotonic mutation epoch to invalidate derived caches.
    pub fn bump_mutation_epoch(&mut self) {
        self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
    }

    /// Return a reference to the live slot at `slot_index`.
    #[must_use]
    pub fn get(&self, slot_index: u32) -> Option<&NodeSlot> {
        self.slots.get(slot_index as usize)?.as_ref()
    }

    /// Set the live checked state of `slot`. Return whether the visible state changed.
    ///
    /// Later changes of the `checked` attribute no longer affect the control.
    pub(crate) fn set_checked(&mut self, slot: u32, checked: bool) -> bool {
        let Some(changed) = self.get(slot).map(|node| node.is_checked() != checked) else {
            return false;
        };
        let node = if changed {
            self.get_mut(slot)
        } else {
            // No style or layout depends on this write, so the epochs stay.
            self.slots.get_mut(slot as usize).and_then(Option::as_mut)
        };
        if let Some(node) = node {
            node.checked = Some(checked);
        }
        changed
    }

    /// Return a mutable reference to the live slot at `slot_index`.
    #[must_use]
    pub fn get_mut(&mut self, slot_index: u32) -> Option<&mut NodeSlot> {
        let is_text = matches!(
            self.slots.get(slot_index as usize)?.as_ref()?.kind,
            NodeKind::Text(_)
        );
        let affects_style = !self.style_slots.is_empty() && self.slot_affects_style(slot_index);
        self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
        if is_text {
            self.structure_epoch = self.structure_epoch.wrapping_add(1);
        }
        if affects_style {
            self.style_epoch = self.style_epoch.wrapping_add(1);
            self.mark_full_style_dirty();
        } else {
            self.mark_style_dirty(slot_index);
        }
        self.slots.get_mut(slot_index as usize)?.as_mut()
    }

    /// Return a reference to `slot_index` only when its live `generation` matches.
    #[must_use]
    pub fn get_checked(&self, slot_index: u32, generation: u32) -> Option<&NodeSlot> {
        let slot = self.get(slot_index)?;
        (slot.generation == generation).then_some(slot)
    }

    /// Allocate a new node slot, reusing a freed slot and bumping its generation when available.
    pub fn alloc_slot(&mut self, kind: NodeKind, attrs: Vec<(String, String)>) -> u32 {
        let is_style =
            matches!(&kind, NodeKind::Element { tag } if tag.eq_ignore_ascii_case("style"));
        let disabled = attrs
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("disabled"));
        let value = attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("value"))
            .map(|(_, v)| v.clone());

        let (slot_index, generation) = if let Some(reused) = self.free_list.pop() {
            let gen_entry = &mut self.generations[reused as usize];
            *gen_entry = gen_entry.saturating_add(1);
            (reused, *gen_entry)
        } else {
            let idx = self.slots.len() as u32;
            self.slots.push(None);
            self.generations.push(1);
            (idx, 1)
        };

        self.slots[slot_index as usize] = Some(NodeSlot {
            slot_index,
            generation,
            parent: NO_NODE,
            prev_sibling: NO_NODE,
            next_sibling: NO_NODE,
            children: Vec::new(),
            kind,
            attrs,
            value,
            selection: None,
            checked: None,
            disabled,
            popover_open: false,
            dialog_modal: false,
            dirty_checked: None,
            dirty_selected: None,
            shadow_root: None,
            shadow_host: None,
            natural_size: None,
            script_already_started: false,
        });
        self.live_count = self.live_count.saturating_add(1);
        if is_style {
            self.register_style_slot(slot_index);
        }
        self.bump_mutation_epoch();
        slot_index
    }

    /// Append `child` as the last child of `parent`, detaching from any previous parent.
    /// Refuses inserting a `DocumentFragment` node itself as a child (no-op).
    pub fn append_child(&mut self, parent: u32, child: u32) {
        if self.is_fragment(child) {
            return;
        }
        let Some(child_parent) = self.get(child).map(|c| c.parent) else {
            return;
        };
        if self.get(parent).is_none() {
            return;
        }
        if child_parent != NO_NODE {
            self.detach(child);
        }
        self.insert_child_at(parent, child, usize::MAX);
    }

    fn slot_links(&self, slot: u32) -> Option<(u32, u32, u32)> {
        self.get(slot)
            .map(|s| (s.parent, s.prev_sibling, s.next_sibling))
    }

    fn endpoint_pos(parent: &NodeSlot, target: u32, prev: u32, next: u32) -> Option<usize> {
        if prev == NO_NODE && parent.children.first() == Some(&target) {
            Some(0)
        } else if next == NO_NODE && parent.children.last() == Some(&target) {
            parent.children.len().checked_sub(1)
        } else {
            None
        }
    }

    fn resolve_insert_positions(
        pslot: &NodeSlot,
        before: u32,
        b_ends: (u32, u32),
        child: Option<(u32, u32, u32)>,
    ) -> (Option<usize>, Option<usize>) {
        let mut bpos = Self::endpoint_pos(pslot, before, b_ends.0, b_ends.1);
        let mut cpos = child.and_then(|(c, p, n)| Self::endpoint_pos(pslot, c, p, n));
        if bpos.is_some() && (child.is_none() || cpos.is_some()) {
            return (bpos, cpos);
        }
        for (idx, &c) in pslot.children.iter().enumerate() {
            if bpos.is_none() && c == before {
                bpos = Some(idx);
            } else if let Some((ch, _, _)) = child
                && cpos.is_none()
                && c == ch
            {
                cpos = Some(idx);
            }
            if bpos.is_some() && (child.is_none() || cpos.is_some()) {
                break;
            }
        }
        (bpos, cpos)
    }

    /// Insert `child` immediately before direct child `before` under `parent`.
    ///
    /// Returns `false` if `child` is missing, is a `DocumentFragment`, or `before` is not a direct
    /// child of `parent`, leaving the DOM unchanged.
    pub fn insert_before(&mut self, parent: u32, child: u32, before: u32) -> bool {
        if self.is_fragment(child) {
            return false;
        }
        let (Some((cp, cprev, cnext)), Some((bp, bprev, bnext))) =
            (self.slot_links(child), self.slot_links(before))
        else {
            return false;
        };
        if bp != parent {
            return false;
        }
        if child == before || (cp == parent && cnext == before) {
            return true;
        }
        let Some(pslot) = self.get(parent) else {
            return false;
        };
        let same = (cp == parent).then_some((child, cprev, cnext));
        let (Some(mut pos), cpos) =
            Self::resolve_insert_positions(pslot, before, (bprev, bnext), same)
        else {
            return false;
        };
        if let Some(old_pos) = cpos {
            pos = if old_pos < pos { pos - 1 } else { pos };
            self.note_subtree_removed_for_index(parent, child);
            self.note_child_form_named_change(child);
            self.unlink_siblings(cprev, cnext);
            if let Some(ps) = self.get_mut(parent)
                && ps.children.get(old_pos) == Some(&child)
            {
                ps.children.remove(old_pos);
            }
            self.mark_child_list_middle_dirty(parent, old_pos);
            self.set_links(child, NO_NODE, NO_NODE, NO_NODE);
        } else if cp != NO_NODE {
            self.detach(child);
        }
        self.insert_child_at(parent, child, pos);
        true
    }

    pub(super) fn insert_child_at(&mut self, parent: u32, child: u32, pos: usize) {
        if self.is_fragment(child) {
            return;
        }
        self.note_child_inserted_for_style(parent, child);
        self.note_child_form_named_change(child);
        let prev_last_el = self.last_real_element_child(parent);
        let Some(parent_slot) = self.slots.get_mut(parent as usize).and_then(Option::as_mut) else {
            return;
        };
        let old_len = parent_slot.children.len();
        let clamped = pos.min(old_len);
        let prev = clamped
            .checked_sub(1)
            .and_then(|i| parent_slot.children.get(i).copied())
            .unwrap_or(NO_NODE);
        let next = parent_slot
            .children
            .get(clamped)
            .copied()
            .unwrap_or(NO_NODE);
        parent_slot.children.insert(clamped, child);
        if prev != NO_NODE
            && let Some(s) = self.slots.get_mut(prev as usize).and_then(Option::as_mut)
        {
            s.next_sibling = child;
        }
        if next != NO_NODE
            && let Some(s) = self.slots.get_mut(next as usize).and_then(Option::as_mut)
        {
            s.prev_sibling = child;
        }
        self.set_links(child, parent, prev, next);
        self.mark_style_dirty(child);
        if clamped == old_len {
            self.mark_child_list_tail_dirty(parent, old_len, prev_last_el);
        } else {
            self.mark_child_list_middle_dirty(parent, clamped);
        }
    }

    /// Detach `child` from its current parent without freeing it.
    pub fn detach(&mut self, child: u32) {
        let Some((parent, prev, next)) = self.slot_links(child) else {
            return;
        };
        if parent == NO_NODE && prev == NO_NODE && next == NO_NODE {
            return;
        }
        self.unlink_siblings(prev, next);
        if parent != NO_NODE {
            let prev_last_el = self.last_real_element_child(parent);
            let removed = self
                .slots
                .get_mut(parent as usize)
                .and_then(Option::as_mut)
                .map(|parent_slot| {
                    let old_len = parent_slot.children.len();
                    if parent_slot.children.last() == Some(&child) {
                        parent_slot.children.pop();
                        Some((old_len.saturating_sub(1), true))
                    } else if prev == NO_NODE && parent_slot.children.first() == Some(&child) {
                        parent_slot.children.remove(0);
                        Some((0, old_len == 1))
                    } else if let Some(pos) = parent_slot.children.iter().position(|&c| c == child)
                    {
                        parent_slot.children.remove(pos);
                        Some((pos, pos + 1 == old_len))
                    } else {
                        None
                    }
                });
            if let Some(removed_info) = removed {
                self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
                self.structure_epoch = self.structure_epoch.wrapping_add(1);
                match removed_info {
                    Some((pos, true)) => {
                        self.mark_child_list_tail_dirty(parent, pos, prev_last_el);
                    }
                    Some((pos, false)) => self.mark_child_list_middle_dirty(parent, pos),
                    None => self.mark_child_list_dirty(parent),
                }
                self.note_child_detached_for_style(parent, child);
                self.note_subtree_removed_for_index(parent, child);
                self.note_child_form_named_change(child);
            }
        }
        self.set_links(child, NO_NODE, NO_NODE, NO_NODE);
    }

    /// Iterate over all live slots in ascending slot-index order.
    pub fn iter_slots(&self) -> impl Iterator<Item = &NodeSlot> {
        self.slots.iter().filter_map(Option::as_ref)
    }
}

/// Parse an HTML document in `64 KiB` UTF-8 boundary-aligned chunks into a `SlabDom`.
#[must_use]
pub fn parse_html_chunked(html: &str) -> SlabDom {
    let mut dom = SlabDom::new();
    dom.has_utf8_bom = html.starts_with('\u{FEFF}');
    let sink = SlabDomSink::for_document(&mut dom);
    let mut parser = parse_document(sink, html5ever::ParseOpts::default());
    let mut start = 0usize;
    while start < html.len() {
        let mut end = start.saturating_add(HTML_CHUNK_BYTES).min(html.len());
        while end < html.len() && !html.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        if end == start {
            break;
        }
        parser.process(StrTendril::from(&html[start..end]));
        start = end;
    }
    parser.finish();
    dom
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_siblings_consistent(dom: &SlabDom, parent: u32) {
        let children = dom.get(parent).expect("parent exists").children.clone();
        for (idx, &child) in children.iter().enumerate() {
            let node = dom.get(child).expect("child exists");
            assert_eq!(node.parent, parent, "parent mismatch for slot {child}");
            let expected_prev = idx.checked_sub(1).map_or(NO_NODE, |i| children[i]);
            let expected_next = children.get(idx + 1).copied().unwrap_or(NO_NODE);
            assert_eq!(
                node.prev_sibling, expected_prev,
                "prev_sibling mismatch for slot {child} under parent {parent}"
            );
            assert_eq!(
                node.next_sibling, expected_next,
                "next_sibling mismatch for slot {child} under parent {parent}"
            );
        }
    }

    fn assert_tree_consistent(dom: &SlabDom) {
        for slot in dom.iter_slots() {
            assert_siblings_consistent(dom, slot.slot_index);
        }
    }

    fn alloc_el(dom: &mut SlabDom, tag: &str) -> u32 {
        dom.alloc_slot(
            NodeKind::Element {
                tag: tag.to_string(),
            },
            Vec::new(),
        )
    }

    #[test]
    fn sibling_links_append_and_insert_before() {
        let mut dom = SlabDom::new();
        let parent = alloc_el(&mut dom, "div");
        let a = alloc_el(&mut dom, "a");
        let b = alloc_el(&mut dom, "b");
        let c = alloc_el(&mut dom, "c");
        let d = alloc_el(&mut dom, "d");
        let e = alloc_el(&mut dom, "e");

        dom.append_child(parent, b);
        assert_siblings_consistent(&dom, parent);
        dom.append_child(parent, d);
        assert_siblings_consistent(&dom, parent);

        assert!(dom.insert_before(parent, a, b));
        assert!(dom.insert_before(parent, c, d));
        assert!(dom.insert_before(parent, e, a));
        dom.append_child(parent, e);

        assert_eq!(
            dom.get(parent).expect("parent").children,
            vec![a, b, c, d, e]
        );
        assert_siblings_consistent(&dom, parent);
    }

    #[test]
    fn sibling_links_detach_remove_and_reparent() {
        let mut dom = SlabDom::new();
        let p1 = alloc_el(&mut dom, "div");
        let p2 = alloc_el(&mut dom, "section");
        let a = alloc_el(&mut dom, "a");
        let b = alloc_el(&mut dom, "b");
        let c = alloc_el(&mut dom, "c");
        let d = alloc_el(&mut dom, "d");

        for &node in &[a, b, c, d] {
            dom.append_child(p1, node);
        }

        // Remove middle (b), start (a), end (d).
        dom.detach(b);
        assert_eq!(dom.get(b).expect("b").prev_sibling, NO_NODE);
        assert_eq!(dom.get(b).expect("b").next_sibling, NO_NODE);
        assert_eq!(dom.get(b).expect("b").parent, NO_NODE);
        assert_siblings_consistent(&dom, p1);

        dom.detach(a);
        assert_eq!(dom.get(a).expect("a").next_sibling, NO_NODE);
        assert_siblings_consistent(&dom, p1);

        dom.remove_subtree(d);
        assert_siblings_consistent(&dom, p1);

        // Re-parent remaining child (c) and re-insert detached nodes into p2.
        dom.append_child(p2, a);
        dom.append_child(p2, c);
        assert!(dom.insert_before(p2, b, c));
        assert_eq!(dom.get(p1).expect("p1").children, Vec::<u32>::new());
        assert_eq!(dom.get(p2).expect("p2").children, vec![a, b, c]);
        assert_tree_consistent(&dom);

        // Re-parenting a node from middle to end of same parent.
        dom.append_child(p2, b);
        assert_eq!(dom.get(p2).expect("p2").children, vec![a, c, b]);
        assert_siblings_consistent(&dom, p2);
    }

    #[test]
    fn sibling_links_after_parse_html_chunked() {
        let html = "<!doctype html><html><body><div><p>one<span>two</span>three</p><!--c--><ul><li>1</li><li>2</li><li>3</li></ul><table><tr><td>cell</td></tr><p>fostered</p></table></div></body></html>";
        let dom = parse_html_chunked(html);
        assert_tree_consistent(&dom);
    }

    #[test]
    fn declarative_shadow_root_open_moves_template_contents_and_keeps_light_dom() {
        let html = "<div id=h22><template shadowrootmode=open><style>:host{color:green}</style>22 <slot></slot></template>slotted</div>";
        let dom = parse_html_chunked(html);
        let h22 = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("h22"))
            .expect("h22 element")
            .slot_index;
        let (sr_slot, mode) = dom.shadow_root(h22).expect("shadow root attached");
        assert_eq!(mode, ShadowMode::Open);
        let sr = dom.get(sr_slot).expect("shadow root slot");
        assert_eq!(sr.shadow_host, Some(h22));
        let sr_children: Vec<_> = sr
            .children
            .iter()
            .map(|&idx| &dom.get(idx).expect("shadow child").kind)
            .collect();
        assert_eq!(sr_children.len(), 3);
        assert!(matches!(sr_children[0], NodeKind::Element { tag } if tag == "style"));
        assert!(matches!(sr_children[1], NodeKind::Text(t) if t == "22 "));
        assert!(matches!(sr_children[2], NodeKind::Element { tag } if tag == "slot"));
        let light_children: Vec<_> = dom
            .get(h22)
            .expect("h22 slot")
            .children
            .iter()
            .map(|&idx| &dom.get(idx).expect("light child").kind)
            .collect();
        assert_eq!(light_children.len(), 1);
        assert!(matches!(light_children[0], NodeKind::Text(t) if t == "slotted"));
    }
}
