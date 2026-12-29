//! Functions that all observers share.

use ecmar::{HeapKind, JsValue, Vm};

pub(crate) use crate::js::dom_ranges::{
    document_create_document_fragment, document_create_range, document_create_tree_walker,
};
pub(crate) use crate::js::mutation_observer::{
    drain_mutation_observers, install_mutation_observer,
};
pub(crate) use crate::js::observer_proto::{
    element_get_children, element_get_first_element_child, element_get_id, element_get_parent_node,
    element_get_tag_name, element_set_id,
};
pub(crate) use crate::js::resize_observer::install_resize_observer;

pub(crate) fn is_callable(val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            h.kind(),
            HeapKind::Function | HeapKind::NativeFn | HeapKind::Proxy
        )
    })
}

/// Remove the observers of the document `doc_id` and of its elements.
pub(crate) fn remove_doc_observers(vm: &mut Vm, doc_id: impl Into<Option<u32>>) {
    let doc_id = doc_id.into();
    crate::js::mutation_observer::remove_doc_mutation_observers(vm, doc_id);
    crate::js::resize_observer::remove_doc_resize_observers(vm, doc_id);
}
