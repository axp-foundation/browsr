//! Embedded pure-Rust JavaScript runtime (`ecmar`) with bounded DOM bridge.

pub(crate) mod activation;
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
pub(crate) mod canvas_bridge;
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
mod cssom_sheet;
mod data_url;
mod doc_layout_build;
pub(crate) mod doc_layout_cache;
mod doc_layout_fonts;
pub(crate) mod doc_layout_runtime;
mod doc_layout_verify;
mod dom_bridge;
mod dom_bridge_cookie;
pub(crate) mod dom_bridge_doc;
mod dom_bridge_doc_create;
mod dom_bridge_install;
mod dom_bridge_query;
mod dom_bridge_wrappers;
mod dom_constructors;
mod dom_exception;
mod dom_extras;
mod dom_html_insert;
pub(crate) mod dom_index;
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
mod ecmar_rt;
mod ecmar_rt_iter;
mod ecmar_tree_group;
mod ecmar_tree_group_store;
pub(crate) mod element;
mod element_match;
mod element_proto;
mod element_select;
mod error;
mod event_ctors;
mod event_legacy;
mod events;
mod events_dispatch;
mod events_plain;
mod fetch_api;
mod fetch_form_data;
mod fetch_response;
pub(crate) mod focus_forms;
mod form_proxy;
#[cfg(test)]
mod frame_promise_tests;
pub(crate) mod frame_tree;
pub(crate) mod gc_roots;
mod history;
pub(crate) mod hit_style_bridge;
mod host_layout_queries;
mod html_serialize;
pub(crate) mod http_cache;
mod idl_core_ctors;
mod idl_ctor_apply;
mod idl_ctor_meta;
mod idl_event_ctors;
mod iframe;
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
pub(crate) mod layout_bridge;
pub(crate) mod layout_queries_bridge;
mod live_collections;
pub(crate) mod location;
mod media_api;
mod media_clock;
mod media_mse;
mod media_playback;
#[cfg(test)]
mod media_playback_tests;
mod media_probe;
mod media_ranges;
mod media_state;
mod module_async;
mod module_imports;
mod modules;
mod mouse_position;
mod mutation_observer;
mod observer;
mod observer_proto;
pub(crate) mod page_scroll;
pub(crate) mod paint_bridge;
mod performance;
mod post_message;
mod range_rects;
mod realm;
pub(crate) mod realm_document;
mod realm_ops;
mod realm_turn;
pub(crate) mod realtime;
pub(crate) mod referrer;
pub(crate) mod related_window;
pub(crate) mod remote_location;
pub(crate) mod remote_window;
#[cfg(feature = "site-replay")]
pub(crate) mod replay_env;
mod resize_observer;
pub(crate) mod rich_edit;
mod runtime;
mod select_proxy;
mod shadow;
mod stop_timer;
pub(crate) mod storage_engine;
mod streams;
pub(crate) mod top_layer;
mod uncaught;
pub(crate) mod url_pattern;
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
pub(crate) mod webgl2;
mod webgl2_commands;
mod webgl2_raster;
mod webrtc;
mod webrtc_dc;
mod webrtc_sdp;
mod webrtc_tracks;
mod webtransport;
pub(crate) mod window_events;
pub(crate) mod window_named_index;
pub(crate) mod window_open;
pub(crate) mod window_proxy;
mod worker;
mod xhr;
mod xhr_pending;
mod xhr_response;
mod xhr_upload;
mod xpath;

pub(crate) use actor::{JsRealmActor, TurnState};
pub(crate) use agent_messages::CrossAgentMessage;
pub(crate) use autoplay::monotonic_now_ms;
pub use autoplay::{
    AutoplayDecision, AutoplayState, MAX_BLOCKED_NOTICES, USER_ACTIVATION_WINDOW_MS,
    evaluate_autoplay, has_transient_user_activation,
};

pub use backend::{FarblingSeed, JsFetchResponse, JsLimits, JsRunOutcome, RafMode, WatchdogTimer};
pub(crate) use data_url::{decode_data_url, decode_data_url_script};
pub(crate) use doc_layout_cache::{LayoutResources, SharedLayoutSnapshot};
pub(crate) use dom_bridge::FetchCacheMap;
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
pub(crate) use iframe::{ChildFrameDoc, parse_iframe_sandbox_flags, sandbox_blocks_files};
pub(crate) use inline_handlers::has_inline_handler;
pub use isolated_world::{IsolatedWorldOutcome, execute_isolated_content_scripts};
pub(crate) use media_playback::child_needs_media_realm;
pub(crate) use media_state::{MediaShowRequest, MediaTurnOutput, VideoBoxUpdate};
pub(crate) use module_imports::{parse_dynamic_module_imports, parse_static_module_imports};
#[cfg(test)]
pub(crate) use modules::ImportMapModuleLoader;
pub use modules::{
    ImportMap, MAX_MODULES, MapModuleFetcher, ModuleFetchResponse, ModuleFetcher,
    same_origin_or_cors,
};
#[cfg(feature = "bench-cpu-clock")]
pub use performance::{register_cpu_clock_hook, set_performance_cpu_clock_enabled};
pub use realm::FrameJsRealm;
#[cfg(feature = "site-replay")]
pub use replay_env::set_replay_env;
pub(crate) use runtime::collect_script_items;
#[cfg(test)]
pub(crate) use runtime::eval_script_on_dom_with_fetch;
#[allow(unused_imports)]
pub(crate) use runtime::execute_document_scripts_with_partial;
pub use runtime::{execute_document_scripts, execute_document_scripts_with_modules};
pub(crate) use web_apis::{needs_script_realm, parse_selector_cached};
pub use web_modern::MAX_GEOLOCATION_WATCHES;
pub(crate) use web_std::SerializedValue;
