//! Embedded pure-Rust JavaScript runtime (`ecmar`) with bounded DOM bridge.

pub mod activation;
mod actor;
mod actor_cmds;
mod actor_epoch;
mod actor_events;
mod actor_ops;
mod agent_messages;
mod anchor_url;
mod animations;
mod autoplay;
mod backend;
mod blob;
mod buffer_source;
pub mod canvas_bridge;
pub(crate) mod child_realm;
#[cfg(test)]
mod child_realm_tests;
mod class_list;
mod class_list_proxy;
mod cross_origin;
mod crypto;
mod css_api;
#[cfg(test)]
mod css_cascade_tests;
mod cssom_at_rules;
mod cssom_font_feature_values;
mod cssom_fonts;
mod cssom_hit;
mod cssom_keyframes;
mod cssom_media_list;
mod cssom_nested_helpers;
mod cssom_owner_sheet;
mod cssom_pseudo;
mod cssom_rule_style;
mod cssom_rule_types;
mod cssom_rules;
mod cssom_rules_fmt;
#[cfg(test)]
mod cssom_rules_tests;
pub mod cssom_sheet;
mod data_url;
pub mod doc_layout_runtime;
pub mod dom_bridge;
mod dom_bridge_cookie;
pub mod dom_bridge_doc;
mod dom_bridge_doc_create;
mod dom_bridge_install;
mod dom_bridge_query;
mod dom_bridge_wrappers;
mod dom_constructors;
mod dom_exception;
pub mod dom_extras;
mod dom_html_insert;
pub mod dom_index;
mod dom_index_sync;
mod dom_insert;
mod dom_insert_helpers;
mod dom_node_budget;
mod dom_parser;
mod dom_ranges;
mod dom_tree_walk;
mod ecmar_backend;
mod ecmar_cache;
mod ecmar_dom;
pub mod ecmar_rt;
mod ecmar_rt_iter;
mod ecmar_tree_group;
mod ecmar_tree_group_store;
pub mod element;
mod element_match;
mod element_proto;
mod element_select;
mod error;
mod event_ctors;
mod event_legacy;
mod events;
mod events_dispatch;
mod events_plain;
#[cfg(test)]
mod events_plain_tests;
mod fetch_api;
mod fetch_form_data;
mod fetch_response;
pub mod focus_forms;
mod form_proxy;
#[cfg(test)]
mod frame_promise_tests;
pub mod frame_tree;
pub(crate) mod gc_roots;
mod history;
pub mod hit_style_bridge;
mod host_layout_queries;
mod html_serialize;
pub mod http_cache;
mod idl_core_ctors;
mod idl_ctor_apply;
mod idl_ctor_meta;
mod idl_event_ctors;
pub mod iframe;
pub(crate) mod iframe_globals;
#[cfg(debug_assertions)]
pub(crate) mod iframe_leak_check;
mod iframe_lifecycle;
mod iframe_src;
mod iframe_store;
mod indexed_db;
mod inline_handlers;
mod internal_roots;
mod isolated_world;
pub mod layout_bridge;
pub mod layout_queries_bridge;
mod listener_store;
mod live_collections;
pub mod location;
mod media_api;
mod media_clock;
mod media_frame_callbacks;
mod media_playback;
#[cfg(test)]
mod media_playback_tests;
mod media_plays;
mod media_ranges;
mod media_sound;
mod media_source;
mod media_state;
mod media_stream_clock;
mod media_types;
mod module_async;
mod module_imports;
mod modules;
mod mouse_position;
mod mutation_observer;
mod observer;
mod observer_proto;
pub mod page_scroll;
pub mod paint_bridge;
mod performance;
mod post_message;
mod range_rects;
mod realm;
pub(crate) mod realm_document;
mod realm_ops;
mod realm_turn;
pub mod realtime;
pub mod referrer;
pub(crate) mod related_window;
pub(crate) mod remote_location;
pub(crate) mod remote_window;
#[cfg(feature = "site-replay")]
pub(crate) mod replay_env;
mod resize_observer;
pub mod rich_edit;
mod runtime;
mod select_proxy;
mod shadow;
mod stop_timer;
pub mod storage_engine;
mod streams;
pub mod top_layer;
mod uncaught;
pub mod url_pattern;
pub(crate) mod viewport_events;
mod wasm;
mod web_apis;
mod web_modern;
mod web_std;
mod web_storage;
mod web_xr;
mod webaudio;
mod webaudio_dsp;
mod webaudio_nodes;
pub mod webgl2;
mod webgl2_commands;
mod webgl2_raster;
mod webrtc;
mod webrtc_dc;
mod webrtc_sdp;
mod webrtc_tracks;
mod webtransport;
pub(crate) mod window_events;
pub mod window_named_index;
pub(crate) mod window_open;
pub(crate) mod window_proxy;
mod worker;
mod xhr;
mod xhr_pending;
mod xhr_response;
mod xhr_upload;
mod xpath;

pub use actor::{JsRealmActor, TurnState};
pub use agent_messages::CrossAgentMessage;
pub use autoplay::monotonic_now_ms;
pub use autoplay::{
    AutoplayDecision, AutoplayState, MAX_BLOCKED_NOTICES, USER_ACTIVATION_WINDOW_MS,
    evaluate_autoplay, has_transient_user_activation,
};

pub use backend::{FarblingSeed, JsFetchResponse, JsLimits, JsRunOutcome, RafMode, WatchdogTimer};
pub use data_url::{decode_data_url, decode_data_url_script};
pub use doc_layout_runtime::{LayoutResources, SharedLayoutSnapshot};
pub use dom_bridge::FetchCacheMap;
pub use dom_bridge::JsPendingFetch;
pub use ecmar_backend::{EcmarEvalReport, JsEngineKind, eval_with_ecmar};
pub use ecmar_dom::{
    EcmarDomOutcome, MAX_DOM_MUTATIONS, MAX_TEXT_BYTES, execute_dom_script_with_ecmar,
};
pub use error::WebApiError;
pub use host_layout_queries::{
    ClientMetricsDto, ComputedStyleSummary, HostLayoutQueries, LayoutRect, OffsetMetricsDto,
    ScrollMetricsDto,
};
pub use http_cache::FetchCacheMode;
pub use iframe::{ChildFrameDoc, parse_iframe_sandbox_flags, sandbox_blocks_files};
pub use inline_handlers::has_inline_handler;
pub use isolated_world::{IsolatedWorldOutcome, execute_isolated_content_scripts};
pub use media_playback::child_needs_media_realm;
pub use media_state::{MediaShowRequest, MediaTurnOutput, VideoBoxUpdate};
pub use module_imports::{parse_dynamic_module_imports, parse_static_module_imports};
pub use modules::ImportMapModuleLoader;
pub use modules::{
    ImportMap, MAX_MODULES, MapModuleFetcher, ModuleFetchResponse, ModuleFetcher,
    same_origin_or_cors,
};
#[cfg(feature = "bench-cpu-clock")]
pub use performance::{register_cpu_clock_hook, set_performance_cpu_clock_enabled};
pub use realm::FrameJsRealm;
#[cfg(feature = "site-replay")]
pub use replay_env::set_replay_env;
pub use runtime::collect_script_items;
#[cfg(test)]
pub(crate) use runtime::eval_script_on_dom_with_fetch;
#[allow(unused_imports)]
pub use runtime::execute_document_scripts_with_partial;
pub use runtime::{execute_document_scripts, execute_document_scripts_with_modules};
pub mod selection_bridge;
pub use web_apis::{needs_script_realm, parse_selector_cached};
pub use web_modern::MAX_GEOLOCATION_WATCHES;
pub use web_std::SerializedValue;
