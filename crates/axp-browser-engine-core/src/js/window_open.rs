//! `window.open`, `opener`, `closed`, and `close`.
//!
//! A new window is a tab of its own. This page holds a proxy of it, and the host carries messages,
//! navigations, and `close` to the other tab. The two pages never share objects, so a script
//! cannot reach the document of the other window.

use std::hash::{BuildHasher, Hasher, RandomState};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use axp_browser_ipc::{WireNavigation, WireWindowMessage};
use ecmar::{EcmaResult, Handle, JsValue, PropertyAttributes, Vm};
use url::Url;

use crate::engine::CrossAgentMessage;
use crate::js::activation::{
    Target, find_target, navigate_target, sandbox_allows, target_base_url,
};
use crate::js::autoplay::{AutoplayState, monotonic_now_ms};
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    arg, arg_str, define_accessor, define_method, get_vm_data, get_vm_data_mut, init_vm_data,
    js_bool, js_null, js_undef, throw_dom_exception,
};
use crate::js::iframe::with_doc_dom;
use crate::js::iframe_lifecycle::active_doc_id;
use crate::js::location::compute_next_href;
use crate::js::remote_window::get_or_create_remote_window;

#[derive(Default)]
struct WindowClosedState {
    closed: bool,
}

/// Install the properties of `window` that concern other windows.
pub(crate) fn install_window_lifecycle_apis(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    init_vm_data(vm, WindowClosedState { closed: false });
    define_accessor(
        vm,
        window,
        "opener",
        Some(Box::new(|vm, _this, _args| opener(vm))),
        Some(Box::new(move |vm, _this, args| {
            set_opener(vm, window, arg(args, 0))
        })),
    )?;
    define_accessor(
        vm,
        window,
        "closed",
        Some(Box::new(|vm, _this, _args| {
            let closed = get_vm_data::<WindowClosedState>(vm).is_some_and(|s| s.closed);
            Ok(js_bool(closed))
        })),
        None,
    )?;
    define_method(vm, window, "close", Box::new(|vm, _, _| close(vm)))?;
    define_method(vm, window, "open", Box::new(|vm, _, args| open(vm, args)))?;
    vm.register_host_fn("open", Box::new(open))?;
    Ok(())
}

/// Return whether the running script belongs to the document of the tab.
pub(crate) fn is_page(vm: &Vm) -> EcmaResult<bool> {
    let doc_id = active_doc_id(vm);
    with_bridge(vm, |st| {
        doc_id.is_none() && st.frame_tree.current_doc_frame_id() == st.frame_tree.root_frame_id()
    })
}

fn opener(vm: &mut Vm) -> EcmaResult<JsValue> {
    let opener = with_bridge(vm, |st| st.frame_tree.opener())?;
    match opener {
        Some(window_id) if is_page(vm)? => get_or_create_remote_window(vm, window_id),
        _ => Ok(js_null()),
    }
}

/// Assign `window.opener`. `null` cuts the link, and any other value replaces the property.
fn set_opener(vm: &mut Vm, window: Handle, value: JsValue) -> EcmaResult<JsValue> {
    if value.is_null() {
        if is_page(vm)? {
            disown(vm, None)?;
        }
    } else {
        vm.define_property(
            window,
            "opener",
            value,
            PropertyAttributes::new(true, true, true),
        )?;
    }
    Ok(js_undef())
}

/// Clear the opener of the window `window_id`, or of this page when it is `None`.
pub(crate) fn disown(vm: &mut Vm, window_id: Option<u64>) -> EcmaResult<()> {
    with_bridge(vm, |st| {
        st.frame_tree.disown_window(window_id);
        st.outbound_agent_messages
            .push(CrossAgentMessage::Window(WireWindowMessage::Disown {
                window_id,
            }));
    })
}

/// Close the tab. Only a tab that a page opened can close itself.
fn close(vm: &mut Vm) -> EcmaResult<JsValue> {
    let can_close = is_page(vm)? && with_bridge(vm, |st| st.frame_tree.opened_by_page())?;
    if !can_close {
        return Ok(js_undef());
    }
    let Some(state) = get_vm_data_mut::<WindowClosedState>(vm) else {
        return Ok(js_undef());
    };
    if !std::mem::replace(&mut state.closed, true) {
        with_bridge(vm, |st| {
            st.outbound_agent_messages
                .push(CrossAgentMessage::Window(WireWindowMessage::CloseSelf));
        })?;
    }
    Ok(js_undef())
}

/// Return an identifier that no other window of this browser has.
fn next_window_id() -> u64 {
    static KEYS: OnceLock<RandomState> = OnceLock::new();
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let mut hasher = KEYS.get_or_init(RandomState::new).build_hasher();
    hasher.write_u64(COUNT.fetch_add(1, Ordering::Relaxed));
    axp_browser_ipc::window_id(hasher.finish(), false)
}

/// Open a tab for the document `doc_id` when the user acted and no sandbox forbids it.
///
/// Return the identifier of the window, or `None` when it is blocked or `keep_opener` is `false`.
pub(crate) fn open_window(
    vm: &mut Vm,
    doc_id: Option<u32>,
    name: &str,
    navigation: Option<WireNavigation>,
    keep_opener: bool,
    in_background: bool,
) -> EcmaResult<Option<u64>> {
    if !sandbox_allows(vm, doc_id, "allow-popups")? {
        return Ok(None);
    }
    let now_ms = monotonic_now_ms();
    let user_acted = get_vm_data_mut::<AutoplayState>(vm)
        .is_some_and(|state| state.consume_user_activation(now_ms));
    if !user_acted {
        return Ok(None);
    }
    let window_id = next_window_id();
    with_bridge(vm, |st| {
        let origin = st.document_origin_for(doc_id);
        let source_frame_id = st
            .frame_tree
            .frame_id_for_doc(doc_id)
            .unwrap_or_else(|| st.frame_tree.current_doc_frame_id());
        if keep_opener {
            st.frame_tree.add_opened_window(window_id, name, &origin);
        }
        st.outbound_agent_messages
            .push(CrossAgentMessage::Window(WireWindowMessage::Open {
                window_id,
                source_frame_id,
                name: name.to_owned(),
                navigation,
                keep_opener,
                in_background,
            }));
    })?;
    Ok(keep_opener.then_some(window_id))
}

/// What the third argument of `window.open` asks for.
#[derive(Debug, Default, PartialEq, Eq)]
struct Features {
    no_opener: bool,
    no_referrer: bool,
}

impl Features {
    fn parse(raw: &str) -> Self {
        let mut features = Self::default();
        for feature in raw.split([',', ' ', '\t', '\n', '\r', '\u{c}']) {
            let (name, value) = feature.split_once('=').unwrap_or((feature, ""));
            let on = !matches!(value.to_ascii_lowercase().as_str(), "no" | "0" | "false");
            if name.eq_ignore_ascii_case("noopener") {
                features.no_opener = on;
            } else if name.eq_ignore_ascii_case("noreferrer") {
                features.no_referrer = on;
            }
        }
        features
    }
}

/// Return the address that `window.open` loads, or `None` for `about:blank`.
fn requested_url(vm: &mut Vm, doc_id: Option<u32>, args: &[JsValue]) -> EcmaResult<Option<Url>> {
    let raw = match arg(args, 0) {
        value if value.is_undefined() => String::new(),
        _ => arg_str(vm, args, 0),
    };
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let base = with_doc_dom(vm, doc_id, |st| target_base_url(st, doc_id))?;
    let next = compute_next_href(&base, raw.clone());
    match Url::parse(&next) {
        Ok(url) if url.as_str() == "about:blank" => Ok(None),
        Ok(url) => Ok(Some(url)),
        Err(_) => Err(throw_dom_exception(
            vm,
            "SyntaxError",
            &format!("Unable to open a window with invalid URL '{raw}'."),
        )),
    }
}

fn open(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = active_doc_id(vm);
    let url = requested_url(vm, doc_id, args)?;
    if let Some(url) = &url
        && !matches!(url.scheme(), "http" | "https")
    {
        // A page cannot give a new tab a script, a file, or data of its own.
        return Ok(js_null());
    }
    let name = match arg(args, 1) {
        value if value.is_undefined() => String::new(),
        _ => arg_str(vm, args, 1),
    };
    let name = if name.is_empty() { "_blank" } else { &name };
    let raw_features = match arg(args, 2) {
        value if value.is_undefined() => String::new(),
        _ => arg_str(vm, args, 2),
    };
    let features = Features::parse(&raw_features);
    let keep_opener = !(features.no_opener || features.no_referrer);
    let policy = if features.no_referrer {
        "no-referrer"
    } else {
        ""
    };

    let window_id = match find_target(vm, doc_id, name)? {
        Target::Frame(frame_id) => {
            if let Some(url) = url {
                navigate_target(vm, doc_id, name, url.into(), None, policy, "")?;
            }
            Some(frame_id)
        }
        Target::NewWindow => {
            let navigation = match url {
                None => None,
                Some(url) => Some(with_bridge(vm, |st| WireNavigation {
                    referrer: Some(Box::new(crate::js::referrer::navigation_referrer(
                        st, doc_id, policy,
                    ))),
                    ..WireNavigation::from_script(url.into(), false, st.document_origin_for(doc_id))
                })?),
            };
            let name = if name.starts_with('_') { "" } else { name };
            open_window(vm, doc_id, name, navigation, keep_opener, false)?
        }
    };
    match window_id {
        Some(id) if keep_opener => get_or_create_remote_window(vm, id),
        _ => Ok(js_null()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn features_read_noopener_and_noreferrer() {
        let none = Features::default();
        assert_eq!(Features::parse("width=400,height=300,popup"), none);
        assert_eq!(Features::parse("noopener=no"), none);
        let parsed = Features::parse("popup, NoOpener,noreferrer=1");
        assert!(parsed.no_opener && parsed.no_referrer);
    }
}
