//! Animations, pseudo-element geometry, and CSSOM layout tests requiring `browsr-engine-core` hooks.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use ecmar::Realm;

use crate::dom::{SlabDom, parse_html_chunked};
use crate::engine::dom_hooks::ensure_dom_hooks;
use crate::js::cssom_sheet::install_cssom_and_geometry_apis;
use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};
use crate::js::ecmar_rt::make_vm_config;
use crate::js::element::dom_prototypes;
use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

fn run_eval(html: &str, script: &str) -> (SlabDom, Vec<String>) {
    ensure_dom_hooks();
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
        .expect("eval script");
    (dom, outcome.console_logs)
}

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

#[test]
fn reflow_between_style_probes_preserves_transition_start() {
    let (_, logs) = run_eval(
        r#"<html><head><style>
            .t { opacity: 0; }
            .t.to { opacity: 1; }
            .t.how { transition: all 2s linear 0s; }
        </style></head><body><div class="t" id="box">hi</div></body></html>"#,
        r#"
        const el = document.getElementById("box");
        el.offsetWidth;
        const from = getComputedStyle(el).getPropertyValue("opacity");
        el.classList.add("to");
        el.offsetWidth;
        const to = getComputedStyle(el).getPropertyValue("opacity");
        el.classList.remove("to");
        el.offsetWidth;
        el.classList.add("how");
        el.offsetWidth;
        el.classList.add("to");
        const start = getComputedStyle(el).getPropertyValue("opacity");
        const anims = document.getAnimations();
        console.log("from:" + from + "|to:" + to + "|start:" + start + "|count:" + anims.length);
        "#,
    );
    assert_eq!(logs, vec!["from:0|to:1|start:0|count:1"]);
}

#[test]
fn height_allow_discrete_transition_holds_from_value() {
    let (_, logs) = run_eval(
        r#"<html><head><style>
            .parent { height: 200px; }
            .target { width: 100px; height: 10px; display: inline-block; }
        </style></head><body><div class="parent">
            <div class="target" id="t1"></div>
            <div class="target" id="t2"></div>
            <div class="target" id="t3"></div>
            <div class="target" id="t4"></div>
        </div></body></html>"#,
        r#"
        function probe(id, from, to, easing, prop) {
            const el = document.getElementById(id);
            el.style.setProperty("height", from);
            const f = getComputedStyle(el).getPropertyValue("height");
            el.style.transitionDuration = "100s";
            el.style.transitionDelay = "-50s";
            el.style.transitionTimingFunction = easing;
            el.style.transitionProperty = prop;
            el.style.transitionBehavior = "allow-discrete";
            el.style.setProperty("height", to);
            const r = getComputedStyle(el).getPropertyValue("height");
            return f + "->" + r;
        }
        const bNeg = (8 * -0.3 - 1) / 6;
        const bPos = (8 * 0.3 - 1) / 6;
        const r1 = probe("t1", "initial", "20px", "cubic-bezier(0, " + bNeg + ", 1, " + bNeg + ")", "height");
        const r2 = probe("t2", "max-content", "stretch", "steps(1, end)", "height");
        const r3 = probe("t3", "fit-content", "20px", "cubic-bezier(0, " + bPos + ", 1, " + bPos + ")", "all");
        const r4 = probe("t4", "unset", "20px", "steps(1, end)", "all");
        console.log("t1:" + r1 + "|t2:" + r2 + "|t3:" + r3 + "|t4:" + r4);
        "#,
    );
    assert_eq!(
        logs,
        vec!["t1:0px->0px|t2:0px->0px|t3:0px->0px|t4:0px->0px"]
    );
}

#[test]
fn web_animation_height_neutral_auto_flips_discretely() {
    let (_, logs) = run_eval(
        r#"<html><head><style>
            .target { width: 100px; height: auto; display: inline-block; }
        </style></head><body><div class="target" id="t"></div></body></html>"#,
        r#"
        const el = document.getElementById("t");
        const samples = [0.3, 0.5, 0.6, 1.5].map((at) => {
            const b = (8 * at - 1) / 6;
            const easing = at === 0.5 ? "linear" : "cubic-bezier(0, " + b + ", 1, " + b + ")";
            const a = el.animate([{ offset: 1, height: "100px" }], {
                fill: "forwards",
                duration: 100000,
                easing,
            });
            a.pause();
            a.currentTime = 50000;
            const v = getComputedStyle(el).getPropertyValue("height");
            a.cancel();
            return v;
        });
        console.log(samples.join(","));
        "#,
    );
    assert_eq!(logs, vec!["0px,100px,100px,100px"]);
}

#[test]
fn pseudo_validation_caching_and_geometry_edge_cases() {
    let (_, logs) = run_eval(
        r#"<!doctype html><html><head><style>
            #none::before { content: "x"; display: none; }
            #empty::before { content: ""; display: block; width: 10px; height: 10px; }
            #hidden::before { content: "h"; visibility: hidden; display: block; width: 20px; height: 15px; }
            #zero::before { content: ""; display: block; width: 0; height: 0; }
            #plain {}
        </style></head><body>
            <div id="plain"></div>
            <div id="none"></div>
            <div id="empty"></div>
            <div id="hidden"></div>
            <div id="zero"></div>
        </body></html>"#,
        r#"
        var plain = document.getElementById("plain");
        var none = document.getElementById("none");
        var empty = document.getElementById("empty");
        var hidden = document.getElementById("hidden");
        var zero = document.getElementById("zero");
        var p1 = plain.pseudo("::before");
        var p2 = plain.pseudo("::before");
        console.log(
            plain.pseudo("before") === null,
            plain.pseudo(":before") === null,
            plain.pseudo("::nonexistent") === null,
            p1 !== null && p1 === p2,
            p1.type === "::before" && p1.element === plain,
            p1.getBoxQuads().length,
            p1.getBoxQuads(null).length,
            p1.getBoxQuads(undefined).length,
            p1.getBoxQuads({}).length,
            none.pseudo("::before").getBoxQuads().length,
            empty.pseudo("::before").getBoxQuads().length,
            hidden.pseudo("::before").getBoxQuads().length,
            zero.pseudo("::before").getBoxQuads().length,
            p1.convertPointFromNode({ x: 1, y: 2, z: 3, w: 4 }, plain).z,
            p1.convertPointFromNode({ x: 1, y: 2, z: 3, w: 4 }, plain).w
        );
        "#,
    );
    assert_eq!(logs, vec!["true true true true true 0 0 0 0 0 1 1 1 3 4"]);
}

#[test]
fn pseudo_convert_quad_rect_and_relative_to() {
    let (_, logs) = run_eval(
        r#"<!doctype html><html><head><style>
            body { margin: 0; }
            #host::before { content: ""; display: block; width: 40px; height: 20px; }
            #other { width: 100px; height: 50px; }
        </style></head><body>
            <div id="host"></div>
            <div id="other"></div>
        </body></html>"#,
        r#"
        var host = document.getElementById("host");
        var other = document.getElementById("other");
        var pb = host.pseudo("::before");
        var qDoc = pb.getBoxQuads({ relativeTo: document });
        var qEl = pb.getBoxQuads({ relativeTo: other });
        var qSelf = pb.getBoxQuads({ relativeTo: pb });
        var cvQuad = pb.convertQuadFromNode(DOMQuad.fromRect({ x: 0, y: 0, width: 10, height: 10 }), host);
        var cvRect = pb.convertRectFromNode({ x: 0, y: 0, width: 10, height: 10 }, host);
        console.log(
            qDoc.length,
            qEl.length,
            qSelf.length === 1 && qSelf[0].p1.x === 0 && qSelf[0].p1.y === 0,
            cvQuad.p3.x === 10 && cvQuad.p3.y === 10,
            cvRect.p3.x === 10 && cvRect.p3.y === 10
        );
        "#,
    );
    assert_eq!(logs, vec!["1 1 true true true"]);
}

#[test]
fn layout_geometry_and_hit_testing() {
    let (mut realm, _state) = setup_realm(
        r#"<!doctype html><html><body style="margin:0;padding:0;">
            <div id="p" style="position:relative;left:20px;top:10px;width:200px;height:100px;border:4px solid #000;">
                <div id="c" style="position:absolute;left:30px;top:15px;width:260px;height:180px;"></div>
            </div>
        </body></html>"#,
    );
    let out = realm
        .eval(
            r#"
            var p = document.getElementById("p");
            var c = document.getElementById("c");
            var r = p.getBoundingClientRect();
            var hit = document.elementFromPoint(40, 30);
            var stack = document.elementsFromPoint(40, 30);
            [
                r.width, r.height,
                p.clientWidth, p.clientHeight,
                p.clientTop, p.clientLeft,
                c.offsetParent === p,
                p.scrollWidth >= 260,
                hit !== null,
                stack.length >= 2
            ].join("|");
            "#,
        )
        .unwrap();
    assert_eq!(
        realm.format_value(out),
        "208|108|200|100|4|4|true|true|true|true"
    );
}

#[test]
fn flex_column_full_height_map_client_height() {
    let (mut realm, _state) = setup_realm(
        r#"<!doctype html><html><head><style>
            html, body { height: 100%; margin: 0; }
            body { display: flex; flex-direction: column; }
            #header { height: 55px; }
            #map { flex-grow: 1; }
        </style></head><body>
            <div id="header"></div>
            <div id="map"></div>
        </body></html>"#,
    );
    let out = realm
        .eval(
            r#"
            var map = document.getElementById("map");
            var detached = document.createElement("div");
            detached.setAttribute("width", "500");
            detached.setAttribute("height", "400");
            var dr = detached.getBoundingClientRect();
            [map.clientHeight > 600, dr.width, dr.height].join("|");
            "#,
        )
        .unwrap();
    assert_eq!(realm.format_value(out), "true|0|0");
}

#[test]
fn style_sheet_disabled_updates_cascade_and_layout_consistently() {
    let (mut realm, state) = setup_realm(
        r#"<!doctype html><style id=a>p{color:red}</style><style id=b>p{background:#000;font-size:40px}</style><p id=t>disabled sheets</p>"#,
    );
    let p_slot = state
        .borrow()
        .dom
        .iter_slots()
        .find(|n| n.attr("id") == Some("t"))
        .unwrap()
        .slot_index;
    let before = realm
        .eval(
            r#"
            var s0 = getComputedStyle(document.getElementById('t'));
            [s0.color, s0.backgroundColor, s0.fontSize, document.styleSheets.length].join('|');
            "#,
        )
        .unwrap();
    assert_eq!(
        realm.vm_mut().format_value(before),
        "rgb(255, 0, 0)|rgb(0, 0, 0)|40px|2"
    );

    let after = realm
        .eval(
            r#"
            document.getElementById('b').sheet.disabled = true;
            var s1 = getComputedStyle(document.getElementById('t'));
            [s1.color, s1.backgroundColor, s1.fontSize, document.styleSheets.length].join('|');
            "#,
        )
        .unwrap();
    assert_eq!(
        realm.vm_mut().format_value(after),
        "rgb(255, 0, 0)|rgba(0, 0, 0, 0)|16px|2"
    );

    let layout_style =
        crate::js::doc_layout_runtime::with_doc_styles(realm.vm_mut(), None, |_dom, styles| {
            styles.get(&p_slot).map(|s| (s.font_size, s.background))
        })
        .unwrap()
        .flatten();
    assert_eq!(layout_style, Some((16.0, None)));

    let reenabled = realm
        .eval(
            r#"
            document.getElementById('b').sheet.disabled = false;
            getComputedStyle(document.getElementById('t')).fontSize;
            "#,
        )
        .unwrap();
    assert_eq!(realm.vm_mut().format_value(reenabled), "40px");
}

#[test]
fn nested_sticky_offset_top_tracks_scroller_scroll_top() {
    let (mut realm, _state) = setup_realm(
        r#"<!doctype html><html><head><style>
            body { margin: 0; }
            #scroller { position: relative; width: 100px; height: 200px; overflow: hidden; }
            #contents { height: 500px; width: 100%; }
            #prepadding { height: 100px; width: 100%; }
            #container { height: 300px; width: 100%; }
            #filler { height: 100px; width: 100%; }
            #outer { position: sticky; top: 50px; height: 100px; width: 100%; }
            #inner { position: sticky; top: 60px; height: 50px; width: 100%; }
        </style></head><body>
            <div id="scroller">
              <div id="contents">
                <div id="prepadding"></div>
                <div id="container">
                  <div id="filler"></div>
                  <div id="outer">
                    <div id="inner"></div>
                  </div>
                </div>
              </div>
            </div>
        </body></html>"#,
    );
    let out = realm
        .eval(
            r#"
            var scroller = document.getElementById("scroller");
            var outer = document.getElementById("outer");
            var inner = document.getElementById("inner");
            var res = [];
            scroller.scrollTop = 100;
            res.push(outer.offsetTop + "," + inner.offsetTop);
            scroller.scrollTop = 145;
            res.push(outer.offsetTop + "," + inner.offsetTop);
            scroller.scrollTop = 200;
            res.push(outer.offsetTop + "," + inner.offsetTop);
            scroller.scrollTop = 300;
            res.push(outer.offsetTop + "," + inner.offsetTop);
            res.join("|");
            "#,
        )
        .unwrap();
    assert_eq!(realm.format_value(out), "200,0|200,5|250,10|300,50");
}
