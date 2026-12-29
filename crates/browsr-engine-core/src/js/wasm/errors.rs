//! `WebAssembly.CompileError`, `WebAssembly.LinkError`, and `WebAssembly.RuntimeError`.

use ecmar::{EcmaResult, HeapKind, Vm};

use crate::js::dom_exception::NamedErrorCtors;

const NAMES: [&str; 3] = ["CompileError", "LinkError", "RuntimeError"];

const INSTALL: &str = r#"(function (ns, base) {
    ["CompileError", "LinkError", "RuntimeError"].forEach(function (name) {
        var ctor = { [name]: function (message, options) {
            var err = new base(message, options);
            Object.setPrototypeOf(err, new.target ? new.target.prototype : proto);
            delete err.name;
            return err;
        } }[name];
        var hidden = function (value) { return { value: value, writable: true, configurable: true }; };
        var proto = Object.create(base.prototype, {
            constructor: hidden(ctor), name: hidden(name), message: hidden("")
        });
        Object.setPrototypeOf(ctor, base);
        Object.defineProperty(ctor, "prototype", { value: proto, writable: false });
        Object.defineProperty(ctor, "length", { value: 1, configurable: true });
        Object.defineProperty(ns, name, hidden(ctor));
    });
})(WebAssembly, Error);"#;

/// Install the error classes and register them for named native errors.
pub(super) fn install_wasm_error_ctors(vm: &mut Vm) -> EcmaResult<()> {
    vm.eval_source(INSTALL)?;
    let Some(ns) = vm.get_global("WebAssembly") else {
        return Ok(());
    };
    let mut ctors = Vec::with_capacity(NAMES.len());
    for name in NAMES {
        if let Some(h) = vm.get_property(ns, name)?.as_handle()
            && h.kind() == HeapKind::Function
        {
            crate::js::internal_roots::pin_realm_gc_root(vm, h);
            ctors.push((name, h));
        }
    }
    crate::js::internal_roots::set_realm_state(vm, NamedErrorCtors(ctors));
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn wasm_errors_are_typed_objects() {
        let mut dom = parse_html_chunked("<!doctype html><body></body>");
        let mut realm = FrameJsRealm::new(1);
        let script = r#"
            var W = WebAssembly, bad = new Uint8Array([1, 2, 3]);
            // (func (export "f") unreachable)
            var trap = new Uint8Array([0,0x61,0x73,0x6d,1,0,0,0, 1,4,1,0x60,0,0, 3,2,1,0,
                7,5,1,1,0x66,0,0, 0x0a,5,1,3,0,0,0x0b]);
            function show(e, C) {
                return [e instanceof C, e instanceof Error, e.name, e.message.length > 0].join();
            }
            try { new W.Module(bad); } catch (e) { console.log(show(e, W.CompileError)); }
            try { new W.Instance(new W.Module(trap)).exports.f(); } catch (e) { console.log(show(e, W.RuntimeError)); }
            class Sub extends W.LinkError {}
            console.log(show(new Sub("m"), Sub) + "," + String(W.LinkError("x")));
            W.compile(bad).catch(function (e) { console.log(show(e, W.CompileError)); });
            W.instantiate(bad).catch(function (e) { console.log(show(e, W.CompileError)); });
        "#;
        let outcome = realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &FetchCacheMap::default(),
            )
            .expect("eval wasm errors");
        assert_eq!(
            outcome.console_logs,
            [
                "true,true,CompileError,true",
                "true,true,RuntimeError,true",
                "true,true,LinkError,true,LinkError: x",
                "true,true,CompileError,true",
                "true,true,CompileError,true",
            ]
        );
    }
}
