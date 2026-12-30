//! DOM constructor stubs, custom elements registry, and `document`/`window` lifecycle events.

mod audio_ctor;
mod ctor_table;
mod html_protos;
mod interface_protos;
mod interfaces;
mod lifecycle;
mod option_ctor;
mod reactions;
#[cfg(test)]
mod reactions_tests;
mod registry;
mod types;

pub(crate) use html_protos::{
    HtmlProtoId, SvgProtoId, html_ctor_name_for_tag, html_proto_for_ctor, html_proto_for_id,
    html_proto_for_tag, html_proto_id_for_tag, svg_proto_for_id, svg_proto_id_for_tag,
};
pub(crate) use interface_protos::dom_interface_protos;

pub(crate) use interfaces::{
    char_data_after, char_data_before, char_data_replace_with, node_prepend,
};
pub(crate) use lifecycle::{
    advance_readiness, begin_document_load, dispatch_dom_content_loaded,
    document_add_event_listener, document_dispatch_event, document_get_ready_state,
    document_readiness, document_remove_event_listener, fire_at_document, fire_pending_lifecycle,
    main_document_still_loads,
};
pub(crate) use reactions::{finish_reactions, has_waiting_reactions, note_reactions, reacting};
pub(crate) use registry::{
    clear_doc_custom_elements, html_element_ctor, install_custom_elements_api,
    try_upgrade_custom_element, upgrade_custom_elements_in_subtree,
};
pub(crate) use types::{
    DOCUMENT_POSITION_CONSTANTS, NODE_TYPE_CONSTANTS, event_target_ctor, illegal_dom_ctor,
    install_dom_constructors,
};
