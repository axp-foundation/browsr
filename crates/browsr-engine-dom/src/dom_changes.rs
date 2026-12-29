//! Record of DOM changes for `MutationObserver`.

use crate::dom::{NO_NODE, NodeKind, SlabDom};

const MAX_ANCESTOR_HOPS: usize = 512;

/// Most changes that wait for the observers. Later changes are lost.
const MAX_CHANGES: usize = 65_536;

/// Slot and generation of a node.
pub type NodeId = (u32, u32);

/// Changes that one observer wants for one node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Watch {
    /// Watched node identifier.
    pub node: NodeId,
    /// Changes below the node count too.
    pub subtree: bool,
    /// Watch child list mutations.
    pub children: bool,
    /// Watch attribute mutations.
    pub attributes: bool,
    /// Watch character data mutations.
    pub text: bool,
}

/// What changed in a node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeKind {
    /// Child list changed.
    Children {
        /// Added child nodes.
        added: Vec<NodeId>,
        /// Removed child nodes.
        removed: Vec<NodeId>,
        /// Previous sibling before the change.
        previous: Option<NodeId>,
        /// Next sibling after the change.
        next: Option<NodeId>,
    },
    /// Element attribute changed.
    Attribute {
        /// Attribute name.
        name: String,
        /// Previous attribute value.
        old: Option<String>,
    },
    /// Text node content changed.
    Text {
        /// Previous text content.
        old: String,
    },
}

/// One change of a watched node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomChange {
    /// Target node of the mutation.
    pub target: NodeId,
    /// Kind of mutation recorded.
    pub kind: ChangeKind,
    /// Watched nodes at or above the target when it changed.
    pub seen_by: Vec<NodeId>,
    /// Operation that made the change.
    group: u64,
}

/// Node that a caller can change through `SlabDom::get_mut`, as it was before.
#[derive(Debug, Clone)]
struct Snapshot {
    slot: u32,
    generation: u32,
    attributes: Option<Vec<(String, String)>>,
    text: Option<String>,
}

/// Changes of the watched nodes of one document.
#[derive(Debug, Clone, Default)]
pub struct ChangeLog {
    watched: Vec<Watch>,
    changes: Vec<DomChange>,
    snapshot: Option<Snapshot>,
    group: u64,
    /// Number of changes before the current recording. It keeps all changes, for undo.
    recording: Option<usize>,
}

fn text_of(kind: &NodeKind) -> Option<&String> {
    match kind {
        NodeKind::Text(text)
        | NodeKind::CDataSection(text)
        | NodeKind::Comment(text)
        | NodeKind::ProcessingInstruction { data: text, .. } => Some(text),
        _ => None,
    }
}

impl SlabDom {
    /// Record the changes of these nodes from now on. An empty list stops it.
    pub fn watch_changes(&mut self, watched: Vec<Watch>) {
        self.settle_changes();
        self.changes.watched = watched;
    }

    /// Return the recorded changes, the oldest first.
    pub fn take_changes(&mut self) -> Vec<DomChange> {
        self.settle_changes();
        std::mem::take(&mut self.changes.changes)
    }

    /// Return whether changes wait for the observers.
    pub fn has_new_changes(&mut self) -> bool {
        if self.changes.recording.is_some() {
            return false;
        }
        self.settle_changes();
        self.has_changes()
    }

    /// Return whether a recorded change still needs its removed nodes.
    pub const fn has_changes(&self) -> bool {
        !self.changes.changes.is_empty()
    }

    /// Record all changes until `stop_recording`.
    pub fn start_recording(&mut self) {
        self.settle_changes();
        self.changes.group = self.changes.group.wrapping_add(1);
        self.changes.recording = Some(self.changes.changes.len());
    }

    /// Return the changes since `start_recording`, the oldest first.
    pub fn stop_recording(&mut self) -> Vec<DomChange> {
        self.settle_changes();
        let log = &mut self.changes;
        log.group = log.group.wrapping_add(1);
        let Some(start) = log.recording.take() else {
            return Vec::new();
        };
        let recorded = log.changes.split_off(start.min(log.changes.len()));
        let seen = recorded.iter().filter(|change| !change.seen_by.is_empty());
        log.changes.extend(seen.cloned());
        recorded
    }

    /// Start a new operation. Changes of one operation can share a record.
    pub fn begin_change_group(&mut self) {
        if self.is_watched() && self.changes.recording.is_none() {
            self.settle_changes();
            self.changes.group = self.changes.group.wrapping_add(1);
        }
    }

    /// Return `true` when any mutation observer, recorder, or custom element reaction is active.
    pub const fn is_watched(&self) -> bool {
        !self.changes.watched.is_empty()
            || self.changes.recording.is_some()
            || self.reactions.is_on()
    }

    fn node_id(&self, slot: u32) -> Option<NodeId> {
        if slot == NO_NODE {
            return None;
        }
        self.get(slot).map(|node| (slot, node.generation))
    }

    /// Return the watched nodes that see a change of the node `slot`.
    fn watchers(&self, slot: u32, wants: impl Fn(&Watch) -> bool) -> Vec<NodeId> {
        let mut seen_by = Vec::new();
        if self.changes.watched.is_empty() {
            return seen_by;
        }
        let mut cur = slot;
        for _ in 0..MAX_ANCESTOR_HOPS {
            let Some(node) = self.get(cur) else {
                break;
            };
            let id = (cur, node.generation);
            let is_watched =
                |watch: &Watch| watch.node == id && (watch.subtree || cur == slot) && wants(watch);
            if self.changes.watched.iter().any(is_watched) {
                seen_by.push(id);
            }
            cur = node.parent;
        }
        seen_by
    }

    /// Keep the state of `slot` before a caller changes it.
    pub fn note_node_access(&mut self, slot: u32) {
        self.settle_changes();
        let is_recording = self.changes.recording.is_some();
        let is_custom = self
            .node_id(slot)
            .is_some_and(|node| self.is_custom_element(node));
        let attributes =
            is_recording || is_custom || !self.watchers(slot, |watch| watch.attributes).is_empty();
        let Some(node) = self.slots.get_mut(slot as usize).and_then(Option::as_mut) else {
            return;
        };
        node.same_attr = None;
        let Some(node) = self.get(slot) else {
            return;
        };
        let attributes = (attributes && node.tag().is_some()).then(|| node.attrs.clone());
        let generation = node.generation;
        let text = text_of(&node.kind)
            .filter(|_| is_recording || !self.watchers(slot, |watch| watch.text).is_empty())
            .cloned();
        if attributes.is_some() || text.is_some() {
            self.changes.snapshot = Some(Snapshot {
                slot,
                generation,
                attributes,
                text,
            });
        }
    }

    /// Record that a script set the attribute `name` of `slot` to the value it has.
    pub fn note_same_attr(&mut self, slot: u32, name: &str) {
        if !self.is_watched() {
            return;
        }
        self.settle_changes();
        let Some(node) = self.get(slot) else {
            return;
        };
        let mut attrs = node.attrs.iter();
        let Some((name, value)) = attrs.find(|(known, _)| known.eq_ignore_ascii_case(name)) else {
            return;
        };
        let (name, value) = (name.clone(), value.clone());
        let target = (slot, node.generation);
        self.react_to_attribute(target, &name, Some(&value));
        let kind = ChangeKind::Attribute {
            name,
            old: Some(value),
        };
        let seen_by = self.watchers(slot, |watch| watch.attributes);
        self.push_change(target, kind, seen_by);
    }

    /// Record what the last caller of `get_mut` changed.
    pub fn settle_changes(&mut self) {
        let Some(before) = self.changes.snapshot.take() else {
            return;
        };
        let Some(node) = self.get_checked(before.slot, before.generation) else {
            return;
        };
        let mut kinds = Vec::new();
        if let Some(old) = before.attributes {
            let same = node.same_attr.and_then(|i| node.attrs.get(usize::from(i)));
            for (name, value) in &old {
                let is_set_again = same.is_some_and(|(set, _)| set == name);
                if is_set_again || node.attr(name) != Some(value) {
                    kinds.push(ChangeKind::Attribute {
                        name: name.clone(),
                        old: Some(value.clone()),
                    });
                }
            }
            for (name, _) in &node.attrs {
                if !old.iter().any(|(known, _)| known == name) {
                    kinds.push(ChangeKind::Attribute {
                        name: name.clone(),
                        old: None,
                    });
                }
            }
        }
        if let Some(old) = before.text
            && text_of(&node.kind) != Some(&old)
        {
            kinds.push(ChangeKind::Text { old });
        }
        for kind in kinds {
            if let ChangeKind::Attribute { name, old } = &kind {
                self.react_to_attribute((before.slot, before.generation), name, old.as_deref());
            }
            let is_text = matches!(kind, ChangeKind::Text { .. });
            let wants = |watch: &Watch| {
                if is_text {
                    watch.text
                } else {
                    watch.attributes
                }
            };
            let seen_by = self.watchers(before.slot, wants);
            self.push_change((before.slot, before.generation), kind, seen_by);
        }
    }

    fn push_change(&mut self, target: NodeId, kind: ChangeKind, seen_by: Vec<NodeId>) {
        let is_wanted = !seen_by.is_empty() || self.changes.recording.is_some();
        if is_wanted && self.changes.changes.len() < MAX_CHANGES {
            self.changes.changes.push(DomChange {
                target,
                kind,
                seen_by,
                group: self.changes.group,
            });
        }
    }

    /// Record that `added` came into `parent` between `previous` and `next`.
    pub fn note_children_added(
        &mut self,
        parent: u32,
        added: &[u32],
        (previous, next): (u32, u32),
    ) {
        let (Some(target), Some((previous, next))) =
            (self.node_id(parent), self.change_links(previous, next))
        else {
            return;
        };
        let new: Vec<NodeId> = added.iter().filter_map(|&c| self.node_id(c)).collect();
        self.react_to_children(parent, &new, true);
        if let Some((added, removed, before, after)) = self.last_children_change(target)
            && *after == next
            && added.last().copied().or(*before) == previous
            && (!added.is_empty() || !removed.is_empty())
        {
            added.extend(new);
            return;
        }
        let seen_by = self.watchers(parent, |watch| watch.children);
        let kind = ChangeKind::Children {
            added: new,
            removed: Vec::new(),
            previous,
            next,
        };
        self.push_change(target, kind, seen_by);
    }

    /// Record that `removed` left `parent`, where it was between `previous` and `next`.
    pub fn note_children_removed(
        &mut self,
        parent: u32,
        removed: &[u32],
        (previous, next): (u32, u32),
    ) {
        let (Some(target), Some((previous, next))) =
            (self.node_id(parent), self.change_links(previous, next))
        else {
            return;
        };
        let old: Vec<NodeId> = removed.iter().filter_map(|&c| self.node_id(c)).collect();
        self.react_to_children(parent, &old, false);
        if let Some((added, removed, before, after)) = self.last_children_change(target)
            && old.len() == 1
            && *after == old.first().copied()
            && added.last().copied().or(*before) == previous
        {
            removed.extend(old);
            *after = next;
            return;
        }
        let seen_by = self.watchers(parent, |watch| watch.children);
        let kind = ChangeKind::Children {
            added: Vec::new(),
            removed: old,
            previous,
            next,
        };
        self.push_change(target, kind, seen_by);
    }

    /// Return the nodes beside a change, after all older changes are recorded.
    fn change_links(
        &mut self,
        previous: u32,
        next: u32,
    ) -> Option<(Option<NodeId>, Option<NodeId>)> {
        self.settle_changes();
        Some((self.node_id(previous), self.node_id(next)))
    }

    /// Return the last change when the same operation changed the children of `target`.
    #[allow(clippy::type_complexity)]
    fn last_children_change(
        &mut self,
        target: NodeId,
    ) -> Option<(
        &mut Vec<NodeId>,
        &mut Vec<NodeId>,
        &mut Option<NodeId>,
        &mut Option<NodeId>,
    )> {
        let group = self.changes.group;
        let last = self.changes.changes.last_mut()?;
        if last.target != target || last.group != group {
            return None;
        }
        match &mut last.kind {
            ChangeKind::Children {
                added,
                removed,
                previous,
                next,
            } => Some((added, removed, previous, next)),
            _ => None,
        }
    }
}
