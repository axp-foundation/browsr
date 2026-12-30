//! DOM, editing, focus, and selection WebAPI tests requiring `browsr-engine-core` hooks.

use crate::dom::{SlabDom, parse_html_chunked};
use crate::engine::dom_hooks::ensure_dom_hooks;
use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits, execute_document_scripts};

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

fn text_of(dom: &SlabDom, id: &str) -> String {
    let slot = dom
        .iter_slots()
        .find(|s| s.attr("id") == Some(id))
        .expect("element present")
        .slot_index;
    dom.text_content(slot)
}

fn edit_in(attributes: &str, html: &str, script: &str) -> String {
    ensure_dom_hooks();
    let body =
        format!("<!doctype html><body><div id=host {attributes}></div><div id=out></div></body>");
    let mut dom = parse_html_chunked(&body);
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    let full = format!(
        r#"
        const host = document.getElementById('host');
        host.innerHTML = {html:?};
        const run = (cmd, val) => document.execCommand(cmd, false, val ?? '');
        function putCaret(root) {{
            const sel = window.getSelection();
            let a = null, ao = 0, f = null, fo = 0;
            const walk = node => {{
                if (node.nodeType === 3) {{
                    const t = node.data;
                    const p = t.indexOf('|');
                    if (p >= 0) {{ node.data = t.slice(0, p) + t.slice(p + 1); a = f = node; ao = fo = p; return; }}
                    const s = t.indexOf('[');
                    if (s >= 0) {{ node.data = t.slice(0, s) + t.slice(s + 1); a = node; ao = s; }}
                    const e = node.data.indexOf(']');
                    if (e >= 0) {{ node.data = node.data.slice(0, e) + node.data.slice(e + 1); f = node; fo = e; }}
                    return;
                }}
                for (const c of [...node.childNodes]) walk(c);
            }};
            walk(root);
            if (a && f) sel.setBaseAndExtent(a, ao, f, fo);
        }}
        function showCaret(root) {{
            const sel = window.getSelection();
            const r = sel.rangeCount ? sel.getRangeAt(0) : null;
            if (!r) return root.innerHTML;
            const mark = (n, o, s) => {{
                if (n.nodeType === 3) n.data = n.data.slice(0, o) + s + n.data.slice(o);
            }};
            if (r.collapsed) mark(r.startContainer, r.startOffset, '|');
            else {{ mark(r.endContainer, r.endOffset, ']'); mark(r.startContainer, r.startOffset, '['); }}
            return root.innerHTML;
        }}
        putCaret(host);
        {script};
        document.getElementById('out').textContent = showCaret(host);
        "#
    );
    realm
        .eval_script(
            &mut dom,
            &full,
            JsLimits::default(),
            Some("https://example.test/"),
            None,
            &cache,
        )
        .expect("eval edit");
    text_of(&dom, "out")
}

#[test]
fn iframe_dom_apis_operate_on_child_document() {
    let (dom, _) = run_eval(
        r#"<html><body><div id="same" data-main="1">main</div><iframe id="f"></iframe><div id="res"></div></body></html>"#,
        r#"
        const mainSame = document.getElementById('same');
        const cdoc = document.getElementById('f').contentDocument;
        const outer = cdoc.createElement('div');
        outer.id = 'same';
        outer.setAttribute('data-child', '1');
        const btn = cdoc.createElement('button');
        btn.id = 'btn';
        outer.appendChild(btn);
        const cv = cdoc.createElement('canvas');
        cv.setAttribute('width', '20');
        cv.setAttribute('height', '10');
        outer.appendChild(cv);
        cdoc.body.appendChild(outer);

        outer.classList.add('child-only');
        const classOk = outer.classList.contains('child-only') && !mainSame.classList.contains('child-only');

        outer.removeAttribute('data-child');
        const removeAttrOk = (outer.getAttribute('data-child') === null) && (mainSame.getAttribute('data-main') === '1');

        const sr = outer.attachShadow({ mode: 'open' });
        const shChild = cdoc.createElement('span');
        shChild.className = 'in-shadow';
        shChild.textContent = 's';
        sr.appendChild(shChild);
        const q = sr.querySelector('.in-shadow');
        const shadowOk = (q !== null) && (q === shChild);

        const evLog = [];
        outer.addEventListener('ping', e => evLog.push('cap:' + e.eventPhase), true);
        btn.addEventListener('ping', e => evLog.push('tgt:' + e.eventPhase));
        outer.addEventListener('ping', e => evLog.push('bub:' + e.eventPhase));
        btn.dispatchEvent({ type: 'ping', bubbles: true, cancelable: true });
        const eventsOk = (evLog.join('|') === 'cap:1|tgt:2|bub:3');

        const ctx2d = cv.getContext('2d');
        const canvasOk = (ctx2d !== null);

        const mo = new MutationObserver(() => {});
        mo.observe(outer, { attributes: true, childList: true });
        outer.setAttribute('data-mut', 'yes');
        const recs = mo.takeRecords();
        const observerOk = (recs.length === 1 && recs[0].attributeName === 'data-mut');

        document.getElementById('res').textContent = [
            classOk,
            removeAttrOk,
            shadowOk,
            eventsOk,
            canvasOk,
            observerOk,
        ].join(',');
        "#,
    );
    assert_eq!(text_of(&dom, "res"), "true,true,true,true,true,true");
}

#[test]
fn exec_command_contenteditable_insert_html_and_linebreak() {
    let (_, logs) = run_eval(
        r#"<html><body><div id="ed" contenteditable="true"></div></body></html>"#,
        r#"
        const ed = document.getElementById("ed");
        ed.focus();
        const r = document.createRange();
        r.setStart(ed, 0);
        r.collapse(true);
        const sel = window.getSelection();
        sel.removeAllRanges();
        sel.addRange(r);
        console.log("text:" + document.execCommand("insertText", false, "abc"));
        console.log("br:" + document.execCommand("insertLineBreak", false, ""));
        console.log("html:" + document.execCommand("insertHTML", false, "<b>bold</b>"));
        console.log("inner:" + ed.innerHTML);
        console.log("selAll:" + document.execCommand("selectAll", false, ""));
        console.log("selStr:" + window.getSelection().toString());
        "#,
    );
    assert_eq!(
        logs,
        vec![
            "text:true",
            "br:true",
            "html:true",
            "inner:abc<br><b>bold</b>",
            "selAll:true",
            "selStr:abc\nbold",
        ]
    );
}

#[test]
fn focus_fixup_clears_focus_when_element_becomes_display_none() {
    ensure_dom_hooks();
    let mut dom = parse_html_chunked(
        r##"<!doctype html><html><body>
            <div id="outer"><input id="field"></div>
            <script>
                var outer = document.getElementById("outer");
                var field = document.getElementById("field");
                var blurs = 0;
                field.addEventListener("blur", function() { blurs++; });
                field.addEventListener("focusout", function() { blurs++; });
                field.focus();
                var before = outer.matches(":focus-within") && field.matches(":focus");
                field.style.display = "none";
                var afterHide = [
                    document.activeElement === document.body,
                    field.matches(":focus"),
                    field.matches(":focus-within"),
                    outer.matches(":focus-within"),
                    blurs
                ].join("|");
                field.style.display = "block";
                var afterShow = outer.matches(":focus-within") || field.matches(":focus");
                console.log([before, afterHide, afterShow].join("||"));
            </script>
        </body></html>"##,
    );
    let out = execute_document_scripts(&mut dom, JsLimits::default()).expect("focus fixup self");
    assert_eq!(
        out.console_logs,
        vec!["true||true|false|false|false|0||false"]
    );
}

#[test]
fn focus_fixup_clears_focus_when_ancestor_becomes_display_none() {
    ensure_dom_hooks();
    let mut dom = parse_html_chunked(
        r##"<!doctype html><html><head><style>.hide { display: none; }</style></head><body>
            <div id="outer"><div id="mid"><input id="field"></div></div>
            <script>
                var outer = document.getElementById("outer");
                var mid = document.getElementById("mid");
                var field = document.getElementById("field");
                var blurs = 0;
                field.addEventListener("blur", function() { blurs++; });
                field.addEventListener("focusout", function() { blurs++; });
                field.focus();
                var before = outer.matches(":focus-within") && mid.matches(":focus-within");
                outer.className = "hide";
                var after = [
                    document.activeElement === document.body,
                    field.matches(":focus"),
                    field.matches(":focus-within"),
                    mid.matches(":focus-within"),
                    outer.matches(":focus-within"),
                    document.documentElement.matches(":focus-within"),
                    blurs
                ].join("|");
                console.log([before, after].join("||"));
            </script>
        </body></html>"##,
    );
    let out =
        execute_document_scripts(&mut dom, JsLimits::default()).expect("focus fixup ancestor");
    assert_eq!(
        out.console_logs,
        vec!["true||true|false|false|false|false|false|0"]
    );
}

#[test]
fn focus_ignores_display_none_element() {
    ensure_dom_hooks();
    let mut dom = parse_html_chunked(
        r##"<!doctype html><html><body>
            <div id="outer"><input id="field" style="display: none"></div>
            <script>
                var outer = document.getElementById("outer");
                var field = document.getElementById("field");
                field.focus();
                console.log([
                    document.activeElement === document.body,
                    field.matches(":focus"),
                    outer.matches(":focus-within")
                ].join("|"));
            </script>
        </body></html>"##,
    );
    let out = execute_document_scripts(&mut dom, JsLimits::default()).expect("focus hidden");
    assert_eq!(out.console_logs, vec!["true|false|false"]);
}

#[test]
fn caret_position_from_point_in_textarea_resolves_offsets() {
    let (_, logs) = run_eval(
        r#"<html><head><style>
            body { margin: 0; }
            textarea { font: 20px/1 monospace; padding: 0; border: 0; margin: 0; width: 200px; height: 200px; display: block; }
        </style></head><body><textarea id="ta">ABCDE</textarea></body></html>"#,
        r#"
        const ta = document.getElementById("ta");
        const r = ta.getBoundingClientRect();
        const below = document.caretPositionFromPoint(r.left + r.width * 0.5, r.bottom - 10);
        const start = document.caretPositionFromPoint(r.left + 1, r.top + 10);
        const end = document.caretPositionFromPoint(r.left + 190, r.top + 10);
        ta.value = "かきくけこ";
        const cjk = document.caretPositionFromPoint(r.left + r.width * 0.5, r.bottom - 10);
        console.log([
            below && below.offsetNode === ta && below.offset === 5,
            start && start.offsetNode === ta && start.offset === 0,
            end && end.offsetNode === ta && end.offset === 5,
            cjk && cjk.offsetNode === ta && cjk.offset === 5,
        ].join(","));
        "#,
    );
    assert_eq!(logs, vec!["true,true,true,true"]);
}

#[test]
fn selection_offsets_extend_collapse_and_set_base_and_extent() {
    let (dom, _) = run_eval(
        "<html><body><p id='p'>hello world</p><div id='out'></div></body></html>",
        r#"
        const p = document.getElementById('p');
        const t = p.firstChild;
        const sel = window.getSelection();
        sel.collapse(t, 2);
        const a0 = sel.anchorOffset + ':' + sel.focusOffset + ':' + sel.isCollapsed;
        sel.extend(t, 7);
        const a1 = sel.anchorOffset + ':' + sel.focusOffset + ':' + sel.toString();
        sel.collapseToEnd();
        const a2 = sel.anchorOffset + ':' + sel.focusOffset + ':' + sel.isCollapsed;
        sel.setBaseAndExtent(t, 8, t, 3);
        const a3 = sel.anchorOffset + ':' + sel.focusOffset + ':' + sel.toString();
        sel.collapseToStart();
        const a4 = sel.anchorOffset + ':' + sel.focusOffset;
        document.getElementById('out').textContent = [a0, a1, a2, a3, a4].join('|');
        "#,
    );
    assert_eq!(
        text_of(&dom, "out"),
        "2:2:true|2:7:llo w|7:7:true|8:3:lo wo|3:3"
    );
}

#[test]
fn range_tree_walker_selection_and_xml_serializer() {
    let (_, logs) = run_eval(
        r#"<!doctype html><html><body><div id="root"><p id="p1">hello world</p><span id="s1">end</span></div></body></html>"#,
        r#"
        var root = document.getElementById("root");
        var p1 = document.getElementById("p1");
        var t = p1.firstChild;
        var r = document.createRange();
        r.setStart(t, 0);
        r.setEnd(t, 5);
        var text = r.toString();
        var cloned = r.cloneContents().textContent;
        var r2 = r.cloneRange();
        var rectW = r.getBoundingClientRect().width;
        var sel = window.getSelection();
        sel.removeAllRanges();
        sel.addRange(r);
        var selOk = sel.rangeCount === 1 && !sel.isCollapsed && sel.toString() === "hello";
        r2.collapse(true);
        var collapsedOk = r2.collapsed && r2.getBoundingClientRect().width === 0;
        var tw = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT);
        var n1 = tw.nextNode();
        var n2 = tw.nextSibling();
        var n3 = tw.parentNode();
        var xml = new XMLSerializer().serializeToString(p1);
        console.log([text, cloned, rectW > 0, selOk, collapsedOk, n1.id, n2.id, n3 === null, xml].join("|"));
        "#,
    );
    assert_eq!(
        logs,
        vec!["hello|hello|true|true|true|p1|s1|true|<p id=\"p1\">hello world</p>"]
    );
}

#[test]
fn core_idl_constructors_inheritance_and_instances() {
    let (_, logs) = run_eval(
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
    assert_eq!(logs, vec!["ok"]);
}

#[test]
fn collections_and_iframes_repro_zero_bad_lines() {
    let (dom, _) = run_eval(
        r#"<!doctype html><body><div id=d><p id=p1 class=k>a</p><b id=5 class=k>b</b></div><form id=f><input name=a value=1><input type=radio name=r value=x><input type=radio name=r value=y checked></form><table id=t><tr><td>1<td>2</table><select id=se multiple><option>1<option selected value=q>2<option selected>3 <b>x</b></select><canvas id=cv width=8 height=8></canvas><div id=z></div><div id=out></div></body>"#,
        r#"
var R=[],D=document,$=x=>D.getElementById(x);function t(n,f,e){var v;try{v=f()}catch(x){v='THROW '+x.name+': '+x.message}v=String(v);R.push((v===String(e)?'ok   ':'BAD  ')+n+' = '+v.slice(0,200)+(v===String(e)?'':'   expected '+e))}
var k=D.getElementsByClassName('k');
t('names',()=>Object.getOwnPropertyNames(k).join(),'0,1,p1,5');
t('named get',()=>k.p1===$('p1'),true);
t('numeric id',()=>k['5']===undefined,true);
t('namedItem 5',()=>k.namedItem('5')===$('5'),true);
t('named not enumerable',()=>{var s=[];for(var i in k)s.push(i);return s.join()},'0,1,length,item,namedItem');
t('desc',()=>JSON.stringify(Object.getOwnPropertyDescriptor(k,'p1'),(q,v)=>v instanceof Node?'N':v),'{"value":"N","writable":false,"enumerable":false,"configurable":true}');
t('desc idx',()=>JSON.stringify(Object.getOwnPropertyDescriptor($('d').childNodes,0),(q,v)=>v instanceof Node?'N':v),'{"value":"N","writable":false,"enumerable":true,"configurable":true}');
t('filter.call',()=>[].filter.call(k,e=>e.id=='5').length,1);
t('map.call',()=>[].map.call(k,e=>e.id).join(),'p1,5');
t('forEach.call',()=>{var s='';[].forEach.call(k,e=>s+=e.id);return s},'p15');
t('indexOf.call',()=>[].indexOf.call($('d').children,$('5')),1);
t('some/reduce',()=>[].some.call(k,e=>e.id=='5')+''+[].reduce.call(k,(a,e)=>a+e.id,''),'truep15');
t('concat',()=>[].concat.apply([],k).length,2);
t('includes',()=>[].includes.call(k,$('p1')),true);
t('NL forEach is Array',()=>NodeList.prototype.forEach===Array.prototype.forEach,true);
t('NL keys is Array',()=>NodeList.prototype.keys===Array.prototype.keys,true);
t('NL values is Array',()=>NodeList.prototype.values===Array.prototype.values,true);
t('NL entries is Array',()=>NodeList.prototype.entries===Array.prototype.entries,true);
t('NL iter is Array values',()=>NodeList.prototype[Symbol.iterator]===Array.prototype.values,true);
t('iter is Array values',()=>HTMLCollection.prototype[Symbol.iterator]===Array.prototype.values,true);
t('delete idx',()=>{'use strict';try{delete k[0];return 'del'}catch(e){return e.name}},'TypeError');
t('delete 9',()=>delete k[9],true);
t('freeze',()=>{try{Object.freeze(k);return 'frozen'}catch(e){return e.name}},'TypeError');
t('length write',()=>{'use strict';try{k.length=0;return 'set'}catch(e){return e.name}},'TypeError');
t('live iterate remove',()=>{var z=$('z');z.innerHTML='<i></i><i></i><i></i><i></i>';for(var e of z.children)e.remove();return z.children.length},2);
t('while firstChild',()=>{var z=$('z');while(z.childNodes[0])z.removeChild(z.childNodes[0]);return z.childNodes.length},0);
t('radio',()=>{var r=$('f').elements.r;return Object.prototype.toString.call(r)+r.value+r.length},'[object RadioNodeList]y2');
t('radio set',()=>{var r=$('f').elements.r;r.value='x';return r.value+r[0].checked+r[1].checked},'xtruefalse');
t('form index',()=>$('f')[0].name+$('f').length+($('f').a===$('f')[0]),'a3true');
t('form for of',()=>[...$('f')].length,3);
t('rows',()=>$('t').rows[0].cells.length+$('t').tBodies.length,3);
t('selectedOptions',()=>[...$('se').selectedOptions].map(o=>o.value).join('|'),'q|3 x');
t('options add',()=>{$('se').options[3]=new Option('n','v');return $('se').options.length+$('se').options[3].value},'4v');
t('options length=',()=>{$('se').options.length=1;return $('se').length},1);
t('dataset',()=>{var x=$('z');x.dataset.fooBar=1;return x.getAttribute('data-foo-bar')+Object.keys(x.dataset)+('fooBar' in x.dataset)+(delete x.dataset.fooBar)+x.hasAttribute('data-foo-bar')},'1fooBartruetruefalse');
t('attributes',()=>{var a=$('p1').attributes;return a.length+a[0].name+a['class'].value+a.getNamedItem('id').value+Object.keys(a)},'2idkp10,1');
t('classList',()=>{var c=$('p1').classList;c.add('m');return c.length+c[1]+[...c]+c.contains('m')+c.toggle('m')},'2mk,mtruefalse');
t('storage',()=>{localStorage.clear();localStorage.a=1;localStorage.setItem('b','2');var s=Object.keys(localStorage).sort()+localStorage.length+localStorage.a+('b' in localStorage);delete localStorage.a;return s+localStorage.length},'a,b21true1');
t('jpeg decodable',()=>{var x=$('cv').getContext('2d');x.fillStyle='red';x.fillRect(0,0,8,8);var b=atob($('cv').toDataURL('image/jpeg',.5).split(',')[1]);return b.charCodeAt(0)+','+b.charCodeAt(1)+','+b.charCodeAt(b.length-1)},'255,216,217');
t('window named',()=>window.f===$('f')&&window.p1===$('p1'),true);
t('dpr',()=>typeof devicePixelRatio+('devicePixelRatio' in window),'numbertrue');
t('svg innerHTML',()=>{var z=$('z');z.innerHTML='<svg><title>x</title><a></a><script><\/script></svg><title>y</title><a></a>';return z.querySelector('svg a').constructor.name+z.querySelector('svg title').constructor.name+z.lastChild.constructor.name+z.childNodes[1].constructor.name},'SVGAElementSVGTitleElementHTMLAnchorElementHTMLTitleElement');
t('svg ns',()=>D.createElementNS('http://www.w3.org/2000/svg','foo').constructor.name+D.createElementNS('http://www.w3.org/2000/svg','path').getTotalLength,'SVGElement'+(typeof SVGGeometryElement!='undefined'?SVGGeometryElement.prototype.getTotalLength:''));
t('svg className',()=>{var s=D.createElementNS('http://www.w3.org/2000/svg','g');s.setAttribute('class','q');var b=s.className.baseVal;s.className.baseVal='w';return b+s.getAttribute('class')},'qw');
$('out').textContent=R.join('\n');
        "#,
    );
    let text = text_of(&dom, "out");
    let bad: Vec<&str> = text.lines().filter(|l| l.starts_with("BAD")).collect();
    assert!(
        bad.is_empty(),
        "unexpected BAD lines:\n{}\n\nfull output:\n{text}",
        bad.join("\n")
    );
}

#[test]
fn exec_command_select_all_and_format_block() {
    let (dom, _) = run_eval(
        "<html><body><div id='ed' contenteditable='true'>title</div><div id='out'></div></body></html>",
        r#"
        const ed = document.getElementById('ed');
        const sel = window.getSelection();
        sel.collapse(ed.firstChild, 0);
        const okSel = document.execCommand('selectAll', false, '');
        const selected = sel.toString();
        const okFmt = document.execCommand('formatBlock', false, '<h2>');
        const fmtVal = document.queryCommandValue('formatBlock');
        document.getElementById('out').textContent = [okSel, selected, okFmt, fmtVal].join('|');
        "#,
    );
    assert_eq!(text_of(&dom, "out"), "true|title|true|h2");
}

#[test]
fn plain_text_elements_get_no_new_elements() {
    let plain = |html, script| {
        let attributes = "contenteditable=plaintext-only style='white-space: pre-wrap'";
        edit_in(attributes, html, script)
    };
    assert_eq!(plain("a|b", "run('insertParagraph')"), "a\n|b");
    assert_eq!(plain("a|", "run('insertParagraph')"), "a\n|\n");
    assert_eq!(plain("a|", "run('insertText', '  ')"), "a  |");
    assert_eq!(plain("[a]", "run('bold')"), "[a]");
}

#[test]
fn a_listener_keeps_the_state_of_its_target() {
    let (_, logs) = run_eval(
        "",
        r#"
        var wrong = [];
        function probe(name, target, use) {
            var before = String(use(target));
            target.addEventListener('any', function() {});
            var after;
            try { after = String(use(target)); } catch (e) { after = String(e); }
            if (before !== after) wrong.push(name + ': ' + before + ' -> ' + after);
            if (Object.keys(target).join().indexOf('listeners') >= 0) wrong.push(name + ' shows it');
            if (!(target instanceof EventTarget)) wrong.push(name + ' is no EventTarget');
        }
        probe('canvas', new OffscreenCanvas(3, 4), o => o.width + typeof o.getContext('2d'));
        probe('signal', AbortSignal.timeout(1000), o => o.aborted);
        probe('port', new MessageChannel().port1, o => o.postMessage(1));
        probe('reader', new FileReader(), o => o.readyState + ':' + o.result);
        var audio = new AudioContext();
        probe('audio', audio, o => o.state + o.sampleRate + o.currentTime);
        probe('gain', audio.createGain(), o => o.gain.value);
        probe('query', matchMedia('(min-width:1px)'), o => o.matches + o.media);
        probe('fonts', document.fonts, o => o.status + o.size);
        probe('orientation', screen.orientation, o => o.type);
        console.log(wrong.join('\n'));
        "#,
    );
    assert_eq!(logs, vec![""]);
}
