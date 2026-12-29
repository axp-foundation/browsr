//! `WebAssembly.CompileError`, `WebAssembly.LinkError`, and `WebAssembly.RuntimeError`.

use ecmar::{EcmaResult, HeapKind, Vm};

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
            crate::host::pin_gc_root(vm, h);
            ctors.push((name, h));
        }
    }
    crate::host::register_error_ctors(vm, ctors);
    Ok(())
}
