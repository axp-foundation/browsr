//! Undo and redo in editable elements.

use std::any::Any;

use ecmar::{EcmaResult, HostData, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::dom_changes::{ChangeKind, DomChange, NodeId};
use crate::js::dom_ranges::RangeInner;
use crate::js::ecmar_rt::{get_vm_data, get_vm_data_mut, set_vm_data};
use crate::js::element::ElementHandle;
use crate::js::iframe::{change_doc_dom, with_doc_dom};

use super::tree::children;

/// Most steps that the user can take back.
const MAX_STEPS: usize = 500;

/// One step that the user can take back.
#[derive(Debug, Clone)]
pub(super) struct Step {
    pub(super) host: ElementHandle,
    pub(super) changes: Vec<DomChange>,
    /// Selection before the step.
    pub(super) before: RangeInner,
    /// Selection after the step.
    pub(super) after: RangeInner,
    /// The next typed text joins this step.
    pub(super) is_typing: bool,
}

/// Steps of all editable elements of one page.
#[derive(Default)]
struct History {
    done: Vec<Step>,
    undone: Vec<Step>,
}

impl HostData for History {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, _visitor: &mut dyn FnMut(JsValue)) {}
}

fn history(vm: &mut Vm) -> Option<&mut History> {
    if get_vm_data::<History>(vm).is_none() {
        set_vm_data(vm, History::default());
    }
    get_vm_data_mut::<History>(vm)
}

/// Keep `step`, so that the user can take it back.
pub(super) fn keep(vm: &mut Vm, step: Step) {
    if step.changes.is_empty() {
        return;
    }
    let Some(history) = history(vm) else {
        return;
    };
    let mut dropped = std::mem::take(&mut history.undone);
    match history.done.last_mut() {
        Some(last)
            if step.is_typing
                && last.is_typing
                && last.host == step.host
                && last.after == step.before =>
        {
            last.changes.extend(step.changes);
            last.after = step.after;
        }
        _ => history.done.push(step),
    }
    if history.done.len() > MAX_STEPS {
        dropped.push(history.done.remove(0));
    }
    for step in dropped {
        free_removed_nodes(vm, &step);
    }
}

/// Free the nodes that only `step` still knows.
fn free_removed_nodes(vm: &mut Vm, step: &Step) {
    let doc_id = step.host.doc_id;
    let nodes = step.changes.iter().flat_map(|change| match &change.kind {
        ChangeKind::Children { added, removed, .. } => added.iter().chain(removed).copied(),
        _ => [].iter().chain(&[]).copied(),
    });
    let nodes: Vec<NodeId> = nodes.collect();
    let _ = change_doc_dom(vm, doc_id, |vm, state| {
        let mut roots: Vec<u32> = nodes
            .iter()
            .filter(|(slot, generation)| {
                let node = state.dom.get_checked(*slot, *generation);
                node.is_some_and(|node| node.parent == NO_NODE)
            })
            .map(|(slot, _)| *slot)
            .collect();
        roots.sort_unstable();
        roots.dedup();
        crate::js::observer_proto::reclaim_unwrapped_subtrees(vm, &mut state.dom, doc_id, &roots);
    });
}

/// Return whether there is a step to take back, or to do again for `redo`.
pub(super) fn has_step(vm: &Vm, redo: bool) -> bool {
    get_vm_data::<History>(vm).is_some_and(|history| {
        let steps = if redo { &history.undone } else { &history.done };
        !steps.is_empty()
    })
}

/// Take the last step back, or do it again for `redo`.
///
/// Return its editable element, the selection to show, and the nodes that left the page.
pub(super) fn take_back(
    vm: &mut Vm,
    redo: bool,
) -> EcmaResult<Option<(ElementHandle, RangeInner, Vec<u32>)>> {
    let step = history(vm).and_then(|history| {
        let steps = if redo {
            &mut history.undone
        } else {
            &mut history.done
        };
        steps.pop()
    });
    let Some(step) = step else {
        return Ok(None);
    };
    let reverted = with_doc_dom(vm, step.host.doc_id, |state| {
        state.dom.start_recording();
        let mut removed = Vec::new();
        let is_reverted = step
            .changes
            .iter()
            .rev()
            .all(|change| revert(&mut state.dom, change, &mut removed).is_some());
        state.dom_mutated = true;
        (is_reverted, state.dom.stop_recording(), removed)
    })?;
    let (is_reverted, changes, removed) = reverted;
    let shown = if redo {
        step.after.clone()
    } else {
        step.before.clone()
    };
    let other = Step {
        host: step.host.clone(),
        changes,
        is_typing: false,
        ..step
    };
    let Some(history) = history(vm) else {
        return Ok(None);
    };
    if !is_reverted {
        // A script changed the nodes, so no older step fits any more.
        history.done.clear();
        history.undone.clear();
    } else if redo {
        history.done.push(other);
    } else {
        history.undone.push(other);
    }
    Ok(Some((step.host, shown, removed)))
}

fn revert(dom: &mut SlabDom, change: &DomChange, detached: &mut Vec<u32>) -> Option<()> {
    let (target, generation) = change.target;
    dom.get_checked(target, generation)?;
    match &change.kind {
        ChangeKind::Text { old } => {
            if let NodeKind::Text(text) = &mut dom.get_mut(target)?.kind {
                text.clone_from(old);
            }
        }
        ChangeKind::Attribute { name, old } => {
            let attributes = &mut dom.get_mut(target)?.attrs;
            let known = attributes.iter_mut().find(|(known, _)| known == name);
            match (known, old) {
                (Some((_, value)), Some(old)) => value.clone_from(old),
                (None, Some(old)) => attributes.push((name.clone(), old.clone())),
                (_, None) => attributes.retain(|(known, _)| known != name),
            }
        }
        ChangeKind::Children {
            added,
            removed,
            previous,
            next,
        } => {
            for &(slot, generation) in added {
                if dom.get_checked(slot, generation)?.parent == target {
                    dom.detach(slot);
                    detached.push(slot);
                }
            }
            let index_of = |dom: &SlabDom, node: Option<NodeId>| {
                let (slot, _) = node?;
                children(dom, target).iter().position(|&c| c == slot)
            };
            let start = index_of(dom, *previous)
                .map(|index| index + 1)
                .or_else(|| index_of(dom, *next))
                .unwrap_or(0);
            for (shift, &(slot, generation)) in removed.iter().enumerate() {
                dom.get_checked(slot, generation)?;
                super::delete::insert_at(dom, target, start + shift, slot);
            }
        }
    }
    Some(())
}
