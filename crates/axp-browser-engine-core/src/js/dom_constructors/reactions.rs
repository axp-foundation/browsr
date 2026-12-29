//! Calls of custom elements: upgrade, `connectedCallback`, `disconnectedCallback`, and
//! `attributeChangedCallback`.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom::SlabDom;
use crate::dom_changes::NodeId;
use crate::dom_reactions::DomReaction;
use crate::js::ecmar_rt::{
    get_vm_data, get_vm_data_mut, js_null, js_str, js_undef, pin_internal_gc_root,
};
use crate::js::element::{ElementHandle, make_element_object};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe::{read_doc_dom, with_doc_dom};
use crate::js::uncaught::call_in_realm;

use super::registry::{
    CustomElementRegistry, Definition, collect_matching_elements, upgrade_element_handle,
};

/// Most rounds of callbacks that change the DOM again. A loop of callbacks stops here.
const MAX_ROUNDS: usize = 1_000;

/// Wrap a DOM method: the custom elements hear of its changes before it returns.
macro_rules! reacting {
    ($method:expr) => {
        |vm: &mut ecmar::Vm, this: ecmar::JsValue, args: &[ecmar::JsValue]| {
            let method: crate::js::ecmar_rt::StatelessMethodFn = $method;
            let result = method(vm, this, args);
            crate::js::dom_constructors::finish_reactions(vm, result)
        }
    };
}
pub(crate) use reacting;

/// Remember that the custom elements of `doc_id` have calls to get.
///
/// A microtask makes the calls when no DOM method does it earlier.
pub(crate) fn note_reactions(vm: &mut Vm, doc_id: Option<u32>) {
    let Some(registry) = get_vm_data_mut::<CustomElementRegistry>(vm) else {
        return;
    };
    if !registry.waiting_docs.contains(&doc_id) {
        registry.waiting_docs.push(doc_id);
    }
    if registry.is_queued {
        return;
    }
    let known = registry.run_waiting;
    let Some(run) = known.or_else(|| {
        let function = vm
            .alloc_host_method(Box::new(|vm, _, _| {
                if let Some(registry) = get_vm_data_mut::<CustomElementRegistry>(vm) {
                    registry.is_queued = false;
                }
                run_reactions(vm)?;
                Ok(js_undef())
            }))
            .ok()?;
        let function = function.as_handle()?;
        pin_internal_gc_root(vm, function);
        Some(function)
    }) else {
        return;
    };
    if let Some(registry) = get_vm_data_mut::<CustomElementRegistry>(vm) {
        registry.run_waiting = Some(run);
        registry.is_queued = true;
    }
    vm.enqueue_microtask(JsValue::from_handle(run));
}

/// Return whether `doc_id` can have changes for custom elements.
pub(crate) fn has_waiting_reactions(vm: &Vm, doc_id: Option<u32>) -> bool {
    get_vm_data::<CustomElementRegistry>(vm).is_some_and(|r| !r.definitions.is_empty())
        && read_doc_dom(vm, doc_id, |state| state.dom.has_reactions()).unwrap_or(false)
}

/// Make the waiting calls, then return the `result` of the DOM method that caused them.
pub(crate) fn finish_reactions(vm: &mut Vm, result: EcmaResult<JsValue>) -> EcmaResult<JsValue> {
    let is_waiting = |registry: &CustomElementRegistry| !registry.waiting_docs.is_empty();
    if !get_vm_data::<CustomElementRegistry>(vm).is_some_and(is_waiting) {
        return result;
    }
    let mark = save_gc_roots(vm);
    let thrown = vm.take_pending_exception();
    for value in result.iter().chain(&thrown) {
        push_gc_root(vm, *value);
    }
    let ran = run_reactions(vm);
    restore_gc_roots(vm, mark);
    if let Some(thrown) = thrown {
        let _ = vm.throw_value(thrown);
    }
    ran?;
    result
}

fn run_reactions(vm: &mut Vm) -> EcmaResult<()> {
    for _ in 0..MAX_ROUNDS {
        let next = get_vm_data_mut::<CustomElementRegistry>(vm).and_then(|r| r.waiting_docs.pop());
        let Some(doc_id) = next else {
            return Ok(());
        };
        for reaction in read_doc_dom(vm, doc_id, |state| state.dom.take_reactions())? {
            match reaction {
                DomReaction::Added(node) => connect(vm, doc_id, node)?,
                DomReaction::Removed(node) => disconnect(vm, doc_id, node)?,
                DomReaction::Attribute {
                    node,
                    name,
                    old,
                    new,
                } => attribute_changed(vm, doc_id, node, &name, old.as_deref(), new.as_deref())?,
            }
        }
    }
    Ok(())
}

/// Return the elements at `node` and below it that can be custom, with their custom names.
fn customs_in(
    vm: &Vm,
    doc_id: Option<u32>,
    (slot, generation): NodeId,
) -> EcmaResult<Vec<(ElementHandle, String)>> {
    read_doc_dom(vm, doc_id, |state| {
        if state.dom.get_checked(slot, generation).is_none() {
            return Vec::new();
        }
        collect_matching_elements(&state.dom, slot, doc_id, None, None)
    })
}

fn definition_of<'a>(vm: &'a Vm, handle: &ElementHandle, name: &str) -> Option<&'a Definition> {
    let registry = get_vm_data::<CustomElementRegistry>(vm)?;
    registry.definitions.get(&(handle.doc_id, name.to_owned()))
}

fn is_connected(vm: &Vm, handle: &ElementHandle) -> bool {
    let check = |dom: &SlabDom| {
        dom.get_checked(handle.slot, handle.generation).is_some() && dom.is_in_document(handle.slot)
    };
    read_doc_dom(vm, handle.doc_id, |state| check(&state.dom)).unwrap_or(false)
}

/// Upgrade and connect the custom elements of a node that came into the document.
fn connect(vm: &mut Vm, doc_id: Option<u32>, node: NodeId) -> EcmaResult<()> {
    for (handle, name) in customs_in(vm, doc_id, node)? {
        let Some(ctor) = definition_of(vm, &handle, &name).map(|definition| definition.ctor) else {
            continue;
        };
        if !is_connected(vm, &handle) {
            continue;
        }
        let key = (handle.doc_id, handle.slot, handle.generation);
        let is_upgraded = get_vm_data::<CustomElementRegistry>(vm)
            .is_some_and(|registry| registry.upgraded.contains_key(&key));
        if is_upgraded {
            update_connection(vm, &handle)?;
        } else {
            upgrade_element_handle(vm, handle, ctor)?;
        }
    }
    Ok(())
}

/// Disconnect the custom elements of a node that left its parent.
fn disconnect(vm: &mut Vm, doc_id: Option<u32>, node: NodeId) -> EcmaResult<()> {
    for (handle, _) in customs_in(vm, doc_id, node)? {
        set_connection(vm, &handle, false)?;
        // The same change can put the element back somewhere else.
        update_connection(vm, &handle)?;
    }
    Ok(())
}

/// Call `connectedCallback` when `handle` is in the document and does not know it.
pub(super) fn update_connection(vm: &mut Vm, handle: &ElementHandle) -> EcmaResult<()> {
    if is_connected(vm, handle) {
        set_connection(vm, handle, true)?;
    }
    Ok(())
}

fn set_connection(vm: &mut Vm, handle: &ElementHandle, is_connected: bool) -> EcmaResult<()> {
    let key = (handle.doc_id, handle.slot, handle.generation);
    let Some(state) = get_vm_data_mut::<CustomElementRegistry>(vm)
        .and_then(|registry| registry.upgraded.get_mut(&key))
    else {
        return Ok(());
    };
    if state.is_failed || state.is_connected == is_connected {
        return Ok(());
    }
    state.is_connected = is_connected;
    let name = state.name.clone();
    let callback = definition_of(vm, handle, &name).and_then(|definition| {
        if is_connected {
            definition.connected
        } else {
            definition.disconnected
        }
    });
    match callback {
        Some(callback) => call(vm, handle, callback, &[]),
        None => Ok(()),
    }
}

fn attribute_changed(
    vm: &mut Vm,
    doc_id: Option<u32>,
    (slot, generation): NodeId,
    name: &str,
    old: Option<&str>,
    new: Option<&str>,
) -> EcmaResult<()> {
    let handle = ElementHandle {
        slot,
        generation,
        doc_id,
    };
    let key = (doc_id, slot, generation);
    let Some(custom_name) = get_vm_data::<CustomElementRegistry>(vm)
        .and_then(|registry| registry.upgraded.get(&key))
        .map(|state| state.name.clone())
    else {
        return Ok(());
    };
    let Some(callback) = definition_of(vm, &handle, &custom_name)
        .filter(|definition| definition.observed.iter().any(|known| known == name))
        .and_then(|definition| definition.attribute_changed)
    else {
        return Ok(());
    };
    let mark = save_gc_roots(vm);
    let mut args = [js_null(); 4];
    let texts = [Some(name), old, new];
    let result = (|| {
        for (arg, text) in args.iter_mut().zip(texts) {
            if let Some(text) = text {
                *arg = js_str(vm, text)?;
                push_gc_root(vm, *arg);
            }
        }
        call(vm, &handle, callback, &args)
    })();
    restore_gc_roots(vm, mark);
    result
}

/// Tell a new custom element about the attributes `attributes` that it observes.
pub(super) fn report_first_attributes(
    vm: &mut Vm,
    handle: &ElementHandle,
    attributes: &[(String, String)],
) -> EcmaResult<()> {
    let node = (handle.slot, handle.generation);
    for (name, value) in attributes {
        attribute_changed(vm, handle.doc_id, node, name, None, Some(value))?;
    }
    Ok(())
}

fn call(
    vm: &mut Vm,
    handle: &ElementHandle,
    callback: JsValue,
    args: &[JsValue],
) -> EcmaResult<()> {
    let element = make_element_object(handle.clone(), vm)?;
    call_in_realm(
        vm,
        handle.doc_id,
        callback,
        JsValue::from_handle(element),
        args,
    )
}

/// Mark `handle` as a custom element with the name `name`.
pub(super) fn mark_custom(
    vm: &mut Vm,
    handle: &ElementHandle,
    name: String,
    is_failed: bool,
) -> EcmaResult<()> {
    let key = (handle.doc_id, handle.slot, handle.generation);
    if let Some(registry) = get_vm_data_mut::<CustomElementRegistry>(vm) {
        let state = registry.upgraded.entry(key).or_default();
        state.name = name;
        state.is_failed = is_failed;
    }
    if is_failed {
        return Ok(());
    }
    with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .add_custom_element((handle.slot, handle.generation));
    })
}
