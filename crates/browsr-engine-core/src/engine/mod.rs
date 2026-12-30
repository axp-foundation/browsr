//! `CoreRenderer` state machine and framed IPC `serve_loop`.

mod actions;
mod actions_form;
mod agent_nested;
mod agent_pool;
mod agent_ports;
mod agent_routing;
mod agent_routing_dispatch;
mod animation_frame;
#[cfg(test)]
mod animation_tests;
#[cfg(test)]
mod attention_tests;
mod autofocus;
mod bench;
mod bench_agent_tick;
mod bench_scripts;
mod bench_subresources;
mod bench_subresources_dynamic;
mod caret_blink;
mod child_frames;
#[cfg(test)]
mod clipboard_tests;
mod cosmetic;
mod devtools;
#[cfg(test)]
mod dialog_tests;
mod doc_layout_build;
pub(crate) mod doc_layout_cache;
mod doc_layout_fonts;
mod doc_layout_verify;
pub(crate) mod dom_hooks;
mod drag_scroll;
mod ecmar_runner;
#[cfg(test)]
mod editor_tests;
#[cfg(test)]
mod element_scroll_tests;
#[cfg(test)]
mod embedded_paint_tests;
mod fetch_hints;
mod fetch_turn;
mod field_view;
mod find_in_page;
mod frame_font;
mod frame_navigation;
mod frame_state;
mod frame_state_scripts;
mod history_steps;
#[cfg(test)]
mod history_steps_tests;
mod hit_style_impl;
mod hit_test_3d;
mod iframe_ingest;
#[cfg(test)]
mod iframe_input_tests;
mod iframe_paint;
mod ime;
mod input;
mod input_buttons;
mod input_context;
mod input_edit;
mod input_helpers;
mod input_scroll;
mod inspect;
#[cfg(test)]
mod inspect_tests;
#[cfg(test)]
mod intersection_tests;
#[cfg(test)]
mod invalidation_tests;
mod ipc_loop;
mod layout_bridge_impl;
mod layout_queries_impl;
mod load_event;
#[cfg(test)]
mod load_event_tests;
mod local_storage;
mod media_frames;
#[cfg(test)]
mod media_routing_tests;
mod menu_target;
#[cfg(test)]
mod mouse_button_tests;
mod navigation;
mod oopif_grandchild;
mod oopif_routing;
mod oopif_wire;
mod page_attention;
mod page_cursor;
mod page_files;
#[cfg(test)]
mod page_scroll_tests;
mod page_select;
mod paint_bridge_impl;
mod pipeline_state;
#[cfg(test)]
mod plan19_async_modules_tests;
mod pointed_at;
mod port_table;
mod primary_selection;
mod related_windows;
mod renderer;
mod renderer_init;
mod renderer_ops;
mod repl;
mod request_referrer;
#[cfg(test)]
mod resize_observer_tests;
mod reveal;
#[cfg(test)]
mod reveal_tests;
#[cfg(test)]
mod save_link_tests;
#[cfg(test)]
mod script_layout_tests;
mod script_manifest;
mod scroll_bar_input;
mod selection_bridge_impl;
mod srcset;
#[cfg(test)]
mod sticky_tests;
mod subresource_fonts;
mod subresource_hints;
mod subresource_ingest;
mod subresource_ingest_doc;
mod subresource_ingest_helpers;
mod tab_order;
#[cfg(test)]
mod tab_order_tests;
#[cfg(test)]
mod task_microtask_order_tests;
mod text_edit;
mod user_state;
#[cfg(test)]
mod user_state_tests;
mod viewport;
#[cfg(test)]
mod viewport_tests;
#[cfg(feature = "site-replay")]
mod visible_boxes;
#[cfg(test)]
mod webapi_bridge_tests;

pub use crate::frame_tree::{EngineFrameTree, FrameTreeNode, FrameTreeSnapshot};
#[allow(unused_imports)]
pub(crate) use agent_pool::{
    AgentKey, AgentPool, CrossAgentMessage, HostedAgentDoc, MAX_AGENTS_PER_PAGE, OriginAgent,
};
pub use find_in_page::FindInPageResult;
#[allow(unused_imports)]
pub(crate) use frame_font::{
    resolve_system_fallback_for_char, resolve_system_fallback_with_id_for_char,
};
pub use ime::ImeTraceEvent;
pub use layout_bridge_impl::CoordinatorLayoutQueries;
#[allow(unused_imports)]
pub(crate) use port_table::{MessagePortTable, PortEntry, PortOwner};
pub use renderer::CoreRenderer;
pub use repl::{ConsoleEvalResult, MAX_REPL_EXPR_BYTES, MAX_REPL_RESULT_BYTES};
