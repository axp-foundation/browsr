//! Exceptions that no script caught: `window.onerror`, the console, and the callback after it.

use ecmar::{EcmaError, EcmaResult, JsValue, Vm};

use crate::js::child_realm::with_doc_realm;
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    get_prop, get_vm_data, js_str, js_undef, make_dom_exception_obj, set_vm_data,
};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe_lifecycle::with_doc_context;
use crate::js::window_events::fire_window_error;

/// Set while `window.onerror` runs. An exception in it goes to the console only.
#[derive(Clone, Copy)]
struct IsReporting(bool);

/// Call `callback(this, args)` in the document `doc_id`, then run the microtasks.
///
/// An exception is reported and the caller goes on. `None` means that there is no result.
pub(crate) fn call_listener(
    vm: &mut Vm,
    doc_id: Option<u32>,
    callback: JsValue,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<Option<JsValue>> {
    let called = with_doc_context(vm, doc_id, |vm| {
        call_reported(vm, doc_id, callback, this, args)
    });
    called.map(Option::flatten)
}

/// Call `callback(this, args)` in `doc_id` while other script runs. The microtasks wait.
///
/// The callback of a removed frame does not run. An exception is reported.
pub(crate) fn call_in_realm(
    vm: &mut Vm,
    doc_id: Option<u32>,
    callback: JsValue,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<()> {
    if !is_live_doc(vm, doc_id)? {
        return Ok(());
    }
    with_doc_realm(vm, doc_id, |vm| {
        call_reported(vm, doc_id, callback, this, args).map(|_| ())
    })
}

/// Return whether the frame of `doc_id` is still in the page.
pub(crate) fn is_live_doc(vm: &Vm, doc_id: Option<u32>) -> EcmaResult<bool> {
    with_bridge(vm, |state| {
        doc_id.is_none_or(|id| state.active_doc == doc_id || state.child_frames.contains_key(&id))
    })
}

/// Call `callback(this, args)` in the current realm and report an exception to `doc_id`.
pub(crate) fn call_reported(
    vm: &mut Vm,
    doc_id: Option<u32>,
    callback: JsValue,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<Option<JsValue>> {
    let result = vm.call_value(callback, this, args);
    or_report(vm, doc_id, result)
}

/// Report the exception in `result` to `doc_id` and return `None` for it.
pub(crate) fn or_report<T>(
    vm: &mut Vm,
    doc_id: Option<u32>,
    result: EcmaResult<T>,
) -> EcmaResult<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(err) => report_exception(vm, doc_id, err).map(|()| None),
    }
}

/// Report `err` to the window of `doc_id`.
///
/// Returns `err` when it ends the whole turn: no time, no steps, or no memory is left.
pub(crate) fn report_exception(vm: &mut Vm, doc_id: Option<u32>, err: EcmaError) -> EcmaResult<()> {
    if ends_turn(&err) {
        return Err(err);
    }
    let value = thrown_value(vm, &err);
    report_uncaught(vm, doc_id, &err.to_string(), value)
}

/// Report an exception with the text `text` and the thrown `value` to the window of `doc_id`.
pub(crate) fn report_uncaught(
    vm: &mut Vm,
    doc_id: Option<u32>,
    text: &str,
    value: Option<JsValue>,
) -> EcmaResult<()> {
    let is_nested = get_vm_data::<IsReporting>(vm).is_some_and(|state| state.0);
    let mut is_handled = false;
    if !is_nested {
        let mark = save_gc_roots(vm);
        if let Some(value) = value {
            push_gc_root(vm, value);
        }
        set_vm_data(vm, IsReporting(true));
        let fired = fire_window_error(vm, doc_id, &format!("Uncaught {text}"), value);
        set_vm_data(vm, IsReporting(false));
        restore_gc_roots(vm, mark);
        match fired {
            Ok(canceled) => is_handled = canceled,
            Err(err) if ends_turn(&err) => return Err(err),
            Err(_) => {}
        }
    }
    if !is_handled {
        with_bridge(vm, |state| state.record_uncaught(doc_id, text))?;
    }
    Ok(())
}

const fn ends_turn(err: &EcmaError) -> bool {
    matches!(
        err,
        EcmaError::Timeout | EcmaError::OutOfMemory | EcmaError::FuelExhausted
    )
}

/// Return the value that script threw with `err`.
pub(crate) fn thrown_value(vm: &mut Vm, err: &EcmaError) -> Option<JsValue> {
    let pending = vm.take_pending_exception();
    let (name, message) = match err {
        EcmaError::Thrown(text) => return pending.or_else(|| js_str(vm, text).ok()),
        EcmaError::TypeError(message) => ("TypeError", message),
        EcmaError::ReferenceError(message) => ("ReferenceError", message),
        EcmaError::RangeError(message) => ("RangeError", message),
        EcmaError::SyntaxError(message) => ("SyntaxError", message),
        EcmaError::Host { name, message } => (name.as_str(), message),
        _ => return None,
    };
    // The engine keeps the object of an older exception when native code dropped that one.
    if let Some(value) = pending
        && let Some(object) = value.as_handle()
        && let Ok(text) = get_prop(vm, object, "message")
        && vm.format_value(text) == *message
    {
        return Some(value);
    }
    if matches!(err, EcmaError::Host { .. }) {
        return make_dom_exception_obj(vm, name, message).ok();
    }
    let ctor = vm.get_global(name)?;
    let text = js_str(vm, message).ok()?;
    vm.call_value(ctor, js_undef(), &[text]).ok()
}

#[cfg(test)]
mod tests {
    use crate::dom::{SlabDom, parse_html_chunked};
    use crate::js::backend::{JsLimits, JsRunOutcome};
    use crate::js::realm::FrameJsRealm;

    /// Load a page with the body `body`. Return the text of `#log` and the outcome.
    fn load(body: &str) -> (String, JsRunOutcome) {
        let mut dom = parse_html_chunked(&format!(
            "<body><p id=log></p><p id=t></p><script>
               const out = [], $ = id => document.getElementById(id);
               const log = text => {{ out.push(text); $('log').textContent = out.join('; '); }};
             </script>{body}</body>"
        ));
        let cache = crate::js::FetchCacheMap::default();
        let (outcome, error) = FrameJsRealm::new(1).eval_document_scripts_partial(
            &mut dom,
            JsLimits::web_page(),
            None,
            None,
            false,
            None,
            &cache,
        );
        assert!(error.is_none(), "{error:?}");
        (log_of(&dom), outcome)
    }

    fn log_of(dom: &SlabDom) -> String {
        let log = dom.iter_slots().find(|node| node.attr("id") == Some("log"));
        log.map(|node| dom.text_content(node.slot_index))
            .unwrap_or_default()
    }

    #[test]
    fn a_broken_script_does_not_stop_the_next_script_or_the_load_event() {
        let (log, outcome) = load(
            "<script>onload = () => log('load'); missing();</script>
             <script>this is no script</script>
             <script type=module>throw new Error('module');</script>
             <script>log('next');</script>",
        );
        assert_eq!(log, "next; load");
        assert_eq!(outcome.console_errors.len(), 3, "{outcome:?}");
        assert!(outcome.uncaught_error.is_some());
    }

    #[test]
    fn an_exception_in_a_callback_is_reported_and_the_next_callback_runs() {
        for (name, start) in [
            (
                "listener",
                "$('t').addEventListener('x', F); $('t').addEventListener('x', G); $('t').dispatchEvent(new Event('x'));",
            ),
            (
                "handler",
                "$('t').onclick = F; $('t').addEventListener('click', G); $('t').click();",
            ),
            (
                "object",
                "$('t').addEventListener('x', {get handleEvent() { return F; }}); $('t').addEventListener('x', G); $('t').dispatchEvent(new Event('x'));",
            ),
            (
                "target",
                "const e = new EventTarget(); e.addEventListener('x', F); e.addEventListener('x', G); e.dispatchEvent(new Event('x'));",
            ),
            (
                "frame",
                "requestAnimationFrame(F); requestAnimationFrame(G);",
            ),
            ("timer", "setTimeout(F); setTimeout(G);"),
            ("idle", "requestIdleCallback(F); requestIdleCallback(G);"),
            ("microtask", "queueMicrotask(F); queueMicrotask(G);"),
            (
                "mutation",
                "for (const f of [F, G]) new MutationObserver(f).observe($('t'), {attributes: true}); $('t').id = 'u';",
            ),
            (
                "abort",
                "const c = new AbortController(); c.signal.addEventListener('abort', F); c.signal.addEventListener('abort', G); c.abort();",
            ),
            (
                "port",
                "const c = new MessageChannel(); c.port1.addEventListener('message', F); c.port1.addEventListener('message', G); c.port1.start(); c.port2.postMessage(1);",
            ),
        ] {
            let (log, outcome) = load(&format!(
                "<script>
                   addEventListener('error', e => log(e.message + ' ' + e.error.code));
                   const F = () => {{ throw Object.assign(new TypeError('bad'), {{code: 7}}); }};
                   const G = () => log('next');
                   {start}
                 </script>"
            ));
            assert_eq!(log, "Uncaught TypeError: bad 7; next", "{name}");
            assert_eq!(outcome.console_errors.len(), 1, "{name}");
        }
    }

    #[test]
    fn a_handler_runs_at_the_place_where_it_was_set() {
        let (log, _) = load(
            "<b id=b onclick=\"log('attribute')\"></b><script>
               for (const target of [$('t'), document, window]) {
                 target.addEventListener('x', () => log(1));
                 target.onx = 0;
                 target.addEventListener('click', () => log(1));
                 target.onclick = () => log('old');
                 target.addEventListener('click', () => log(2));
                 target.onclick = () => log('handler');
                 target.dispatchEvent(new Event('click'));
               }
               $('b').addEventListener('click', () => log(3));
               $('b').dispatchEvent(new Event('click'));
             </script>",
        );
        assert_eq!(
            log,
            "1; handler; 2; 1; handler; 2; 1; handler; 2; attribute; 3"
        );
    }

    #[test]
    fn onerror_gets_the_thrown_value_and_can_handle_it() {
        let (log, outcome) = load(
            "<script>
               onerror = (message, url, line, column, error) => {
                 log(message + ' | ' + (error && error.name || typeof error));
                 return true;
               };
               setTimeout(() => { throw 7; });
               setTimeout(() => { missing(); });
               setTimeout(() => { null.x; });
               setTimeout(() => { $('t').appendChild(document); });
             </script>",
        );
        let parts: Vec<&str> = log.split("; ").collect();
        assert_eq!(parts[0], "Uncaught 7 | number", "{log}");
        assert!(parts[1].starts_with("Uncaught ReferenceError: "), "{log}");
        assert!(parts[1].ends_with("| ReferenceError"), "{log}");
        assert!(parts[2].ends_with("| TypeError"), "{log}");
        assert!(parts[3].ends_with("| HierarchyRequestError"), "{log}");
        assert!(outcome.console_errors.is_empty(), "{outcome:?}");
    }

    #[test]
    fn an_exception_in_onerror_does_not_call_it_again() {
        let (log, outcome) = load(
            "<script>
               let calls = 0;
               onerror = () => { calls++; throw new Error('second'); };
               setTimeout(() => { throw new Error('first'); });
               setTimeout(() => log('calls ' + calls));
             </script>",
        );
        assert_eq!(log, "calls 1");
        assert_eq!(outcome.console_errors.len(), 2);
    }

    #[test]
    fn a_broken_custom_element_leaves_the_others_working() {
        let (log, _) = load(
            "<x-a></x-a><x-b></x-b><script>
               onerror = message => { log(message); };
               customElements.define('x-a', class extends HTMLElement {
                 constructor() { super(); throw new Error('made'); }
                 connectedCallback() { log('never'); }
               });
               customElements.define('x-b', class extends HTMLElement {
                 connectedCallback() { throw new Error('connected'); }
               });
               log('end');
             </script>",
        );
        assert_eq!(log, "Uncaught Error: made; Uncaught Error: connected; end");
    }
}
