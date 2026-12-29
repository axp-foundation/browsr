//! Record of DOM changes that custom elements hear of: moved nodes and changed attributes.

use std::collections::HashSet;

use crate::dom::{NO_NODE, SlabDom};
use crate::dom_changes::NodeId;

/// Most changes that wait for the custom elements. Later changes are lost.
const MAX_WAITING: usize = 65_536;

/// Most parents between a node and its document.
const MAX_DEPTH: usize = 4_096;

/// One change that can call a custom element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomReaction {
    /// The node and all nodes in it came into a parent.
    Added(NodeId),
    /// The node and all nodes in it left their parent.
    Removed(NodeId),
    /// The attribute `name` of a custom element changed.
    Attribute {
        /// Target custom element.
        node: NodeId,
        /// Attribute name.
        name: String,
        /// Previous attribute value.
        old: Option<String>,
        /// New attribute value.
        new: Option<String>,
    },
}

/// Changes of one document since the custom elements were called.
#[derive(Debug, Clone, Default)]
pub struct ReactionLog {
    is_on: bool,
    /// Elements with a constructed custom element.
    elements: HashSet<NodeId>,
    waiting: Vec<DomReaction>,
}

impl ReactionLog {
    /// Return `true` when custom element reaction tracking is active.
    pub const fn is_on(&self) -> bool {
        self.is_on
    }

    fn push(&mut self, reaction: DomReaction) {
        if self.waiting.len() < MAX_WAITING {
            self.waiting.push(reaction);
        }
    }
}

impl SlabDom {
    /// Record changes from now on, because the document defines a custom element.
    pub const fn start_reactions(&mut self) {
        self.reactions.is_on = true;
    }

    /// Record the attribute changes of the custom element `node` too.
    pub fn add_custom_element(&mut self, node: NodeId) {
        self.reactions.is_on = true;
        self.reactions.elements.insert(node);
    }

    /// Return `true` when `node` is registered as a custom element.
    pub fn is_custom_element(&self, node: NodeId) -> bool {
        self.reactions.is_on && self.reactions.elements.contains(&node)
    }

    /// Return whether changes wait for the custom elements.
    pub fn has_reactions(&mut self) -> bool {
        if !self.reactions.is_on {
            return false;
        }
        self.settle_changes();
        !self.reactions.waiting.is_empty()
    }

    /// Return the changes that wait, the oldest first.
    pub fn take_reactions(&mut self) -> Vec<DomReaction> {
        self.settle_changes();
        std::mem::take(&mut self.reactions.waiting)
    }

    /// Return whether `slot` is in the document or in a shadow tree of it.
    pub fn is_in_document(&self, slot: u32) -> bool {
        let document = self.document_slot();
        let mut current = slot;
        for _ in 0..MAX_DEPTH {
            if current == document {
                return true;
            }
            let Some(node) = self.get(current) else {
                return false;
            };
            current = if node.parent == NO_NODE {
                node.shadow_host.unwrap_or(NO_NODE)
            } else {
                node.parent
            };
        }
        false
    }

    /// Record that `nodes` came into `parent` or left it. Only a parent in the document counts.
    pub fn react_to_children(&mut self, parent: u32, nodes: &[NodeId], is_added: bool) {
        if !self.reactions.is_on || !self.is_in_document(parent) {
            return;
        }
        for &node in nodes {
            self.reactions.push(if is_added {
                DomReaction::Added(node)
            } else {
                DomReaction::Removed(node)
            });
        }
    }

    /// Queue an attribute-changed reaction for a registered custom element.
    pub fn react_to_attribute(&mut self, node: NodeId, name: &str, old: Option<&str>) {
        if !self.is_custom_element(node) {
            return;
        }
        let new = self.get(node.0).and_then(|n| n.attr(name));
        let reaction = DomReaction::Attribute {
            node,
            name: name.to_owned(),
            old: old.map(str::to_owned),
            new: new.map(str::to_owned),
        };
        self.reactions.push(reaction);
    }
}
