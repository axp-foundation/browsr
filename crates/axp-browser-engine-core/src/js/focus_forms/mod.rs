//! Section 5 DOM Core helpers, Focus Manager, Forms, Media Elements, Windows, and Scheduling.

mod animate;
mod animate_effect;
mod animate_interp;
mod animate_transitions;
mod aria_reflect;
mod attention;
mod clipboard;
mod dialogs;
mod dom_tools;
mod editing;
mod focus;
mod forms;
mod geometry_events;
mod html_forms;
mod html_tables;
mod image_data;
mod input_selection;
mod interaction;
mod intersection;
mod intersection_geometry;
mod node_iterator;
mod range_live;
mod range_ops;
mod range_spec;
mod range_static;
mod reflect_attrs;
#[cfg(test)]
mod reflect_attrs_tests;
mod reflect_parse;
mod reflect_table;
mod reset;
mod selection;
mod validity;
mod window_env;

pub(crate) use animate::element_animate;
pub(crate) use animate_transitions::{document_get_animations, element_get_animations};
pub(crate) use attention::{
    document_has_focus, focus_document, note_first_attention, run_attention_steps,
};
pub(crate) use clipboard::{ClipboardKind, copy_by_key, offer_paste};
pub(crate) use dialogs::{MAX_DIALOG_EVENTS, drain_vm_dialogs};
pub(crate) use dom_tools::{document_create_tree_walker, set_tree_walker_proto};
pub(crate) use editing::{
    document_exec_command, document_query_command_enabled, document_query_command_supported,
};
#[cfg(test)]
pub(crate) use focus::focus_active_iframe_count;
pub(crate) use focus::{
    FocusCause, FocusChange, active_element_for_doc, blur_document, commit_user_edit,
    evict_doc_focus, evict_doc_selection, focus_element, note_user_edit, shadow_get_active_element,
    show_focused, start_with_focus, take_focus_change,
};
#[cfg(test)]
pub(crate) use forms::form_control_state_counts;
pub(crate) use forms::{
    evict_doc_form_control_state, evict_template_fragment_keys, template_content_slot,
    template_owner_slot,
};
pub(crate) use html_forms::{
    collect_form_named_elements, collect_listed_form_controls, find_form_owner_slot,
    install_document_named_access, is_form_named_element,
};
pub(crate) use image_data::lookup_image_rgba_for_element;
pub(crate) use input_selection::{
    get_input_selection, is_text_control_slot, node_value_string, set_input_selection, utf16_len,
    utf16_to_byte,
};
pub(crate) use interaction::{
    doc_caret_position_from_point, doc_caret_range_from_point, doc_exit_fullscreen,
    doc_get_fullscreen_element, fire_visual_viewport_resize,
};
pub(crate) use intersection::run_intersection_steps;
pub(crate) use node_iterator::document_create_node_iterator;
pub(crate) use range_live::{
    SplitTextInfo, has_live_ranges, notify_ranges_insert, notify_ranges_remove,
    notify_ranges_remove_children, notify_ranges_remove_from_current_parent,
    notify_ranges_replace_data, notify_ranges_split_text, register_live_range,
};
pub(crate) use range_ops::{
    install_range_constants, range_clone_contents, range_clone_range, range_collapse,
    range_compare_boundary_points, range_delete_contents, range_extract_contents,
    range_insert_node, range_to_string,
};
pub(crate) use range_spec::{
    range_compare_point, range_detach, range_intersects_node, range_is_point_in_range,
    range_select_node_contents_spec, range_select_node_spec, range_set_end_after,
    range_set_end_before, range_set_end_spec, range_set_start_after, range_set_start_before,
    range_set_start_spec, range_surround_contents, resolve_node_handle,
};
pub(crate) use range_static::{
    install_abstract_range_proto, new_static_range, static_range_ctor, store_static_range_proto,
};
pub(crate) use reflect_attrs::{
    mark_script_force_async, radio_group, read_dirty_selected, resolve_url_attr, set_checkedness,
    set_dirty_selected,
};
pub(crate) use reset::form_reset;
pub(crate) use selection::{
    active_selection_range, publish_selection, report_selection_change, select_by_user,
    select_document_selection, set_selection_range,
};
pub(crate) use validity::form_is_valid;
pub(crate) use window_env::{cancel_doc_idle_callbacks, install_section5_apis, new_data_transfer};
