//! Event handler attributes such as `onclick="..."` and the matching `on<event>` properties.
//!
//! An attribute compiles to a function that receives `event`. The element, its form and the
//! document are in scope, as the HTML standard requires. Assigning the property stores an own
//! property on the element, which then hides the attribute.

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HostData, JsValue, PropertyAttributes, Vm};

use crate::dom::{NodeSlot, SlabDom};
use crate::js::dom_bridge::get_cached_element_wrapper;
use crate::js::ecmar_rt::{
    arg, define_accessor, get_prop, get_vm_data, js_null, js_undef, pin_internal_gc_root, set_prop,
    set_vm_data, unwrap_proxy_handle,
};
use crate::js::element::{ElementHandle, make_element_object, read_element_handle};
use crate::js::events::is_callable;
use crate::js::iframe::{read_doc_dom, with_doc_dom};

/// Compiled handlers kept per realm set. The cache empties when it reaches this size.
const MAX_COMPILED_HANDLERS: usize = 1_024;

/// `<body>` attributes that listen on the window.
const WINDOW_HANDLERS: &[&str] = &[
    "onafterprint",
    "onbeforeprint",
    "onbeforeunload",
    "onblur",
    "onerror",
    "onfocus",
    "onhashchange",
    "onlanguagechange",
    "onload",
    "onmessage",
    "onmessageerror",
    "onoffline",
    "ononline",
    "onpagehide",
    "onpageshow",
    "onpopstate",
    "onrejectionhandled",
    "onresize",
    "onscroll",
    "onstorage",
    "onunhandledrejection",
    "onunload",
];

type HandlerKey = (Option<u32>, String, String);

#[derive(Default)]
struct CompiledHandlers {
    by_source: HashMap<HandlerKey, JsValue>,
}

impl HostData for CompiledHandlers {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &handler in self.by_source.values() {
            visitor(handler);
        }
    }
}

#[derive(Clone, Copy)]
struct CompiledHandlersRoot(Handle);

fn compiled_handlers_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<CompiledHandlersRoot>(vm) {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::<CompiledHandlers>::default())?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, CompiledHandlersRoot(holder));
    Ok(holder)
}

fn is_body(node: &NodeSlot) -> bool {
    node.tag()
        .is_some_and(|t| t.eq_ignore_ascii_case("body") || t.eq_ignore_ascii_case("frameset"))
}

fn handler_source(node: &NodeSlot, name: &str) -> Option<String> {
    node.attr(name)
        .filter(|src| !src.trim().is_empty())
        .map(str::to_owned)
}

/// Return `true` when `target` or an ancestor has an attribute that handles `event_type`.
pub(crate) fn has_inline_handler(dom: &SlabDom, target: u32, event_type: &str) -> bool {
    dom.ancestor_with_attr(target, &format!("on{event_type}"))
        .is_some()
}

/// Compile handler `source`. Return `None` when the source is not valid script.
fn compile(
    vm: &mut Vm,
    doc_id: Option<u32>,
    name: &str,
    source: String,
    element_scope: bool,
) -> Option<JsValue> {
    if !name.bytes().all(|b| b.is_ascii_lowercase()) {
        return None;
    }
    let root = compiled_handlers_root(vm).ok()?;
    let scope = if element_scope { "element" } else { "window" };
    let key = (doc_id, format!("{scope}:{name}"), source);
    if let Some(&handler) = vm
        .host_data::<CompiledHandlers>(root)
        .and_then(|cache| cache.by_source.get(&key))
    {
        return Some(handler);
    }
    let body = &key.2;
    let script = if element_scope {
        format!(
            "(function {name}(event) {{ with (document) {{ with (this.form || {{}}) {{ \
             with (this) {{\n{body}\n}} }} }} }})"
        )
    } else {
        format!("(function {name}(event) {{\n{body}\n}})")
    };
    let handler = vm.eval_source(&script).ok().filter(|h| is_callable(*h))?;
    if let Some(cache) = vm.host_data_mut::<CompiledHandlers>(root) {
        if cache.by_source.len() >= MAX_COMPILED_HANDLERS {
            cache.by_source.clear();
        }
        cache.by_source.insert(key, handler);
    }
    Some(handler)
}

/// Return the function for the `name` attribute of `handle`, without reading its property.
pub(crate) fn attribute_handler(
    vm: &mut Vm,
    handle: &ElementHandle,
    name: &str,
) -> Option<JsValue> {
    let source = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| handler_source(node, name))
    })
    .ok()
    .flatten()?;
    compile(vm, handle.doc_id, name, source, true)
}

/// Return the function for a window handler attribute on the `<body>` of `doc_id`.
pub(crate) fn body_window_handler(vm: &mut Vm, doc_id: Option<u32>, name: &str) -> Option<JsValue> {
    if !WINDOW_HANDLERS.contains(&name) {
        return None;
    }
    let source = with_doc_dom(vm, doc_id, |state| {
        state
            .dom
            .iter_slots()
            .find(|node| is_body(node))
            .and_then(|node| handler_source(node, name))
    })
    .ok()
    .flatten()?;
    compile(vm, doc_id, name, source, false)
}

/// Return the handler that `handle` runs for `name`, and whether an attribute set it.
///
/// An attribute handler registers while the page parses, so it runs before script listeners.
pub(super) fn element_handler(
    vm: &mut Vm,
    handle: &ElementHandle,
    name: &str,
) -> (Option<JsValue>, bool) {
    let (has_attribute, on_window) = read_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .map_or((false, false), |node| {
                (
                    node.attr(name).is_some(),
                    is_body(node) && WINDOW_HANDLERS.contains(&name),
                )
            })
    })
    .unwrap_or((false, false));
    if on_window {
        return (None, false);
    }
    let cached = get_cached_element_wrapper(vm, handle.doc_id, handle.slot, handle.generation);
    let wrapper = match cached {
        Some(wrapper) => Some(wrapper),
        None if has_attribute => make_element_object(handle.clone(), vm).ok(),
        None => None,
    };
    let handler = wrapper
        .and_then(|wrapper| get_prop(vm, wrapper, name).ok())
        .filter(|value| is_callable(*value));
    (handler, has_attribute)
}

fn window_handler_target(vm: &Vm, handle: &ElementHandle, name: &str) -> Option<Handle> {
    let on_window = WINDOW_HANDLERS.contains(&name)
        && read_doc_dom(vm, handle.doc_id, |state| {
            state
                .dom
                .get_checked(handle.slot, handle.generation)
                .is_some_and(is_body)
        })
        .unwrap_or(false);
    on_window
        .then(|| vm.get_global("window").and_then(|w| w.as_handle()))
        .flatten()
}

fn read_handler(vm: &mut Vm, this: JsValue, name: &str) -> EcmaResult<JsValue> {
    let Some(handle) = read_element_handle(vm, this) else {
        return Ok(js_null());
    };
    if let Some(window) = window_handler_target(vm, &handle, name) {
        let assigned = get_prop(vm, window, name)?;
        if is_callable(assigned) {
            return Ok(assigned);
        }
        return Ok(body_window_handler(vm, handle.doc_id, name).unwrap_or_else(js_null));
    }
    Ok(attribute_handler(vm, &handle, name).unwrap_or_else(js_null))
}

fn store_own_handler(vm: &mut Vm, element: Handle, name: &str, value: JsValue) -> EcmaResult<()> {
    vm.define_property(
        element,
        name,
        value,
        PropertyAttributes::new(true, false, true),
    )
}

fn assign_handler(vm: &mut Vm, this: JsValue, name: &str, value: JsValue) -> EcmaResult<()> {
    let value = if value
        .as_handle()
        .is_some_and(|h| !matches!(h.kind(), ecmar::HeapKind::String | ecmar::HeapKind::Symbol))
    {
        value
    } else {
        js_null()
    };
    if let Some(handle) = read_element_handle(vm, this)
        && let Some(window) = window_handler_target(vm, &handle, name)
    {
        return set_prop(vm, window, name, value);
    }
    match unwrap_proxy_handle(vm, this) {
        Some(element) => store_own_handler(vm, element, name, value),
        None => Ok(()),
    }
}

/// Define the `name` event handler property on the element prototype `proto`.
pub(super) fn define_handler_property(
    vm: &mut Vm,
    proto: Handle,
    name: &'static str,
) -> EcmaResult<()> {
    define_accessor(
        vm,
        proto,
        name,
        Some(Box::new(move |vm, this, _| read_handler(vm, this, name))),
        Some(Box::new(move |vm, this, args| {
            assign_handler(vm, this, name, arg(args, 0))?;
            Ok(js_undef())
        })),
    )
}

/// Apply a changed `name` attribute to an element whose property a script assigned earlier.
pub(crate) fn attribute_changed(vm: &mut Vm, this: JsValue, name: &str) {
    if name.len() < 2 || !name.as_bytes()[..2].eq_ignore_ascii_case(b"on") {
        return;
    }
    let name = name.to_ascii_lowercase();
    let Some(element) = unwrap_proxy_handle(vm, this) else {
        return;
    };
    if vm
        .heap
        .get_own_property(element, &name, &vm.shapes)
        .is_none()
    {
        return;
    }
    let handler = read_element_handle(vm, this)
        .and_then(|handle| attribute_handler(vm, &handle, &name))
        .unwrap_or_else(js_null);
    let _ = store_own_handler(vm, element, &name, handler);
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::realm::FrameJsRealm;
    use crate::js::{FetchCacheMap, JsLimits};

    fn eval_logs(html: &str, script: &str) -> Vec<String> {
        let mut dom = parse_html_chunked(html);
        FrameJsRealm::new(1)
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &FetchCacheMap::default(),
            )
            .expect("eval")
            .console_logs
    }

    #[test]
    fn attribute_handler_gets_event_this_and_element_scope() {
        let logs = eval_logs(
            r#"<!doctype html><body><form id="f"><input id="i" name="who" value="Ann"
                onclick="console.log(event.type, this.id, value, form.id, typeof getElementById)"></form></body>"#,
            "document.getElementById('i').click();",
        );
        assert_eq!(logs, vec!["click i Ann f function"]);
    }

    #[test]
    fn attribute_handler_runs_once_before_listeners_and_bubbles() {
        let logs = eval_logs(
            r#"<!doctype html><body><div onclick="console.log('outer')"><b id="b"
                onclick="console.log('attr')">x</b></div></body>"#,
            "var b = document.getElementById('b');
             b.addEventListener('click', function () { console.log('listener'); });
             b.click();",
        );
        assert_eq!(logs, vec!["attr", "listener", "outer"]);
    }

    #[test]
    fn returning_false_cancels_the_event() {
        let logs = eval_logs(
            r#"<!doctype html><body><a id="a" href="/x" onclick="return false">x</a></body>"#,
            "var e = new MouseEvent('click', { bubbles: true, cancelable: true });
             document.getElementById('a').dispatchEvent(e);
             console.log(e.defaultPrevented);",
        );
        assert_eq!(logs, vec!["true"]);
    }

    #[test]
    fn property_and_attribute_replace_each_other() {
        let logs = eval_logs(
            r#"<!doctype html><body><b id="b" onclick="console.log('attr')">x</b></body>"#,
            "var b = document.getElementById('b');
             console.log(typeof b.onclick, b.onclick === b.onclick, 'onclick' in b);
             b.onclick = function () { console.log('prop'); }; b.click();
             b.setAttribute('onclick', \"console.log('again')\"); b.click();
             b.onclick = null; b.click();
             b.setAttribute('onclick', \"console.log('last')\"); b.click();
             b.removeAttribute('onclick'); b.click();
             console.log(b.onclick, Object.keys(b).length);",
        );
        assert_eq!(
            logs,
            vec!["function true true", "prop", "again", "last", "null 0"]
        );
    }

    #[test]
    fn body_window_handlers_listen_on_the_window() {
        let logs = eval_logs(
            r#"<!doctype html><body onresize="console.log('resize', this === window)"
                onfocus="console.log('wrong')"><input id="i"></body>"#,
            "document.body.dispatchEvent(new Event('focus'));
             window.dispatchEvent(new Event('resize'));
             document.body.onhashchange = function () { console.log('hash'); };
             console.log(typeof window.onhashchange);",
        );
        assert_eq!(logs, vec!["resize true", "function"]);
    }

    #[test]
    fn invalid_handler_source_is_ignored() {
        let logs = eval_logs(
            r#"<!doctype html><body><b id="b" onclick="this is not script">x</b></body>"#,
            "var b = document.getElementById('b'); b.click(); console.log(b.onclick);",
        );
        assert_eq!(logs, vec!["null"]);
    }
}
