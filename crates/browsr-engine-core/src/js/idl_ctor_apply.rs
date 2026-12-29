//! Apply generated Web IDL constructor metadata (`name`, `length`, `Symbol.toStringTag`)
//! to exposed globals after realm installation.

use ecmar::{EcmaResult, Handle, HeapKind, JsValue, PropertyAttributes, Vm};

use crate::js::ecmar_rt::{define_ctor_meta, define_to_string_tag, get_prop};
use crate::js::idl_core_ctors::{resolve_exposed_parent_proto, set_proto_handle};
use crate::js::idl_ctor_meta::IDL_WINDOW_INTERFACES;

fn lookup_idl_parent(name: &str) -> Option<&'static str> {
    let idx = IDL_WINDOW_INTERFACES
        .binary_search_by_key(&name, |entry| entry.0)
        .ok()?;
    IDL_WINDOW_INTERFACES[idx].1
}

fn find_exposed_ctor(vm: &mut Vm, window: Handle, name: &str) -> Option<Handle> {
    let val = vm
        .get_global(name)
        .filter(|v| !v.is_undefined())
        .or_else(|| {
            get_prop(vm, window, name)
                .ok()
                .filter(|v| !v.is_undefined())
        })?;
    val.as_handle()
        .filter(|h| matches!(h.kind(), HeapKind::NativeFn | HeapKind::Function))
}

fn resolve_parent_ctor(vm: &mut Vm, window: Handle, name: &str) -> Option<Handle> {
    let mut current = name;
    for _ in 0..16 {
        let parent = lookup_idl_parent(current)?;
        if let Some(h) = find_exposed_ctor(vm, window, parent) {
            return Some(h);
        }
        current = parent;
    }
    None
}

fn sym_to_string_tag_key(vm: &mut Vm) -> Option<String> {
    crate::js::live_collections::collection_sym_to_string_tag_key(vm).or_else(|| {
        let sym_ctor = crate::js::ecmar_rt::original_symbol(vm)?;
        let sym_val = vm.get_property(sym_ctor, "toStringTag").ok()?;
        let h = sym_val.as_handle()?;
        if h.kind() != HeapKind::Symbol {
            return None;
        }
        let sym = vm.heap.symbol(h)?;
        Some(format!("\u{0001}__sym_{}", sym.id))
    })
}

/// Apply Web IDL `name`, `length`, and prototype `[Symbol.toStringTag]` metadata
/// to every exposed Window interface present in `window` or the global scope.
///
/// An interface that inherits from nothing yet gets the parent that Web IDL gives it.
pub(crate) fn apply_idl_ctor_metadata(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let tag_key = sym_to_string_tag_key(vm);
    let object_proto = vm.object_proto();
    for &(name, parent, expected_len, _has_ctor) in IDL_WINDOW_INTERFACES {
        let val = vm
            .get_global(name)
            .filter(|v| !v.is_undefined())
            .or_else(|| {
                get_prop(vm, window, name)
                    .ok()
                    .filter(|v| !v.is_undefined())
            });
        let Some(ctor_h) = val.and_then(|v| v.as_handle()) else {
            continue;
        };
        if !matches!(ctor_h.kind(), HeapKind::NativeFn | HeapKind::Function) {
            continue;
        }
        define_ctor_meta(vm, ctor_h, name, u32::from(expected_len))?;
        let proto_h = get_prop(vm, ctor_h, "prototype")
            .ok()
            .and_then(|v| v.as_handle())
            .filter(|h| matches!(h.kind(), HeapKind::Object | HeapKind::Function));
        if let Some(proto_h) = proto_h {
            let current = vm.heap.obj(proto_h).and_then(|obj| obj.proto());
            if parent.is_some()
                && (current.is_none() || current == object_proto)
                && let Some(parent_proto) = resolve_exposed_parent_proto(vm, window, name)
            {
                set_proto_handle(vm, proto_h, parent_proto);
            }
            let has_own_tag = tag_key.as_deref().is_some_and(|key| {
                vm.heap
                    .get_property_descriptor(proto_h, key, &vm.shapes)
                    .is_some()
            });
            if !has_own_tag {
                define_to_string_tag(vm, proto_h, name)?;
            }
            define_own_constructor(vm, proto_h, ctor_h)?;
        }
    }
    wire_idl_ctor_inheritance(vm, window);
    Ok(())
}

/// Give `proto` a hidden `constructor` that names `ctor`, unless it belongs to another interface.
fn define_own_constructor(vm: &mut Vm, proto: Handle, ctor: Handle) -> EcmaResult<()> {
    let own = vm
        .heap
        .get_property_descriptor(proto, "constructor", &vm.shapes)
        .is_some();
    let ctor = JsValue::from_handle(ctor);
    if own && get_prop(vm, proto, "constructor")? != ctor {
        return Ok(());
    }
    let attrs = PropertyAttributes::new(true, false, true);
    vm.define_property(proto, "constructor", ctor, attrs)
}

fn wire_idl_ctor_inheritance(vm: &mut Vm, window: Handle) {
    let Some(obj_ctor) = vm
        .get_global("Object")
        .or_else(|| get_prop(vm, window, "Object").ok())
    else {
        return;
    };
    let Ok(set_proto_fn) = vm.get_property(obj_ctor, "setPrototypeOf") else {
        return;
    };
    if set_proto_fn.is_undefined() {
        return;
    }
    for &(name, parent, _, _) in IDL_WINDOW_INTERFACES {
        if parent.is_none() {
            continue;
        }
        let Some(ctor_h) = find_exposed_ctor(vm, window, name) else {
            continue;
        };
        let Some(parent_h) = resolve_parent_ctor(vm, window, name) else {
            continue;
        };
        if ctor_h == parent_h {
            continue;
        }
        let _ = vm.call_value(
            set_proto_fn,
            obj_ctor,
            &[JsValue::from_handle(ctor_h), JsValue::from_handle(parent_h)],
        );
    }
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn idl_ctor_metadata_and_idb_key_range_proto() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body></body>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let outcome = realm
            .eval_script(
                &mut dom,
                r#"
                var r = IDBKeyRange.only(1);
                var results = [
                    AbortController.name === "AbortController",
                    BroadcastChannel.length === 1,
                    File.length === 2,
                    FontFace.length === 2,
                    URL.length === 1,
                    IDBKeyRange.name === "IDBKeyRange",
                    IDBKeyRange.length === 0,
                    IDBKeyRange.prototype[Symbol.toStringTag] === "IDBKeyRange",
                    r instanceof IDBKeyRange,
                    r.lower === "1",
                    r.upper === "1",
                    r.lowerOpen === false,
                    r.upperOpen === false,
                    r.includes("1") === true,
                    r.includes("2") === false,
                ];
                var failed = [];
                for (var i = 0; i < results.length; i++) {
                    if (!results[i]) failed.push(i);
                }
                console.log(failed.length === 0 ? "ok" : "fail:" + failed.join(","));
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval idl ctor meta test");
        assert_eq!(outcome.console_logs, vec!["ok"]);
    }

    fn eval_core_check(html: &str, script: &str) {
        let mut dom = parse_html_chunked(html);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let outcome = realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval core idl ctors test");
        assert_eq!(outcome.console_logs, vec!["ok"]);
    }

    #[test]
    fn core_idl_constructors_exposed_and_skipped() {
        eval_core_check(
            r#"<!doctype html><body></body>"#,
            r#"
            var nonConstructable = [
                "XMLDocument", "DOMImplementation", "MutationRecord", "NodeIterator",
                "Location", "History", "Navigator", "Screen",
                "StyleSheetList", "MediaList", "CSSRule", "CSSRuleList", "CSSStyleRule",
                "CSSImportRule", "CSSMediaRule", "CSSFontFaceRule",
                "CSSKeyframesRule", "CSSKeyframeRule", "CSSNamespaceRule", "CSSSupportsRule",
                "MediaQueryList", "ResizeObserverEntry", "Selection", "VisualViewport",
                "Performance", "PerformanceEntry", "PerformanceMeasure",
                "Crypto", "SubtleCrypto", "CanvasRenderingContext2D",
                "XMLHttpRequestUpload", "XPathResult"
            ];
            var skipped = [
                "SharedWorker"
            ];
            var failed = [];
            function check(cond, label) { if (!cond) failed.push(label); }
            for (var i = 0; i < nonConstructable.length; i++) {
                var n = nonConstructable[i];
                var C = window[n];
                check(typeof C === "function", n + ":typeof");
                check(C.name === n, n + ":name");
                check(C.length === 0, n + ":length");
                check(C.prototype[Symbol.toStringTag] === n, n + ":tag");
                var threw = false;
                try { new C(); } catch (e) { threw = e instanceof TypeError; }
                check(threw, n + ":illegal-ctor");
            }
            for (var j = 0; j < skipped.length; j++) {
                check(typeof window[skipped[j]] === "undefined", skipped[j] + ":defined");
            }
            console.log(failed.length === 0 ? "ok" : "fail:" + failed.join(","));
            "#,
        );
    }

    #[test]
    fn core_idl_constructors_inheritance_and_instances() {
        eval_core_check(
            r#"<!doctype html><head><style>body { color: red; }</style></head><body><canvas id="c"></canvas></body>"#,
            r#"
            var failed = [];
            function check(cond, label) { if (!cond) failed.push(label); }

            check(Object.getPrototypeOf(XMLDocument.prototype) === Document.prototype, "XMLDocument->Document");
            check(Object.getPrototypeOf(CSSStyleRule.prototype) === CSSGroupingRule.prototype, "CSSStyleRule->CSSGroupingRule");
            check(Object.getPrototypeOf(CSSGroupingRule.prototype) === CSSRule.prototype, "CSSGroupingRule->CSSRule");
            check(Object.getPrototypeOf(CSSStyleRule) === CSSGroupingRule, "CSSStyleRule-ctor->CSSGroupingRule");
            check(Object.getPrototypeOf(CSSGroupingRule) === CSSRule, "CSSGroupingRule-ctor->CSSRule");
            check(Object.getPrototypeOf(MediaQueryList.prototype) === EventTarget.prototype, "MediaQueryList->EventTarget");
            check(Object.getPrototypeOf(VisualViewport.prototype) === EventTarget.prototype, "VisualViewport->EventTarget");
            check(Object.getPrototypeOf(Performance.prototype) === EventTarget.prototype, "Performance->EventTarget");
            check(Object.getPrototypeOf(PerformanceMark.prototype) === PerformanceEntry.prototype, "PerformanceMark->PerformanceEntry");
            check(Object.getPrototypeOf(PerformanceMeasure.prototype) === PerformanceEntry.prototype, "PerformanceMeasure->PerformanceEntry");
            check(Object.getPrototypeOf(PromiseRejectionEvent.prototype) === Event.prototype, "PromiseRejectionEvent->Event");
            check(Object.getPrototypeOf(PageTransitionEvent.prototype) === Event.prototype, "PageTransitionEvent->Event");
            check(Object.getPrototypeOf(StorageEvent.prototype) === Event.prototype, "StorageEvent->Event");
            check(Object.getPrototypeOf(MediaQueryListEvent.prototype) === Event.prototype, "MediaQueryListEvent->Event");
            check(Object.getPrototypeOf(DOMRect.prototype) === DOMRectReadOnly.prototype, "DOMRect->DOMRectReadOnly");

            check(PromiseRejectionEvent.length === 2, "PromiseRejectionEvent.length");
            check(PageTransitionEvent.length === 1, "PageTransitionEvent.length");
            check(StorageEvent.length === 1, "StorageEvent.length");
            check(MediaQueryListEvent.length === 1, "MediaQueryListEvent.length");
            check(PerformanceMark.length === 1, "PerformanceMark.length");
            check(IntersectionObserverEntry.length === 1, "IntersectionObserverEntry.length");
            check(DOMRectReadOnly.length === 0, "DOMRectReadOnly.length");

            var ro = new DOMRectReadOnly(1, 2, 3, 4);
            check(ro instanceof DOMRectReadOnly && ro.right === 4 && ro.bottom === 6, "DOMRectReadOnly.ctor");
            check(DOMRectReadOnly.fromRect({ x: 5, y: 6, width: -2, height: 4 }).left === 3, "DOMRectReadOnly.fromRect");
            check(new DOMRect(0, 0, 1, 1) instanceof DOMRectReadOnly, "DOMRect-instanceof-DOMRectReadOnly");
            var pre = new PromiseRejectionEvent("unhandledrejection", { promise: null, reason: "boom" });
            check(pre instanceof PromiseRejectionEvent && pre instanceof Event && pre.reason === "boom", "PromiseRejectionEvent.ctor");
            var pte = new PageTransitionEvent("pagehide", { persisted: true });
            check(pte instanceof PageTransitionEvent && pte.persisted === true, "PageTransitionEvent.ctor");
            var se = new StorageEvent("storage", { key: "k", oldValue: "a", newValue: "b", url: "https://example.test/" });
            check(se instanceof StorageEvent && se.key === "k" && se.newValue === "b", "StorageEvent.ctor");
            var mqle = new MediaQueryListEvent("change", { media: "(min-width: 1px)", matches: true });
            check(mqle instanceof MediaQueryListEvent && mqle.matches === true, "MediaQueryListEvent.ctor");
            var pm = new PerformanceMark("m1", { startTime: 42, detail: "d" });
            check(pm instanceof PerformanceMark && pm instanceof PerformanceEntry && pm.startTime === 42, "PerformanceMark.ctor");
            var ioe = new IntersectionObserverEntry({ time: 1, intersectionRatio: 0.5, isIntersecting: true });
            check(ioe instanceof IntersectionObserverEntry && ioe.intersectionRatio === 0.5, "IntersectionObserverEntry.ctor");

            check(location instanceof Location, "location");
            check(history instanceof History, "history");
            check(navigator instanceof Navigator, "navigator");
            check(screen instanceof Screen, "screen");
            check(performance instanceof Performance, "performance");
            check(crypto instanceof Crypto, "crypto");
            check(crypto.subtle instanceof SubtleCrypto, "crypto.subtle");
            check(visualViewport instanceof VisualViewport, "visualViewport");
            check(document.implementation instanceof DOMImplementation, "document.implementation");
            check(document.implementation.createDocument(null, "root", null) instanceof XMLDocument, "XMLDocument.instance");
            check(document.implementation.createDocument(null, "root", null) instanceof Document, "XMLDocument.base");
            check(document.styleSheets instanceof StyleSheetList, "document.styleSheets");
            check(document.styleSheets[0].cssRules instanceof CSSRuleList, "cssRules");
            check(document.styleSheets[0].cssRules[0] instanceof CSSStyleRule, "cssRules[0].CSSStyleRule");
            check(document.styleSheets[0].cssRules[0] instanceof CSSRule, "cssRules[0].CSSRule");
            check(window.getSelection() instanceof Selection, "getSelection");
            check(matchMedia("(min-width: 1px)") instanceof MediaQueryList, "matchMedia");
            check(document.getElementById("c").getContext("2d") instanceof CanvasRenderingContext2D, "canvas2d");
            check(document.createNodeIterator(document.body) instanceof NodeIterator, "createNodeIterator");
            var mark = performance.mark("a");
            var meas = performance.measure("b", "a");
            check(mark instanceof PerformanceMark && mark instanceof PerformanceEntry, "perf.mark");
            check(meas instanceof PerformanceMeasure && meas instanceof PerformanceEntry, "perf.measure");
            check(Object.prototype.toString.call(location) === "[object Location]", "toString:Location");
            check(Object.prototype.toString.call(crypto.subtle) === "[object SubtleCrypto]", "toString:SubtleCrypto");

            console.log(failed.length === 0 ? "ok" : "fail:" + failed.join(","));
            "#,
        );
    }

    #[test]
    fn every_interface_inherits_from_its_parent() {
        let mut names = String::new();
        for (name, parent, ..) in super::IDL_WINDOW_INTERFACES {
            if let Some(parent) = parent {
                names.push_str(&format!("['{name}','{parent}'],"));
            }
        }
        let script = format!(
            r#"
            var failed = [];
            for (var [name, parent] of [{names}]) {{
                var child = globalThis[name], base = globalThis[parent];
                if (typeof child !== "function" || typeof base !== "function") continue;
                if (!base.prototype.isPrototypeOf(child.prototype)) failed.push(name);
            }}
            for (var [name, init] of [
                ["ClipboardEvent", {{}}], ["CompositionEvent", {{ data: "x" }}],
                ["TransitionEvent", {{ propertyName: "top" }}],
                ["ProgressEvent", {{ loaded: 3 }}], ["CloseEvent", {{ code: 1000 }}],
            ]) {{
                var event = new globalThis[name]("t", {{ ...init, cancelable: true }});
                event.preventDefault();
                var is_right = event instanceof globalThis[name] && event instanceof Event
                    && event.defaultPrevented && !event.isTrusted
                    && Object.keys(init).every(key => event[key] === init[key]);
                if (!is_right) failed.push("new " + name);
            }}
            console.log(failed.length === 0 ? "ok" : "fail:" + failed.join(","));
            "#
        );
        eval_core_check("<!doctype html><body></body>", &script);
    }
}
