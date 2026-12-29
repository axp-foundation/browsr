//! Tests of script animations, transitions, and their events.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use ecmar::Realm;

use super::run_animation_steps;
use crate::dom::parse_html_chunked;
use crate::js::backend::JsLimits;
use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};
use crate::js::web_apis::drain_due_timers;

/// Page whose frames the test shows one by one.
struct Page {
    realm: Realm,
    state: Rc<RefCell<DomBridgeState>>,
}

impl Page {
    fn open(html: &str) -> Self {
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            parse_html_chunked(html),
            JsLimits::default(),
            Some("http://127.0.0.1:8080/index.html".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::new().expect("realm init");
        state.borrow_mut().set_virtual_elapsed_ms(Some(0.0));
        install_dom_globals(realm.vm_mut(), Rc::clone(&state)).expect("install globals");
        Self { realm, state }
    }

    fn eval(&mut self, script: &str) {
        let vm = self.realm.vm_mut();
        vm.eval_source(script).expect("eval script");
        let _ = vm.drain_microtasks();
    }

    /// Let `ms` pass for the timers, without a frame.
    fn wait(&mut self, ms: u64) {
        self.state.borrow_mut().advance_virtual_ms(ms as f64);
        drain_due_timers(self.realm.vm_mut(), ms, None).expect("timers");
        let _ = self.realm.vm_mut().drain_microtasks();
    }

    /// Show the frame that comes `ms` after the last one.
    fn frame(&mut self, ms: u64) {
        self.wait(ms);
        let now = self.state.borrow().elapsed_ms();
        run_animation_steps(self.realm.vm_mut(), now).expect("animation steps");
        let _ = self.realm.vm_mut().drain_microtasks();
    }

    /// Return the new console lines.
    fn logs(&self) -> Vec<String> {
        std::mem::take(&mut self.state.borrow_mut().console_logs)
    }
}

/// Run `script` before the first frame of a page and return the console lines.
fn run(html: &str, script: &str) -> Vec<String> {
    let mut page = Page::open(html);
    page.eval(script);
    page.wait(0);
    page.frame(0);
    page.logs()
}

#[test]
fn element_animate_lifecycle_and_forwards_fill() {
    let logs = run(
        r#"<html><body><div id="tile"></div></body></html>"#,
        r#"
        const el = document.getElementById("tile");
        const anim = el.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 10, fill: "forwards" });
        anim.addEventListener("finish", () => console.log("ev-finish"));
        anim.onfinish = () => console.log("onfinish");
        anim.finished.then((a) => console.log("finished:" + (a === anim) + ":" + a.playState));
        console.log("initial:" + anim.playState + ":" + anim.playbackRate + ":" + (typeof anim.ready.then));
        anim.pause();
        console.log("paused:" + anim.playState);
        anim.play();
        console.log("playing:" + anim.playState);
        anim.finish();
        console.log("after:" + anim.playState + ":" + getComputedStyle(el).opacity);
        anim.commitStyles();
        console.log("committed:" + el.getAttribute("style"));

        const el2 = document.createElement("div");
        const anim2 = el2.animate({ transform: ["scale(1)", "scale(2)"] }, 100);
        anim2.oncancel = () => console.log("oncancel");
        anim2.finished.catch((e) => console.log("rejected:" + e.name));
        anim2.cancel();
        console.log("cancel:" + anim2.playState);
        try { anim2.commitStyles(); } catch (e) { console.log(e.name); }
        "#,
    );
    assert_eq!(
        logs,
        vec![
            "initial:running:1:function",
            "paused:paused",
            "playing:running",
            "after:finished:1",
            "committed:opacity: 1;",
            "cancel:idle",
            "InvalidStateError",
            "finished:true:finished",
            "rejected:AbortError",
            "onfinish",
            "ev-finish",
            "oncancel",
        ]
    );
}

#[test]
fn element_animate_interpolates_at_current_time_and_negative_delay() {
    let logs = run(
        r#"<html><body><div id="box" style="margin-left: 50px; background-color: rgb(0, 0, 0);"></div></body></html>"#,
        r#"
        const el = document.getElementById("box");
        const a1 = el.animate([{ rowGap: "10px" }, { rowGap: "40px" }], { duration: 1000, fill: "forwards" });
        a1.pause();
        a1.currentTime = 500;
        console.log("gap:" + getComputedStyle(el).rowGap);

        const a2 = el.animate([{ backgroundColor: "rgb(0, 0, 0)" }, { backgroundColor: "green" }], { duration: 1000, delay: -300, fill: "both" });
        console.log("bg:" + getComputedStyle(el).backgroundColor);

        const a3 = el.animate(
            [{ marginLeft: "100px", composite: "add" }, { marginLeft: "200px", composite: "add" }],
            { duration: 1000, fill: "forwards" }
        );
        a3.pause();
        a3.currentTime = 500;
        console.log("ml:" + getComputedStyle(el).marginLeft);
        a3.cancel();
        console.log("ml-after-cancel:" + getComputedStyle(el).marginLeft);
        "#,
    );
    assert_eq!(
        logs,
        vec![
            "gap:25px",
            "bg:rgb(0, 38, 0)",
            "ml:200px",
            "ml-after-cancel:50px",
        ]
    );
}

#[test]
fn element_animate_resolves_css_wide_and_currentcolor_keywords() {
    let logs = run(
        r#"<html><body><div id="p" style="row-gap: 90px; background-color: rgb(238, 238, 238);"><div id="c" style="color: rgba(0, 0, 255, 0.5);"></div></div></body></html>"#,
        r#"
        const el = document.getElementById("c");
        const a1 = el.animate([{ rowGap: "inherit" }, { rowGap: "20px" }], { duration: 1000, fill: "both" });
        a1.pause();
        a1.currentTime = 300;
        console.log("inherit-gap:" + getComputedStyle(el).rowGap);

        const a2 = el.animate([{ backgroundColor: "initial" }, { backgroundColor: "green" }], { duration: 1000, fill: "both" });
        a2.pause();
        a2.currentTime = 300;
        console.log("initial-bg:" + getComputedStyle(el).backgroundColor);

        const a3 = el.animate([{ backgroundColor: "currentcolor" }, { backgroundColor: "rgba(0, 255, 0, 0.75)" }], { duration: 1000, fill: "both" });
        a3.pause();
        a3.currentTime = 500;
        console.log("cc-bg:" + getComputedStyle(el).backgroundColor);
        "#,
    );
    assert_eq!(
        logs,
        vec![
            "inherit-gap:69px",
            "initial-bg:rgba(0, 128, 0, 0.3)",
            "cc-bg:rgba(0, 153, 102, 0.627)",
        ]
    );
}

#[test]
fn css_transition_get_animations_scrub_and_transitionend() {
    let logs = run(
        r#"<html><head><style>
            .t { opacity: 0; }
            .t.how { transition: all 2s linear 0s; }
            .t.to { opacity: 1; }
        </style></head><body><div class="t" id="box">hi</div></body></html>"#,
        r#"
        const el = document.getElementById("box");
        el.addEventListener("transitionend", (e) => {
            console.log("event:" + e.propertyName + ":" + e.elapsedTime + ":" + e.pseudoElement);
        });
        const from = getComputedStyle(el).getPropertyValue("opacity");
        el.classList.add("how");
        el.offsetWidth;
        el.classList.add("to");
        const start = getComputedStyle(el).getPropertyValue("opacity");
        const anims = document.getAnimations();
        const elAnims = el.getAnimations();
        console.log("counts:" + anims.length + ":" + elAnims.length);
        const a = anims[0];
        console.log("prop:" + a.transitionProperty + ":" + a.effect.getTiming().duration + ":" + (a.effect.target === el));
        a.finished.then(() => console.log("finished-resolved"));
        const samples = [0.2, 0.4, 0.6, 0.8, 1.0].map((at) => {
            a.currentTime = 2000 * at;
            return getComputedStyle(el).getPropertyValue("opacity");
        });
        console.log("from:" + from + "|start:" + start + "|samples:" + samples.join(","));
        console.log("remaining:" + document.getAnimations().length);
        "#,
    );
    assert_eq!(
        logs,
        vec![
            "counts:1:1",
            "prop:opacity:2000:true",
            "from:0|start:0|samples:0.2,0.4,0.6,0.8,1",
            "remaining:0",
            "finished-resolved",
            "event:opacity:2:",
        ]
    );
}

#[test]
fn reflow_between_style_probes_preserves_transition_start() {
    let logs = run(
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
    let logs = run(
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
    let logs = run(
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
fn css_animation_get_animations_scrub_with_keyframe_composition() {
    let logs = run(
        r#"<html><head><style>
            @keyframes anim {
                from { animation-composition: add; filter: blur(10px); width: 100px; }
                50% { animation-composition: accumulate; filter: blur(15px); width: 228px; }
                to { animation-composition: replace; filter: blur(50px); width: 1337px; }
            }
            .anim-target {
                animation: anim 1s;
                animation-fill-mode: forwards;
                animation-timing-function: linear;
                filter: blur(5px);
                width: 50px;
            }
        </style></head><body><div class="anim-target" id="t"></div></body></html>"#,
        r#"
        const el = document.getElementById("t");
        const anim = el.getAnimations()[0];
        console.log("name:" + anim.animationName);
        const filters = [0, 250, 500, 1000].map((t) => {
            anim.currentTime = t;
            return getComputedStyle(el).getPropertyValue("filter");
        });
        const widths = [0, 250, 500, 1000].map((t) => {
            anim.currentTime = t;
            return getComputedStyle(el).getPropertyValue("width");
        });
        console.log("filters:" + filters.join("|"));
        console.log("widths:" + widths.join("|"));
        "#,
    );
    assert_eq!(
        logs,
        vec![
            "name:anim",
            "filters:blur(5px) blur(10px)|blur(12.5px) blur(5px)|blur(20px)|blur(50px)",
            "widths:150px|214px|278px|1337px",
        ]
    );
}

const FADE: &str = r#"<html><head><style>
    #box { opacity: 0; transition: opacity 100ms linear; }
    #box.to { opacity: 1; }
</style></head><body><div id="box">hi</div></body></html>"#;

/// Log the CSS animation events and the opacity of `#box` on request.
const LISTEN: &str = r#"
    const el = document.getElementById("box");
    const opacity = () => Number(getComputedStyle(el).opacity).toFixed(2);
    for (const type of ["transitionrun", "transitionstart", "transitionend", "transitioncancel",
        "animationstart", "animationiteration", "animationend", "animationcancel"]) {
        el.addEventListener(type, (e) => console.log(
            type + ":" + (e.propertyName || e.animationName) + ":" + e.elapsedTime));
    }
"#;

#[test]
fn a_transition_follows_the_frames() {
    let mut page = Page::open(FADE);
    page.eval(LISTEN);
    page.eval("opacity()");
    page.frame(16);
    page.eval("el.className = 'to'; console.log(opacity())");
    page.frame(16);
    page.eval("console.log(opacity())");
    page.frame(50);
    page.eval("console.log(opacity())");
    page.frame(60);
    page.eval("console.log(opacity() + ':' + el.getAnimations().length)");
    assert_eq!(
        page.logs(),
        vec![
            "0.00",
            "transitionrun:opacity:0",
            "transitionstart:opacity:0",
            "0.00",
            "0.50",
            "transitionend:opacity:0.1",
            "1.00:0",
        ]
    );
}

#[test]
fn a_transition_that_turns_around_takes_the_time_of_the_way_back() {
    let mut page = Page::open(FADE);
    page.eval(LISTEN);
    page.eval("opacity()");
    page.frame(16);
    page.eval("el.className = 'to'; opacity()");
    page.frame(16);
    page.frame(25);
    page.eval("el.className = ''; console.log(opacity())");
    page.frame(1);
    page.frame(26);
    page.eval("console.log(opacity())");
    assert_eq!(
        page.logs(),
        vec![
            "transitionrun:opacity:0",
            "transitionstart:opacity:0",
            "0.25",
            "transitioncancel:opacity:0.025",
            "transitionrun:opacity:0",
            "transitionstart:opacity:0",
            "transitionend:opacity:0.025",
            "0.00",
        ]
    );
}

#[test]
fn keyframes_repeat_and_end() {
    let mut page = Page::open(
        r#"<html><head><style>
            @keyframes fade { from { opacity: 0; } to { opacity: 1; } }
            #box { opacity: 0.75; animation: fade 100ms linear 2 alternate; }
        </style></head><body><div id="box">hi</div></body></html>"#,
    );
    page.eval(LISTEN);
    page.frame(16);
    page.eval("console.log(opacity())");
    page.frame(16);
    page.frame(25);
    page.eval("console.log(opacity())");
    page.frame(100);
    page.eval("console.log(opacity())");
    page.frame(100);
    page.eval("console.log(opacity())");
    assert_eq!(
        page.logs(),
        vec![
            "0.00",
            "animationstart:fade:0",
            "0.25",
            "animationiteration:fade:0.1",
            "0.75",
            "animationend:fade:0.2",
            "0.75",
        ]
    );
}

#[test]
fn a_script_animation_leaves_the_style_attribute_alone() {
    let mut page = Page::open(FADE);
    page.eval(LISTEN);
    page.frame(16);
    page.eval(
        r#"
        const a = el.animate({ opacity: [1, 0.5] }, 100);
        a.onfinish = (e) => console.log("finish:" + e.currentTime + ":" + e.constructor.name);
        a.ready.then(() => console.log("ready"));
        console.log(a.pending + ":" + opacity());
        "#,
    );
    page.frame(16);
    page.frame(50);
    page.eval("console.log(opacity() + ':' + a.currentTime + ':' + el.getAttribute('style'))");
    page.frame(100);
    page.eval("console.log(opacity() + ':' + a.playState + ':' + el.getAnimations().length)");
    assert_eq!(
        page.logs(),
        vec![
            "true:1.00",
            "ready",
            "0.75:50:null",
            "finish:100:AnimationPlaybackEvent",
            "0.00:finished:0",
        ]
    );
}

#[test]
fn a_hidden_element_cancels_its_animations() {
    let mut page = Page::open(FADE);
    page.eval(LISTEN);
    page.eval("opacity()");
    page.frame(16);
    page.eval("el.className = 'to'; opacity()");
    page.frame(16);
    page.frame(50);
    page.eval("el.style.display = 'none'; opacity()");
    page.frame(16);
    assert_eq!(
        page.logs().last().map(String::as_str),
        Some("transitioncancel:opacity:0.05")
    );
}

#[test]
fn a_listener_for_the_webkit_name_gets_the_event() {
    let mut page = Page::open(FADE);
    page.eval(LISTEN);
    page.eval(
        r#"
        document.body.addEventListener("webkitTransitionEnd", (e) =>
            console.log(e.type + ":" + e.propertyName));
        document.addEventListener("transitionend", (e) => console.log("document:" + e.type));
        document.body.dispatchEvent(new Event("transitionend"));
        opacity()"#,
    );
    page.frame(16);
    page.eval("el.className = 'to'; opacity()");
    page.frame(16);
    page.logs();
    page.frame(120);
    assert_eq!(
        page.logs(),
        vec![
            "transitionend:opacity:0.1",
            "webkitTransitionEnd:opacity",
            "document:transitionend",
        ]
    );
}

#[test]
fn an_element_runs_all_animations_of_its_list() {
    let mut page = Page::open(
        r#"<html><head><style>
            @keyframes fade { from { opacity: 0; } to { opacity: 1; } }
            @keyframes grow { from { width: 0px; } to { width: 100px; } }
            #box { animation: fade 100ms linear, grow 200ms linear both; }
        </style></head><body><div id="box">hi</div></body></html>"#,
    );
    page.eval(LISTEN);
    page.frame(16);
    page.eval("opacity()");
    page.frame(16);
    page.frame(50);
    page.logs();
    page.eval(
        r#"
        const style = getComputedStyle(el);
        console.log(opacity() + " " + style.width);
        console.log(style.animationName + "|" + style.animationDuration);
        console.log(style.animation);"#,
    );
    assert_eq!(
        page.logs(),
        vec![
            "0.50 25px",
            "fade, grow|0.1s, 0.2s",
            "0.1s linear 0s 1 normal none running fade, 0.2s linear 0s 1 normal both running grow",
        ]
    );
}
