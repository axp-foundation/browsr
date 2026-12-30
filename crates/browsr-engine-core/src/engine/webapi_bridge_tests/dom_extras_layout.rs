//! Computed-style, `innerText`, `getClientRects`, and element metric tests requiring `browsr-engine-core` hooks.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use ecmar::Realm;

use crate::dom::{NodeSlot, SlabDom, parse_html_chunked};
use crate::engine::dom_hooks::ensure_dom_hooks;
use crate::js::cssom_sheet::install_cssom_and_geometry_apis;
use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};
use crate::js::ecmar_rt::make_vm_config;
use crate::js::element::dom_prototypes;
use crate::js::layout_bridge::inner_text;
use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits, execute_document_scripts};

fn setup_realm(html: &str) -> (Realm, Rc<RefCell<DomBridgeState>>) {
    ensure_dom_hooks();
    let dom = parse_html_chunked(html);
    let state = Rc::new(RefCell::new(DomBridgeState::new(
        dom,
        JsLimits::default(),
        Some("http://127.0.0.1:8080/".to_owned()),
        FetchCacheMap::default(),
        HashMap::new(),
        HashMap::new(),
    )));
    let mut realm = Realm::with_config(make_vm_config(JsLimits::default())).unwrap();
    let vm = realm.vm_mut();
    let window = install_dom_globals(vm, Rc::clone(&state)).unwrap();
    let doc = vm
        .get_global("document")
        .and_then(|v| v.as_handle())
        .unwrap();
    let el_proto = dom_prototypes(vm).unwrap().element_proto;
    install_cssom_and_geometry_apis(vm, window, doc, el_proto).unwrap();
    (realm, state)
}

fn text_of(dom: &SlabDom, id: &str) -> String {
    let slot = dom
        .iter_slots()
        .find(|s| s.attr("id") == Some(id))
        .expect("element present")
        .slot_index;
    dom.text_content(slot)
}

#[test]
fn get_computed_style_resolves_insets_for_static_none_and_absolute() {
    let html = r#"<!doctype html><html><head><style>
        #st { position: static; top: 50%; right: 3px; }
        #hid { display: none; position: absolute; top: 50%; left: 10px; }
        #cb { position: relative; width: 200px; height: 100px; }
        #abs { position: absolute; top: 10px; left: 25%; width: 50px; height: 20px; }
    </style></head><body>
        <div id="st"></div>
        <div id="hid"></div>
        <div id="cb"><div id="abs"></div></div>
    </body></html>"#;
    let (mut realm, _state) = setup_realm(html);
    let out = realm
        .eval(
            r#"
            var st = window.getComputedStyle(document.getElementById("st"));
            var hid = window.getComputedStyle(document.getElementById("hid"));
            var abs = window.getComputedStyle(document.getElementById("abs"));
            [
                st.top, st.right, st.bottom, st.left,
                hid.top, hid.right, hid.bottom, hid.left,
                abs.top, abs.left, abs.right !== "", abs.bottom !== "",
            ].join("|");
            "#,
        )
        .unwrap();
    assert_eq!(
        realm.format_value(out),
        "50%|3px|auto|auto|50%|auto|auto|10px|10px|50px|true|true"
    );
}

#[test]
fn get_computed_style_insets_auto_after_pixels() {
    let html = r#"<!doctype html><html><head><style>
        #fixed { position: absolute; width: 344px; height: 172px; padding: 64px 128px; border-width: 128px 256px; border-style: solid; margin: 256px 512px; transform: scale(1); visibility: hidden; }
        #cb { position: relative; width: 368px; height: 184px; padding: 8px 16px; border-width: 16px 32px; border-style: solid; margin: 32px 64px; }
        #inflow { width: 200px; height: 100px; padding: 1px 2px; border-width: 2px 4px; border-style: solid; margin: 4px 8px; }
    </style></head><body>
        <div id="fixed"><div id="cb"><div id="inflow"><div id="test"></div></div></div></div>
    </body></html>"#;
    let (mut realm, _state) = setup_realm(html);
    let out = realm
        .eval(
            r#"
            var t = document.getElementById("test");
            var cb = document.getElementById("cb");
            function probe(touchCb) {
                var res = [];
                function run(decls) {
                    t.style.cssText = "position: absolute; " + decls;
                    if (touchCb) cb.style.cssText = "";
                    var cs = getComputedStyle(t);
                    res.push(cs.top + "," + cs.bottom);
                    t.style.cssText = "";
                    if (touchCb) cb.style.cssText = "";
                }
                run("top: 1px; left: 2px; bottom: 3px; right: 4px;");
                run("top: auto; left: auto; bottom: 3px; right: 4px;");
                run("top: 1px; left: 2px; bottom: auto; right: auto;");
                run("top: auto; left: auto; bottom: auto; right: auto;");
                return res.join("|");
            }
            "noCb=" + probe(false) + " withCb=" + probe(true);
            "#,
        )
        .unwrap();
    assert_eq!(
        realm.format_value(out),
        "noCb=1px,3px|197px,3px|1px,199px|15px,185px withCb=1px,3px|197px,3px|1px,199px|15px,185px"
    );
}

#[test]
fn get_computed_style_width_auto_flex_item_uses_laid_out_width() {
    let html = r#"<!doctype html><html><head><style>
        #nav { display: flex; width: 400px; }
        #a { flex: 0 0 60px; padding: 0 5px; }
        #b { flex: 1; }
        #hidden { display: none; }
    </style></head><body>
        <div id="nav"><div id="a">one</div><div id="b">two</div></div>
        <div id="hidden"></div>
    </body></html>"#;
    let (mut realm, _state) = setup_realm(html);
    let out = realm
        .eval(
            r#"
            var a = window.getComputedStyle(document.getElementById("a"));
            var b = window.getComputedStyle(document.getElementById("b"));
            var h = window.getComputedStyle(document.getElementById("hidden"));
            [a.width, b.width, h.width, h.height].join("|");
            "#,
        )
        .unwrap();
    assert_eq!(realm.format_value(out), "60px|330px|auto|auto");
}

#[test]
fn get_computed_style_resolves_auto_margins_with_floats() {
    let html = r#"<!doctype html><html><head><style>
        .container { display: flow-root; width: 100px; padding: 5px; box-sizing: border-box; }
        .box { display: flow-root; width: 40px; height: 10px; }
        .float { float: right; width: 20px; height: 40px; }
    </style></head><body>
        <div class="container">
            <div class="float"></div>
            <div id="b1" class="box" style="margin: auto;"></div>
            <div id="b2" class="box" style="margin-left: auto;"></div>
            <div id="b3" class="box" style="margin-right: auto;"></div>
        </div>
        <div class="container" style="direction: rtl;">
            <div class="float"></div>
            <div id="b4" class="box" style="margin: auto;"></div>
            <div id="b5" class="box" style="margin-left: auto;"></div>
            <div id="b6" class="box" style="margin-right: auto;"></div>
        </div>
    </body></html>"#;
    let (mut realm, _state) = setup_realm(html);
    let out = realm
        .eval(
            r#"
            ["b1", "b2", "b3", "b4", "b5", "b6"].map(id => {
                var cs = window.getComputedStyle(document.getElementById(id));
                return cs.marginLeft + "," + cs.marginRight;
            }).join("|");
            "#,
        )
        .unwrap();
    assert_eq!(
        realm.format_value(out),
        "15px,35px|30px,0px|0px,50px|15px,35px|30px,0px|0px,50px"
    );
}

#[test]
fn get_computed_style_clamps_input_range_inline_size() {
    let html = r#"<!doctype html><html><body><input type="range" id="input"></body></html>"#;
    let (mut realm, _state) = setup_realm(html);
    let out = realm
        .eval(
            r#"
            var input = document.getElementById("input");
            ["horizontal-tb", "vertical-lr", "vertical-rl", "sideways-lr", "sideways-rl"].map(wm => {
                input.style = "";
                input.style.writingMode = wm;
                input.style.inlineSize = "10px";
                var prop = wm === "horizontal-tb" ? "width" : "height";
                var a = window.getComputedStyle(input)[prop];
                input.style.maxInlineSize = "8px";
                var b = window.getComputedStyle(input)[prop];
                input.style.minInlineSize = "15px";
                var c = window.getComputedStyle(input)[prop];
                return a + "," + b + "," + c;
            }).join("|");
            "#,
        )
        .unwrap();
    assert_eq!(
        realm.format_value(out),
        "10px,8px,15px|10px,8px,15px|10px,8px,15px|10px,8px,15px|10px,8px,15px"
    );
}

#[test]
fn checked_toggle_updates_sibling_transform_after_prior_layout() {
    let html = r#"<!doctype html><html><head><style>
        :root { --sb-w: 300px; }
        .wrap { position: relative; }
        #toggle:not(:checked) ~ .sidebar { transform: translateX(calc(0px - var(--sb-w))); }
        .sidebar { position: fixed; left: 0; top: 0; width: var(--sb-w); height: 200px; }
    </style></head><body><div class="wrap">
        <input type="checkbox" id="toggle">
        <nav id="sb" class="sidebar">Menu</nav>
    </div></body></html>"#;
    let (mut realm, _state) = setup_realm(html);
    let out = realm
        .eval(
            r#"
            const cw = document.body.clientWidth;
            const beforeX = document.getElementById('sb').getBoundingClientRect().x;
            document.getElementById('toggle').checked = true;
            const afterX = document.getElementById('sb').getBoundingClientRect().x;
            [cw >= 1080, beforeX, afterX].join('|');
            "#,
        )
        .unwrap();
    assert_eq!(realm.format_value(out), "true|-300|0");
}

#[test]
fn dom_extras_support_match_media_style_class_name_inner_html_and_append() {
    ensure_dom_hooks();
    let mut dom = parse_html_chunked(
        r#"<!doctype html><html><body><div id="box"></div><div id="out"></div></body></html>"#,
    );
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    realm
        .eval_script(
            &mut dom,
            r##"
            var box = document.getElementById("box");
            box.className = "alpha beta";
            box.style.backgroundColor = "red";
            box.innerHTML = "<span id='s'>hi</span>";
            var extra = document.createElementNS("http://www.w3.org/2000/svg", "svg");
            extra.setAttributeNS("http://www.w3.org/1999/xlink", "xlink:href", "#r");
            extra.setAttribute("width", "0");
            extra.setAttribute("height", "0");
            box.append(" ", extra);
            var m1 = window.matchMedia("(orientation: landscape)").matches;
            var m2 = window.matchMedia("(max-width: 760px)").matches;
            var bg = box.style.backgroundColor;
            var rect = box.getBoundingClientRect();
            var rects = box.getClientRects();
            var detached = document.createElement("div");
            var hidden = document.createElement("div");
            hidden.setAttribute("style", "display: none");
            document.body.appendChild(hidden);
            var rectChecks = rects.length === 1 && rects[0].width === rect.width && rects[0].height === rect.height && detached.getClientRects().length === 0 && hidden.getClientRects().length === 0;
            var out = [box.className, bg, m1, m2, !!document.documentElement, !!box.firstChild, rect.width, Math.round(rect.height * 10) / 10, rectChecks].join("|");
            document.getElementById("out").textContent = out;
            "##,
            JsLimits::default(),
            Some("http://127.0.0.1:8080/index.html"),
            None,
            &cache,
        )
        .expect("eval dom extras");
    let out_text = text_of(&dom, "out");
    let parts: Vec<&str> = out_text.split('|').collect();
    assert_eq!(parts.len(), 9, "unexpected output: {out_text}");
    assert_eq!(
        &parts[..7],
        ["alpha beta", "red", "true", "false", "true", "true", "1264"]
    );
    let rect_h: f64 = parts[7].parse().expect("rect height f64");
    assert!(
        (rect_h - 18.0).abs() < 1.0,
        "expected measured single-line height ~18px (Liberation Serif normal at 16px), got {rect_h}"
    );
    assert_eq!(parts[8], "true");
}

#[test]
fn html_element_inner_text_skips_hidden_and_separates_blocks() {
    ensure_dom_hooks();
    let mut dom = parse_html_chunked(
        r#"<!doctype html><html><body><div id="src"><h1>Title</h1><p>one<br>two</p><script>bad()</script><style>.x{}</style><noscript>nojs</noscript><template><span>tpl</span></template><span hidden>secret</span></div><div id="dst"></div></body></html>"#,
    );
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    realm
        .eval_script(
            &mut dom,
            r#"
            var src = document.getElementById("src");
            var dst = document.getElementById("dst");
            dst.innerText = src.innerText;
            "#,
            JsLimits::default(),
            Some("http://127.0.0.1:8080/index.html"),
            None,
            &cache,
        )
        .expect("eval innerText");
    let dst_slot = dom
        .iter_slots()
        .find(|s| s.attr("id") == Some("dst"))
        .expect("dst div");
    assert_eq!(inner_text(&dom, dst_slot.slot_index), "Title\n\none\ntwo");
    let br_count = dst_slot
        .children
        .iter()
        .filter(|&&idx| dom.get(idx).and_then(NodeSlot::tag) == Some("br"))
        .count();
    assert_eq!(br_count, 3);
}

#[test]
fn dom_rect_list_is_iterable_and_collapses_source_newlines() {
    ensure_dom_hooks();
    let mut dom = parse_html_chunked(
        r#"<!doctype html><html><body>
            <span id="single">
             test test
            </span>
            <span id="multiple">
             test
             test
            </span>
            <span id="pre" style="white-space: pre">
             line1
             line2
            </span>
            <script>
            var single = document.getElementById("single").getClientRects();
            var multi = document.getElementById("multiple").getClientRects();
            var pre = document.getElementById("pre").getClientRects();
            var iterCount = 0;
            for (var r of single) { iterCount++; }
            console.log([
                single.length,
                multi.length,
                pre.length,
                iterCount,
                typeof single[Symbol.iterator]
            ].join("|"));
            </script>
        </body></html>"#,
    );
    let out = execute_document_scripts(&mut dom, JsLimits::default()).expect("eval dom_rect_list");
    assert_eq!(out.console_logs, vec!["1|1|3|1|function"]);
}

#[test]
fn svg_client_dimensions_use_computed_layout_metrics() {
    ensure_dom_hooks();
    let mut dom = parse_html_chunked(
        r#"<!doctype html><html><head><style>
            .block { display: block; width: 400px; height: 400px; border: 2px solid black; }
            svg { background: teal; height: max-content; }
        </style></head><body>
            <div class="block"><svg id="s1"></svg></div>
            <div class="block"><svg id="s2" width="40" viewBox="0 0 4 1"></svg></div>
            <div class="block"><svg id="s3" height="40" viewBox="0 0 4 1"></svg></div>
            <div class="block"><svg id="s4" width="40" height="40" viewBox="0 0 4 1"></svg></div>
            <div class="block"><svg id="s5" viewBox="0 0 4 1"></svg></div>
            <script>
            var ids = ["s1", "s2", "s3", "s4", "s5"];
            var out = ids.map(function (id) {
                var el = document.getElementById(id);
                return el.clientWidth + "x" + el.clientHeight;
            });
            console.log(out.join("|"));
            </script>
        </body></html>"#,
    );
    let out =
        execute_document_scripts(&mut dom, JsLimits::default()).expect("eval svg client metrics");
    assert_eq!(out.console_logs, vec!["300x150|40x10|160x40|40x40|400x100"]);
}

#[test]
fn element_and_html_element_standard_members() {
    ensure_dom_hooks();
    let mut dom = parse_html_chunked(
        r#"<!doctype html><html><body>
            <div id="host" slot="header"><span>hi</span><svg><circle></circle></svg></div>
            <div id="hid" style="display:none"></div>
            <div id="pop" popover></div>
            <img id="img" src="a.png">
            <div id="out"></div>
        </body></html>"#,
    );
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    realm
        .eval_script(
            &mut dom,
            r##"
            var host = document.getElementById("host");
            host.setAttributeNS("http://www.w3.org/1999/xlink", "xlink:href", "#x");
            var nsVal = host.getAttributeNS("http://www.w3.org/1999/xlink", "href");
            var nsHas = host.hasAttributeNS("http://www.w3.org/1999/xlink", "href");
            host.removeAttributeNS("http://www.w3.org/1999/xlink", "href");
            var nsRemoved = !host.hasAttributeNS("http://www.w3.org/1999/xlink", "href");
            var attr = document.createAttribute("data-k");
            attr.value = "v1";
            host.setAttributeNode(attr);
            var attrOk = host.getAttributeNode("data-k").value === "v1";
            var circles = host.getElementsByTagNameNS("http://www.w3.org/2000/svg", "circle").length;
            var p = document.createElement("p");
            host.insertAdjacentElement("beforeend", p);
            var badPos = false;
            try { host.insertAdjacentElement("nope", p); } catch (e) { badPos = e.name === "SyntaxError"; }
            var sr = host.attachShadow({ mode: "open" });
            sr.innerHTML = "<b>s</b>";
            var ghtml = host.getHTML({ serializableShadowRoots: true }).indexOf("shadowrootmode=\"open\"") !== -1;
            host.setAttribute("style", "width:20px;height:20px;overflow:hidden");
            sr.innerHTML = "<div style='width:200px;height:200px'></div>";
            host.scrollLeft = 42;
            host.scrollTop = 17;
            var vis = host.checkVisibility() && !document.getElementById("hid").checkVisibility() && !document.createElement("div").checkVisibility();
            var drag = document.getElementById("img").draggable && !host.draggable;
            var spell = host.spellcheck;
            host.spellcheck = false;
            var pop = document.getElementById("pop");
            var events = [];
            pop.addEventListener("beforetoggle", function(e) { events.push("b:" + e.oldState + "->" + e.newState); });
            pop.addEventListener("toggle", function(e) { events.push("t:" + e.oldState + "->" + e.newState); });
            pop.showPopover();
            pop.togglePopover(false);
            var popNo = false;
            try { host.showPopover(); } catch (e) { popNo = e.name === "NotSupportedError"; }
            var customHost = document.createElement("my-host");
            var internals = customHost.attachInternals();
            internals.states.add("active");
            var intDup = false;
            try { customHost.attachInternals(); } catch (e) { intDup = e.name === "NotSupportedError"; }
            var intNonCustom = false;
            try { host.attachInternals(); } catch (e) { intNonCustom = e.name === "NotSupportedError"; }
            document.getElementById("out").textContent = [
                host.slot, nsVal, nsHas, nsRemoved, attrOk, circles, badPos, ghtml,
                host.scrollLeft, host.scrollTop, vis, drag, spell, host.spellcheck,
                pop.popover, events.join(","), popNo,
                internals.shadowRoot === null, internals.states.has("active"), intDup && intNonCustom
            ].join("|");
            "##,
            JsLimits::default(),
            Some("http://127.0.0.1:8080/index.html"),
            None,
            &cache,
        )
        .expect("eval standard members");
    assert_eq!(
        text_of(&dom, "out"),
        "header|#x|true|true|true|1|true|true|42|17|true|true|true|false|auto|b:closed->open,b:open->closed|true|true|true|true"
    );
}
