//! Tests for the script realm of same-origin child frames.

use crate::dom::parse_html_chunked;
use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

const PAGE: &str = r#"<!doctype html><html><body><div id="host"></div><iframe id="f"></iframe><div id="out"></div></body></html>"#;
const SETUP: &str = r"
    var out = [];
    var f = document.getElementById('f');
    var cw = f.contentWindow;
    var cd = f.contentDocument;
";

/// Run each script as one turn and return the text of `#out`.
fn run_turns(scripts: &[&str], ticks: usize) -> String {
    let mut dom = parse_html_chunked(PAGE);
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    let limits = JsLimits::default();
    let base = Some("https://example.test/dir/page");
    for script in scripts {
        realm
            .eval_script(&mut dom, script, limits, base, None, &cache)
            .expect("eval script");
    }
    for _ in 0..ticks {
        let (_, err) = realm.tick_frame(&mut dom, 50, limits, base, None, &cache);
        assert!(err.is_none(), "tick error: {err:?}");
    }
    let slot = dom
        .iter_slots()
        .find(|s| s.attr("id") == Some("out"))
        .expect("#out")
        .slot_index;
    dom.text_content(slot)
}

/// Evaluate each expression after [`SETUP`] and return `expression=value` lines.
fn eval_all(setup: &str, expressions: &[&str]) -> String {
    let mut script = format!("{SETUP}{setup}\n");
    for expr in expressions {
        script.push_str(&format!(
            "try {{ out.push(String({expr})); }} catch (e) {{ out.push(e.name + ': ' + e.message); }}\n"
        ));
    }
    script.push_str("document.getElementById('out').textContent = out.join('\\n');");
    let got = run_turns(&[&script], 0);
    expressions
        .iter()
        .zip(got.split('\n'))
        .map(|(expr, val)| format!("{expr} = {val}\n"))
        .collect()
}

/// Check that every expression is `true`.
fn assert_all_true(setup: &str, expressions: &[&str]) {
    let got = eval_all(setup, expressions);
    let wrong: Vec<&str> = got.lines().filter(|l| !l.ends_with(" = true")).collect();
    assert!(
        wrong.is_empty() && got.lines().count() == expressions.len(),
        "{got}"
    );
}

#[test]
fn frame_has_its_own_globals_and_built_ins() {
    assert_all_true(
        r"
        var parentVar = 1; let parentLet = 2; window.parentProp = 3;
        cw.eval('var childVar = 1; let childLet = 2; childImplicit = 3; function childFn() {}');
        cw.eval('Array.prototype.tampered = 1; Object.prototype.polluted = 1; JSON.parse = null');
        ",
        &[
            "typeof childVar === 'undefined' && !('childVar' in window)",
            "typeof childLet === 'undefined'",
            "typeof childImplicit === 'undefined'",
            "typeof childFn === 'undefined'",
            "cw.eval('typeof parentVar + typeof parentLet + typeof parentProp') === 'undefinedundefinedundefined'",
            "cw.childVar === 1 && cw.childImplicit === 3 && typeof cw.childFn === 'function'",
            "cw.eval('childLet') === 2",
            "cw.Array !== Array && cw.Object !== Object && cw.Function !== Function",
            "cw.Event !== Event && cw.HTMLElement !== HTMLElement && cw.fetch !== fetch",
            "[].tampered === undefined && ({}).polluted === undefined",
            "typeof JSON.parse === 'function' && cw.JSON.parse === null",
            "cw.eval('[]') instanceof cw.Array && !(cw.eval('[]') instanceof Array)",
            "Array.isArray(cw.eval('[]'))",
            "cd.createElement('div') instanceof cw.HTMLDivElement",
            "!(cd.createElement('div') instanceof HTMLDivElement)",
            "cd instanceof cw.Document && cd !== document",
        ],
    );
}

#[test]
fn window_objects_keep_one_identity() {
    assert_all_true(
        "cw.eval('function g() { return this; } var saved = g');",
        &[
            "cw === f.contentWindow && cd === f.contentDocument",
            "cw === cw.window && cw === cw.self && cw === cw.frames && cw === cw.globalThis",
            "cw.eval('this') === cw && cw.eval('globalThis') === cw",
            "cw.parent === window && cw.top === window && cw.eval('parent') === window",
            "parent === window && top === window && self === window && this === window",
            "window.frames[0] === cw && window[0] === cw && window.length === 1",
            "cd.defaultView === cw && document.defaultView === window",
            "cw.document === cd && cd.body.ownerDocument === cd",
            "cw.frameElement === f && cw.eval('frameElement') === f && window.frameElement === null",
            "cw.saved === cw.saved && cw.g() === cw",
            "cw.eval('window.parent === top && window === self')",
            "cw.eval('(function() { return this; })()') === cw",
        ],
    );
}

#[test]
fn frame_window_supports_every_property_operation() {
    assert_all_true(
        r"
        cw.assigned = 5;
        Object.defineProperty(cw, 'hidden', { value: 7, configurable: true });
        cw.temp = 1; delete cw.temp;
        ",
        &[
            "cw.eval('assigned') === 5 && cw.eval('hidden') === 7",
            "'assigned' in cw && !('temp' in cw) && !('assigned' in window)",
            "Object.keys(cw).includes('assigned') && !Object.keys(cw).includes('hidden')",
            "Object.getOwnPropertyDescriptor(cw, 'hidden').value === 7",
            "Object.getPrototypeOf(cw) === cw.Window.prototype",
            "typeof cw.setTimeout === 'function' && cw.innerWidth >= 0",
        ],
    );
}

#[test]
fn navigation_keeps_the_proxy_and_replaces_the_globals() {
    assert_all_true(
        r"
        cw.eval('var gone = 1; Array.prototype.patched = 1; function old() { return typeof gone; }');
        var old = cw.old; var oldArray = cw.Array;
        f.src = 'about:blank#next';
        f.removeAttribute('src');
        f.srcdoc = '<p>new</p>';
        ",
        &[
            "f.contentWindow === cw && cw.window === cw && cw.parent === window",
            "cw.gone === undefined && cw.old === undefined",
            "cw.Array !== oldArray && cw.eval('[].patched') === undefined",
            "old() === 'number'",
            "f.contentDocument !== cd && f.contentDocument === cw.document",
        ],
    );
}

#[test]
fn removed_frame_stays_usable_for_scripts_that_hold_it() {
    let got = run_turns(
        &[
            r"
            var f = document.getElementById('f'); var cw = f.contentWindow;
            cw.eval('var kept = 41; function next() { kept += 1; return kept + typeof document.body; }');
            var next = cw.next; var FrameArray = cw.Array;
            f.remove();
            var out = [f.contentWindow === null, next(), window.length];
            ",
            r"
            out.push(next(), new FrameArray(3).length, cw.kept, cw.parent === null, cw.window === cw);
            document.getElementById('out').textContent = out.join('|');
            ",
        ],
        0,
    );
    assert_eq!(got, "true|42object|0|43object|3|43|true|true");
}

#[test]
fn events_and_timers_run_in_the_right_realm() {
    let got = run_turns(
        &[r"
        var cw = document.getElementById('f').contentWindow; var log = []; window.tag = 'parent';
        cw.tag = 'child'; cw.log = log;
        cw.eval(`
            var b = document.createElement('button'); document.body.appendChild(b);
            b.addEventListener('click', function(e) {
                log.push('click:' + tag + ':' + (e instanceof Event) + ':' + (e.target === b)
                    + ':' + (e.composedPath().pop() === window) + ':' + (window.event === e));
            });
            window.addEventListener('click', function(e) { log.push('win:' + (this === window)); });
            setTimeout(function() { log.push('timer:' + tag + ':' + (this === window)); }, 0);
            Promise.resolve().then(function() { log.push('micro:' + tag); });
            requestAnimationFrame(function() { log.push('raf:' + tag); });
        `);
        cw.b.click();
        cw.setTimeout(function() { log.push('cross:' + window.tag); }, 0);
        setTimeout(function() {
            document.getElementById('out').textContent = log.sort().join('|');
        }, 200);
        "],
        12,
    );
    assert_eq!(
        got,
        "click:child:true:true:true:true|cross:parent|micro:child|raf:child|timer:child:true|win:true"
    );
}

#[test]
fn messages_name_the_calling_window_as_source() {
    let got = run_turns(
        &[r"
        var cw = document.getElementById('f').contentWindow; var log = [];
        cw.log = log;
        cw.eval(`onmessage = function(e) {
            log.push('child:' + e.data.n + ':' + (e.source === parent) + ':' + (e instanceof MessageEvent)
                + ':' + (e.data instanceof Object));
            e.source.postMessage('back', '*');
        }`);
        addEventListener('message', function(e) {
            log.push('parent:' + e.data + ':' + (e.source === cw) + ':' + e.origin);
            document.getElementById('out').textContent = log.join('|');
        });
        cw.postMessage({ n: 1 }, '*');
        "],
        6,
    );
    assert_eq!(
        got,
        "child:1:true:true:true|parent:back:true:https://example.test"
    );
}

#[test]
fn stores_of_the_parent_survive_a_new_frame() {
    let got = run_turns(
        &[
            r"
            var log = []; performance.mark('before');
            var seen = 0; var mo = new MutationObserver(function(r) { seen += r.length; });
            mo.observe(document.body, { attributes: true });
            var bc = new BroadcastChannel('c'); var bc2 = new BroadcastChannel('c');
            bc2.onmessage = function(e) { log.push('bc:' + e.data); };
            var clone = structuredClone({ a: [1] });
            var cw = document.getElementById('f').contentWindow;
            cw.eval('performance.mark(`inner`); structuredClone({ b: 1 }); new MutationObserver(function() {});');
            document.body.setAttribute('x', '1');
            bc.postMessage('hi');
            ",
            r"
            log.push('mo:' + seen, 'mark:' + performance.getEntriesByName('before').length,
                'inner:' + performance.getEntriesByName('inner').length,
                'clone:' + structuredClone({ a: [clone.a[0] + 1] }).a[0]);
            setTimeout(function() {
                document.getElementById('out').textContent = log.sort().join('|');
            }, 50);
            ",
        ],
        8,
    );
    assert_eq!(got, "bc:hi|clone:2|inner:0|mark:1|mo:1");
}

#[test]
fn urls_resolve_against_the_calling_document() {
    assert_all_true(
        "cw.eval(`parent.location.hash = '#from-child'`);",
        &[
            "location.href === 'https://example.test/dir/page#from-child'",
            "cw.location !== location && cw.location.href === 'about:blank'",
            "cw.eval('location') === cw.location",
        ],
    );
}

#[cfg(debug_assertions)]
#[test]
fn removed_frames_release_their_windows() {
    use crate::js::iframe_leak_check::check_removed_iframe_leaks;
    let mut dom = parse_html_chunked(PAGE);
    let mut realm = FrameJsRealm::new(1);
    let script = r"
        for (var i = 0; i < 4; i++) {
            var x = document.createElement('iframe'); document.body.appendChild(x);
            x.contentWindow.eval('var big = []; structuredClone({}); document.body.onclick = function() {}');
            x.contentDocument.body.appendChild(x.contentDocument.createElement('p'));
            x.remove();
        }
        x = null;
    ";
    let cache = FetchCacheMap::default();
    realm
        .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
        .expect("eval script");
    let live = check_removed_iframe_leaks(realm.realm.as_mut().expect("realm"));
    assert_eq!(live, (4, 0), "(removed, still alive)");
}

#[test]
fn node_events_reach_window_listeners() {
    let setup = r"
        var log = []; var b = document.createElement('b'); document.getElementById('host').append(b);
        var seen = function(name) { return function(e) {
            log.push(name + e.eventPhase + (window.event === e && e.currentTarget === this ? '' : '!'));
        }; };
        addEventListener('click', seen('wc'), true); window.addEventListener('click', seen('wb'));
        document.addEventListener('click', seen('db')); b.addEventListener('click', seen('t'));
        var once = seen('once'); window.addEventListener('click', once, { once: true });
        var dup = seen('dup'); addEventListener('click', dup); addEventListener('click', dup);
        window.onclick = seen('on');
        b.click(); var first = log.join(); log.length = 0;
        document.addEventListener('click', function(e) { e.stopPropagation(); });
        b.click(); var second = log.join(); log.length = 0;
        EventTarget.prototype.addEventListener.call(window, 'x', seen('x'));
        window.dispatchEvent(new Event('x')); document.dispatchEvent(new Event('x'));
        var canceled = (addEventListener('y', function(e) { e.preventDefault(); }),
            !dispatchEvent(new Event('y', { cancelable: true })));
    ";
    let got = eval_all(
        setup,
        &[
            "first",
            "second",
            "log.join()",
            "canceled",
            "typeof window.event",
        ],
    );
    assert_eq!(
        got,
        "first = wc1,t2,db3,on3,wb3,once3,dup3\nsecond = wc1,t2,db3\nlog.join() = x2\n\
         canceled = true\ntypeof window.event = undefined\n"
    );
}

#[test]
fn window_has_the_standard_interface() {
    assert_all_true(
        r"
        var errors = []; window.onerror = function() { errors.push([].slice.call(arguments)); return true; };
        reportError(new TypeError('boom'));
        ",
        &[
            "window instanceof Window && window instanceof EventTarget",
            "Object.getPrototypeOf(window) === Window.prototype",
            "cw instanceof cw.Window && !(cw instanceof Window)",
            "window.frameElement === null",
            "errors.length === 1 && errors[0].length === 5 && errors[0][0] === 'boom'",
            "errors[0][4] instanceof TypeError",
            "document.createElement('iframe').contentWindow === null",
            "document.createElement('iframe').contentDocument === null",
        ],
    );
}

#[test]
fn blob_xml_iframe_loads_on_connect_with_document_element() {
    let html = "<!doctype html><html><body><div id='out'></div></body></html>";
    let mut dom = parse_html_chunked(html);
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    realm
        .eval_script(
            &mut dom,
            r#"
            var firedBeforeAppend = false;
            var rootTag = '';
            var iframe = document.createElement('iframe');
            iframe.onload = function() {
                rootTag = iframe.contentDocument && iframe.contentDocument.documentElement
                    ? iframe.contentDocument.documentElement.tagName
                    : 'MISSING';
            };
            iframe.src = URL.createObjectURL(new Blob(['<foo/>'], { type: 'application/xml' }));
            firedBeforeAppend = rootTag !== '';
            document.body.appendChild(iframe);
            document.getElementById('out').textContent = firedBeforeAppend + ':' + rootTag;
            "#,
            JsLimits::default(),
            Some("http://example.test/test.html"),
            None,
            &cache,
        )
        .expect("eval");
    let out_slot = dom
        .iter_slots()
        .find(|s| s.attr("id") == Some("out"))
        .map(|s| s.slot_index)
        .expect("out element");
    assert_eq!(dom.text_content(out_slot), "false:FOO");
}
