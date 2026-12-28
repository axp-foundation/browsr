//! What a script can read of a window in another tab that has its own origin.
//!
//! The host reports the address of such a window after each page load. The objects of the window
//! stay in its own process.

use ecmar::{EcmaResult, JsValue, Vm};
use url::Url;

use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{arg_str, js_null, js_str, js_undef};
use crate::js::realm_document::with_caller_bridge;
use crate::js::remote_window::{queue_cross_agent_navigation, queue_cross_agent_reload};
use crate::js::window_proxy::root_window_proxy;

/// Return whether `frame_id` is a window in another tab with the origin of the running script.
pub(crate) fn is_same_origin_window(vm: &Vm, frame_id: u64) -> EcmaResult<bool> {
    if !axp_browser_ipc::is_window_id(frame_id) {
        return Ok(false);
    }
    with_caller_bridge(vm, |st| {
        let origin = st.active_document_origin();
        origin != "null"
            && st
                .frame_tree
                .node(frame_id)
                .is_some_and(|node| node.origin == origin)
    })
}

/// Return `opener` of the window `frame_id`: this page when it opened the window.
pub(crate) fn opener_of(vm: &Vm, frame_id: u64) -> EcmaResult<JsValue> {
    let opened_here = with_bridge(vm, |st| st.frame_tree.is_opener_of(frame_id))?;
    Ok(if opened_here {
        root_window_proxy(vm)
    } else {
        js_null()
    })
}

/// Return the property `key` of a window with the same origin.
pub(crate) fn window_value(vm: &mut Vm, frame_id: u64, key: &str) -> EcmaResult<JsValue> {
    if key != "name" {
        return Ok(js_undef());
    }
    let name = with_bridge(vm, |st| st.frame_tree.name(frame_id).to_owned())?;
    js_str(vm, &name)
}

fn window_url(vm: &Vm, frame_id: u64) -> EcmaResult<Option<Url>> {
    with_bridge(vm, |st| {
        st.frame_tree
            .node(frame_id)
            .and_then(|node| Url::parse(&node.url).ok())
    })
}

/// Return `location[key]` of a window with the same origin.
pub(crate) fn location_value(vm: &mut Vm, frame_id: u64, key: &str) -> EcmaResult<JsValue> {
    let Some(url) = window_url(vm, frame_id)? else {
        return Ok(js_undef());
    };
    let text = match key {
        "href" => url.as_str().to_owned(),
        "origin" => url.origin().ascii_serialization(),
        "protocol" => format!("{}:", url.scheme()),
        "host" => url[url::Position::BeforeHost..url::Position::AfterPort].to_owned(),
        "hostname" => url.host_str().unwrap_or_default().to_owned(),
        "port" => url.port().map_or_else(String::new, |port| port.to_string()),
        "pathname" => url.path().to_owned(),
        "search" => url::quirks::search(&url).to_owned(),
        "hash" => url::quirks::hash(&url).to_owned(),
        "assign" | "reload" | "toString" => return location_method(vm, frame_id, key),
        _ => return Ok(js_undef()),
    };
    js_str(vm, &text)
}

fn location_method(vm: &mut Vm, frame_id: u64, key: &str) -> EcmaResult<JsValue> {
    match key {
        "assign" => vm.alloc_host_method(Box::new(move |vm, _, args| {
            let raw = arg_str(vm, args, 0);
            queue_cross_agent_navigation(vm, frame_id, raw, false)?;
            Ok(js_undef())
        })),
        "reload" => vm.alloc_host_method(Box::new(move |vm, _, _| {
            if let Some(url) = window_url(vm, frame_id)? {
                queue_cross_agent_reload(vm, frame_id, url.into())?;
            }
            Ok(js_undef())
        })),
        _ => vm.alloc_host_method(Box::new(move |vm, _, _| {
            location_value(vm, frame_id, "href")
        })),
    }
}

/// Assign `location[key]` of a window with the same origin. Return `false` for other keys.
pub(crate) fn set_location_part(
    vm: &mut Vm,
    frame_id: u64,
    key: &str,
    value: &str,
) -> EcmaResult<bool> {
    let Some(mut url) = window_url(vm, frame_id)? else {
        return Ok(false);
    };
    match key {
        "hash" => url::quirks::set_hash(&mut url, value),
        "search" => url::quirks::set_search(&mut url, value),
        "pathname" => url::quirks::set_pathname(&mut url, value),
        _ => return Ok(false),
    }
    queue_cross_agent_navigation(vm, frame_id, url.into(), false)?;
    Ok(true)
}
