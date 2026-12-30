//! Which document each script realm belongs to, and activation of that document in the DOM bridge.

use std::collections::HashMap;

use ecmar::{EcmaResult, RealmId, Vm};

use crate::js::dom_bridge::DomBridgeState;
use crate::js::ecmar_rt::{get_vm_data, get_vm_data_mut, set_vm_data};
use crate::js::iframe::swap_active_doc;

/// `active_doc` value while script of a removed or replaced document runs.
pub(crate) const DETACHED_DOC_ID: u32 = u32::MAX;

/// Document that a realm's scripts belong to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RealmDocument {
    /// The current document of a child frame, by document id.
    Child(u32),
    /// A document whose frame is gone or shows another document.
    Detached {
        /// Serialized origin that the document had.
        origin: String,
        /// `true` when the document had a sandboxed opaque origin.
        opaque: bool,
    },
}

/// Documents of all child realms, keyed by realm slot.
#[derive(Default)]
struct RealmDocuments(HashMap<u32, (RealmId, RealmDocument)>);

/// Record that the scripts of `realm` belong to `document`.
pub(crate) fn set_realm_document(vm: &mut Vm, realm: RealmId, document: RealmDocument) {
    if get_vm_data::<RealmDocuments>(vm).is_none() {
        set_vm_data(vm, RealmDocuments::default());
    }
    if let Some(docs) = get_vm_data_mut::<RealmDocuments>(vm) {
        docs.0.insert(realm.index(), (realm, document));
    }
}

/// Mark the document of `realm` as removed or replaced. It keeps the origin that it has now.
pub(crate) fn detach_realm_document(vm: &mut Vm, realm: RealmId) {
    let doc_id = match get_vm_data::<RealmDocuments>(vm).and_then(|d| d.0.get(&realm.index())) {
        Some((id, RealmDocument::Child(doc_id))) if *id == realm => *doc_id,
        _ => return,
    };
    let (origin, opaque) = crate::js::dom_bridge::with_bridge(vm, |st| {
        if st.child_frames.contains_key(&doc_id) {
            let origin = st.document_origin_for(Some(doc_id));
            (origin, st.is_opaque_doc(Some(doc_id)))
        } else {
            ("null".to_owned(), true)
        }
    })
    .unwrap_or_else(|_| ("null".to_owned(), true));
    set_realm_document(vm, realm, RealmDocument::Detached { origin, opaque });
}

/// Make the document of `realm` the active document of `state`.
///
/// The realm that runs is the only authority on the active document. Native code of a realm
/// therefore always sees its own document, whichever realm called it.
pub(crate) fn activate_realm_document(vm: &Vm, realm: RealmId, state: &mut DomBridgeState) {
    let document = (realm != RealmId::ROOT)
        .then(|| get_vm_data::<RealmDocuments>(vm)?.0.get(&realm.index()))
        .flatten()
        .filter(|(id, _)| *id == realm)
        .map(|(_, document)| document);
    match document {
        None => {
            swap_active_doc(state, None);
        }
        Some(RealmDocument::Child(doc_id)) if state.child_frames.contains_key(doc_id) => {
            swap_active_doc(state, Some(*doc_id));
        }
        Some(RealmDocument::Child(_)) => activate_detached(state, "null", true),
        Some(RealmDocument::Detached { origin, opaque }) => {
            activate_detached(state, origin, *opaque);
        }
    }
}

fn activate_detached(state: &mut DomBridgeState, origin: &str, opaque: bool) {
    swap_active_doc(state, Some(DETACHED_DOC_ID));
    if state.detached_origin != origin {
        origin.clone_into(&mut state.detached_origin);
    }
    state.detached_opaque = opaque;
}

/// Borrow the bridge with the document of the calling script active.
///
/// Use it for origin checks, message sources and relative URLs. They depend on the caller and not
/// on the window that owns the native function.
pub(crate) fn with_caller_bridge<R>(
    vm: &Vm,
    f: impl FnOnce(&mut DomBridgeState) -> R,
) -> EcmaResult<R> {
    crate::js::dom_bridge::with_bridge_in_realm(vm, vm.caller_realm(), f)
}
