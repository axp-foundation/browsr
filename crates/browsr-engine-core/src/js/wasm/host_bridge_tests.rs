//! Integration tests verifying `BrowserWasmHost` wiring inside `browsr-engine-core`.

use crate::dom::parse_html_chunked;
use crate::js::backend::JsLimits;
use crate::js::{FetchCacheMap, FrameJsRealm};

#[test]
fn wasm_errors_are_typed_objects() {
    let mut dom = parse_html_chunked("<!doctype html><body></body>");
    let mut realm = FrameJsRealm::new(1);
    let script = r#"
        var W = WebAssembly, bad = new Uint8Array([1, 2, 3]);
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

#[test]
fn wasm_module_custom_sections_returns_matching_array_buffers() {
    let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    let script = r#"
        var bytes = new Uint8Array([
            0x00,0x61,0x73,0x6d,0x01,0x00,0x00,0x00,
            0x00,0x0c,0x08,0x64,0x79,0x6c,0x69,0x6e,0x6b,0x2e,0x30,0x01,0x02,0x03,
            0x00,0x07,0x05,0x6f,0x74,0x68,0x65,0x72,0x09
        ]);
        var mod = new WebAssembly.Module(bytes);
        var hit = WebAssembly.Module.customSections(mod, "dylink.0");
        var miss = WebAssembly.Module.customSections(mod, "missing");
        var view = new Uint8Array(hit[0]);
        document.getElementById("out").textContent = [
            hit.length,
            hit[0] instanceof ArrayBuffer,
            Array.from(view).join(","),
            miss.length
        ].join("|");
    "#;
    realm
        .eval_script(
            &mut dom,
            script,
            JsLimits::default(),
            Some("https://example.test/"),
            None,
            &cache,
        )
        .expect("eval customSections");
    let out = dom
        .iter_slots()
        .find(|s| s.attr("id") == Some("out"))
        .expect("out div");
    assert_eq!(dom.text_content(out.slot_index), "1|true|1,2,3|0");
}

#[test]
fn wasm_export_supports_reentrant_call_through_js_import() {
    let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    let script = r#"
        var bytes = new Uint8Array([
            0x00,0x61,0x73,0x6d,0x01,0x00,0x00,0x00,
            0x01,0x06,0x01,0x60,0x01,0x7f,0x01,0x7f,
            0x02,0x0a,0x01,0x03,0x65,0x6e,0x76,0x02,0x63,0x62,0x00,0x00,
            0x03,0x02,0x01,0x00,
            0x07,0x09,0x01,0x05,0x65,0x6e,0x74,0x72,0x79,0x00,0x01,
            0x0a,0x19,0x01,0x17,0x00,
            0x20,0x00,0x41,0x00,0x4a,0x04,0x7f,
            0x20,0x00,0x41,0x01,0x6b,0x10,0x00,0x41,0x0a,0x6a,
            0x05,0x41,0x07,0x0b,0x0b
        ]);
        var mod = new WebAssembly.Module(bytes);
        var inst;
        inst = new WebAssembly.Instance(mod, {
            env: {
                cb: function(x) { return inst.exports.entry(x); }
            }
        });
        document.getElementById('out').textContent = String(inst.exports.entry(2));
    "#;
    realm
        .eval_script(
            &mut dom,
            script,
            JsLimits::default(),
            Some("https://example.test/"),
            None,
            &cache,
        )
        .expect("eval reentrant wasm");
    let out = dom
        .iter_slots()
        .find(|s| s.attr("id") == Some("out"))
        .expect("out div");
    assert_eq!(dom.text_content(out.slot_index), "27");
}

#[test]
fn wasm_exported_function_metadata_bind_isolation_and_table_identity() {
    let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    let script = r#"
        var W = new Uint8Array([
            0,0x61,0x73,0x6d,1,0,0,0,
            1,6,1,0x60,1,0x7f,1,0x7f,
            3,2,1,0,
            7,5,1,1,0x66,0,0,
            0x0a,6,1,4,0,0x20,0,0x0b
        ]);
        var results = [];
        var i = new WebAssembly.Instance(new WebAssembly.Module(W));
        results.push('call=' + (i.exports.f(5) === 5));
        results.push('name=' + i.exports.f.name);
        results.push('length=' + i.exports.f.length);
        var nd = Object.getOwnPropertyDescriptor(i.exports.f, 'name');
        var ld = Object.getOwnPropertyDescriptor(i.exports.f, 'length');
        results.push('nameDesc=' + (nd.writable === false && nd.enumerable === false && nd.configurable === true));
        results.push('lenDesc=' + (ld.writable === false && ld.enumerable === false && ld.configurable === true));
        results.push('same=' + (i.exports.f === i.exports.f));
        var newErr = '';
        try { new i.exports.f(); } catch (e) { newErr = e.name; }
        results.push('new=' + newErr);
        results.push('toString=' + String(i.exports.f));

        var b = Function.prototype.bind;
        var n = 0;
        Function.prototype.bind = function() { n++; return b.apply(this, arguments); };
        try { new WebAssembly.Instance(new WebAssembly.Module(W)); } finally { Function.prototype.bind = b; }
        results.push('bindPatched=' + n);

        delete Function.prototype.bind;
        var bindDeletedVal = -1;
        try { bindDeletedVal = new WebAssembly.Instance(new WebAssembly.Module(W)).exports.f(7); }
        finally { Object.defineProperty(Function.prototype, 'bind', { value: b, writable: true, configurable: true }); }
        results.push('bindDeleted=' + bindDeletedVal);

        var tb = new WebAssembly.Table({ initial: 1, element: 'anyfunc' });
        tb.set(0, i.exports.f);
        results.push('tableSetGet=' + (tb.get(0) === i.exports.f));
        results.push('tablePrevLen=' + tb.grow(2, i.exports.f));
        results.push('tableGrow1=' + (tb.get(1) === i.exports.f));
        results.push('tableGrow2=' + (tb.get(2) === i.exports.f));
        var badSet = '';
        try { tb.set(0, function() {}); } catch (e) { badSet = e.name; }
        results.push('badSet=' + badSet);
        var badGrow = '';
        try { tb.grow(1, function() {}); } catch (e) { badGrow = e.name; }
        results.push('badGrow=' + badGrow);

        document.getElementById('out').textContent = results.join('|');
    "#;
    realm
        .eval_script(
            &mut dom,
            script,
            JsLimits::default(),
            Some("https://example.test/"),
            None,
            &cache,
        )
        .expect("eval wasm exported function checks");
    let out = dom
        .iter_slots()
        .find(|s| s.attr("id") == Some("out"))
        .expect("out div");
    assert_eq!(
        dom.text_content(out.slot_index),
        [
            "call=true",
            "name=0",
            "length=1",
            "nameDesc=true",
            "lenDesc=true",
            "same=true",
            "new=TypeError",
            "toString=function 0() { [native code] }",
            "bindPatched=0",
            "bindDeleted=7",
            "tableSetGet=true",
            "tablePrevLen=1",
            "tableGrow1=true",
            "tableGrow2=true",
            "badSet=TypeError",
            "badGrow=TypeError",
        ]
        .join("|")
    );
}
