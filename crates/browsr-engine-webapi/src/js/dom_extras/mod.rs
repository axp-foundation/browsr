//! Additional standard DOM and Window APIs (`matchMedia`, `getComputedStyle`,
//! `className`, `innerHTML`, `style`, `append`, `removeChild`, `firstChild`,
//! `createElementNS`, `setAttributeNS`, `documentElement`, layout metrics, and
//! `console` methods).

mod attributes;
mod child_nodes;
mod computed_style;
mod computed_style_ext;
mod computed_style_layout;
mod computed_style_logical;
mod computed_style_pseudo;
mod computed_style_serialize;
mod dataset;
mod element;
mod inline_script;
mod into_view;
mod media_query;
mod node_editable;
mod node_ops;
mod node_position;
mod node_std;
mod outer_html;
mod scroll;
mod scroll_bounds;
mod std_members;
mod style;
mod style_canon;
mod style_shorthands;
mod traversal;
mod typed_om;
mod window;

pub(crate) use child_nodes::el_get_child_nodes;
pub(crate) use computed_style::invalidate_computed_style_cache;
pub(crate) use computed_style_serialize::computed_property;
pub(crate) use dataset::evict_doc_dataset_proxies;
pub(crate) use element::build_dom_rect_list;
pub(crate) use element::{
    attach_extra_element_apis, attach_extra_node_apis, element_append, element_remove_child,
};
pub(crate) use inline_script::{
    evict_doc_inline_scripts, mark_inline_script_executed, maybe_exec_inline_script,
    notify_slotchange,
};
pub(crate) use into_view::show_element;
pub use media_query::media_env_for_doc;
#[cfg(test)]
pub(crate) use media_query::set_viewport_media;
pub(crate) use media_query::{
    active_viewport_size, current_media_env, evict_doc_media_queries, notify_media_query_changes,
    sync_active_viewport_globals,
};
pub(crate) use node_ops::{
    document_create_document, document_create_document_type, document_create_html_document,
    document_get_elements_by_class_name, document_get_elements_by_name,
    document_get_elements_by_tag_name, document_get_head, el_compare_document_position,
    element_get_content_editable, element_is_content_editable, element_set_content_editable,
    node_normalize,
};
pub(crate) use node_std::{
    DocMetadata, ElementNsKind, build_dom_rect_obj, inferred_element_ns, inferred_element_ns_kind,
    install_std_node_protos, validate_document_child_insert,
};
pub(crate) use std_members::{
    construct_js, form_associated_value, install_std_members_apis, make_toggle_event,
};
pub(crate) use style::{camel_to_kebab, evict_doc_style_proxies, set_style_prop};
pub(crate) use style_shorthands::canonicalize_decimal_token;
pub(crate) use traversal::{el_query_selector, el_query_selector_all, el_replace_child};
pub(crate) use typed_om::element_computed_style_map;
pub(crate) use window::{
    document_close, document_create_element_ns, document_element_from_point,
    document_get_document_element, document_get_title, document_open, document_set_title,
    document_write, document_writeln, install_console_extras, install_window_extras,
    is_valid_element_local_name, is_valid_xml_name, node_has_child_nodes, sync_scroll_globals,
};
