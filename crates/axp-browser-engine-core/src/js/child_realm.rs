//! Script realm of each child document in this agent.

use ecmar::{EcmaResult, Handle, JsValue, RealmId, Vm};

use crate::js::dom_bridge::with_bridge;
use crate::js::iframe::{child_window_store, child_window_store_mut, get_or_create_child_window};
use crate::js::realm_document::{RealmDocument, detach_realm_document, set_realm_document};

const MAX_OWNER_CHAIN: usize = 64;

/// Return the realm that owns the objects of `doc_id`, or `None` when it has no realm.
///
/// A document without a window (`createHTMLDocument`, `DOMParser`) uses the realm of its creator.
fn realm_for_doc(vm: &Vm, doc_id: Option<u32>) -> Option<RealmId> {
    let mut current = doc_id;
    for _ in 0..MAX_OWNER_CHAIN {
        let Some(id) = current else {
            return Some(RealmId::ROOT);
        };
        let store = child_window_store(vm)?;
        if let Some((_, realm)) = store.realms.get(&id) {
            return Some(*realm);
        }
        current = *store.synthetic_doc_owners.get(&id)?;
    }
    None
}

/// Return the realm of `doc_id` and create its window when the document has none yet.
pub(crate) fn ensure_doc_realm(vm: &mut Vm, doc_id: Option<u32>) -> Option<RealmId> {
    if let Some(realm) = realm_for_doc(vm, doc_id) {
        return Some(realm);
    }
    let id = doc_id?;
    let generation = with_bridge(vm, |s| s.child_frames.get(&id).map(|c| c.generation)).ok()??;
    get_or_create_child_window(vm, id, generation).ok()?;
    realm_for_doc(vm, doc_id)
}

/// Run `f` in the realm of `doc_id`. Without such a realm, `f` runs in the current realm.
pub(crate) fn with_doc_realm<T>(
    vm: &mut Vm,
    doc_id: Option<u32>,
    f: impl FnOnce(&mut Vm) -> EcmaResult<T>,
) -> EcmaResult<T> {
    match ensure_doc_realm(vm, doc_id) {
        Some(realm) if realm != vm.current_realm() => vm.with_retained_realm(realm, f),
        _ => f(vm),
    }
}

/// Return `true` when `doc_id` was created by script and has no browsing context.
pub(crate) fn is_windowless_doc(vm: &Vm, doc_id: u32) -> bool {
    child_window_store(vm).is_some_and(|s| s.synthetic_doc_owners.contains_key(&doc_id))
}

/// Create the realm of child document `(doc_id, generation)` and run `build` in it.
pub(crate) fn create_child_realm(
    vm: &mut Vm,
    doc_id: u32,
    generation: u32,
    build: impl FnOnce(&mut Vm) -> EcmaResult<Handle>,
) -> EcmaResult<Handle> {
    let realm = vm.create_realm()?;
    set_realm_document(vm, realm, RealmDocument::Child(doc_id));
    if let Some(store) = child_window_store_mut(vm) {
        store.realms.insert(doc_id, (generation, realm));
    }
    let built = vm.with_realm(realm, build);
    if built.is_err() {
        retire_child_realm(vm, doc_id);
    }
    built
}

/// Mark the document of `doc_id` as removed or replaced, while its origin is still known.
pub(crate) fn detach_child_document(vm: &mut Vm, doc_id: u32) {
    let realm = child_window_store(vm).and_then(|s| s.realms.get(&doc_id).map(|(_, r)| *r));
    if let Some(realm) = realm {
        detach_realm_document(vm, realm);
    }
}

/// Forget the window, document and realm of `doc_id`. Returns its window and realm.
///
/// Script that is already running and functions that other documents hold keep working in the
/// retired realm.
pub(crate) fn retire_child_realm(vm: &mut Vm, doc_id: u32) -> Option<(Handle, RealmId)> {
    detach_child_document(vm, doc_id);
    let store = child_window_store_mut(vm)?;
    let window = store.windows.remove(&doc_id).map(|(_, h)| h);
    store.documents.remove(&doc_id);
    let (_, realm) = store.realms.remove(&doc_id)?;
    store.retired_realms.push(realm);
    Some((window?, realm))
}

/// Let the VM reclaim the realms of closed documents. Call it between turns, outside of script.
pub(crate) fn drop_retired_realms(vm: &mut Vm) {
    let has_retired = child_window_store(vm).is_some_and(|s| !s.retired_realms.is_empty());
    if !has_retired {
        return;
    }
    let retired = child_window_store_mut(vm)
        .map(|s| std::mem::take(&mut s.retired_realms))
        .unwrap_or_default();
    for realm in retired {
        let _ = vm.drop_realm(realm);
    }
}

/// Run `f` in the realm of every child document that has a window.
pub(crate) fn for_each_child_realm(vm: &mut Vm, mut f: impl FnMut(&mut Vm)) {
    let realms: Vec<RealmId> = child_window_store(vm)
        .map(|s| s.realms.values().map(|(_, r)| *r).collect())
        .unwrap_or_default();
    for realm in realms {
        let _ = vm.with_realm(realm, |vm| {
            f(vm);
            Ok(())
        });
    }
}

/// Return the `Document` object of the main document.
pub(crate) fn main_document(vm: &Vm) -> JsValue {
    crate::js::ecmar_rt::get_vm_data::<crate::js::dom_bridge_doc::MainDocumentHandle>(vm)
        .map_or_else(JsValue::null, |main| JsValue::from_handle(main.0))
}
