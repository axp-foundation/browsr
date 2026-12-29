//! Order and arguments of the custom element callbacks.

use crate::dom::parse_html_chunked;
use crate::js::backend::JsLimits;
use crate::js::realm::FrameJsRealm;

/// Run `script` in a page with the body `body` and a class `X` that logs its calls.
fn run(body: &str, script: &str) -> String {
    let mut dom = parse_html_chunked(&format!("<body>{body}<p id=log></p></body>"));
    let cache = crate::js::FetchCacheMap::default();
    let script = format!(
        "const out = [], $ = id => document.getElementById(id), log = text => out.push(text);
         const make = () => class extends HTMLElement {{
           static observedAttributes = ['a', 'class'];
           constructor() {{ super(); log('new ' + this.id); }}
           connectedCallback() {{ log('+' + this.id); }}
           disconnectedCallback() {{ log('-' + this.id); }}
           attributeChangedCallback(...args) {{ log(this.id + ' ' + args.map(String).join(',')); }}
         }};
         {script}
         Promise.resolve().then(() => {{ $('log').textContent = out.join('; '); }});"
    );
    FrameJsRealm::new(1)
        .eval_script(&mut dom, &script, JsLimits::web_page(), None, None, &cache)
        .expect("script");
    let log = dom.iter_slots().find(|node| node.attr("id") == Some("log"));
    log.map(|node| dom.text_content(node.slot_index))
        .unwrap_or_default()
}

#[test]
fn an_upgrade_reports_the_attributes_and_then_the_connection() {
    let log = run(
        "<x-a id=one a=1 b=2 class=c><x-a id=two></x-a></x-a>",
        "customElements.whenDefined('x-a').then(() => log('defined'));
         customElements.define('x-a', make()); log('end');",
    );
    assert_eq!(
        log,
        "new one; one a,null,1,null; one class,null,c,null; +one; new two; +two; end; defined"
    );
}

#[test]
fn every_way_to_remove_and_add_an_element_is_reported_before_the_method_returns() {
    for (change, want) in [
        ("x.remove()", "-x"),
        ("d.removeChild(x)", "-x"),
        ("d.replaceChild(document.createElement('b'), x)", "-x"),
        ("d.innerHTML = ''", "-x"),
        ("d.textContent = 'text'", "-x"),
        ("d.outerHTML = '<i></i>'", "-x"),
        ("d.replaceChildren()", "-x"),
        ("d.remove()", "-x"),
        ("x.replaceWith('text')", "-x"),
        (
            "const r = new Range(); r.selectNodeContents(d); r.deleteContents()",
            "-x",
        ),
        ("e.append(x)", "-x; +x"),
        ("e.append(d)", "-x; +x"),
        ("document.createElement('div').append(x)", "-x"),
        (
            "document.createElement('div').innerHTML = '<x-a id=n></x-a>'",
            "new n",
        ),
        ("e.innerHTML = '<x-a id=n></x-a>'", "new n; +n"),
        (
            "e.insertAdjacentHTML('beforeend', '<x-a id=n></x-a>')",
            "new n; +n",
        ),
        ("e.append(document.createElement('x-a'))", "new ; +"),
        ("e.append(x.cloneNode())", "new x; +x"),
        ("e.append(new X)", "new ; +"),
        ("e.attachShadow({mode: 'open'}).append(x)", "-x; +x"),
        ("x.remove(); x.remove(); e.append(x)", "-x; +x"),
    ] {
        let log = run(
            "<div id=d><x-a id=x></x-a></div><div id=e></div>",
            &format!(
                "const X = make(); customElements.define('x-a', X); out.length = 0;
                 const d = $('d'), e = $('e'), x = $('x'); {change}; log('end');"
            ),
        );
        assert_eq!(log, format!("{want}; end"), "{change}");
    }
}

#[test]
fn every_way_to_change_an_observed_attribute_is_reported() {
    for (change, want) in [
        ("x.setAttribute('a', 2)", "x a,1,2,null"),
        ("x.setAttribute('a', 1)", "x a,1,1,null"),
        ("x.setAttribute('A', 2)", "x a,1,2,null"),
        ("x.removeAttribute('a')", "x a,1,null,null"),
        ("x.toggleAttribute('a')", "x a,1,null,null"),
        ("x.setAttribute('b', 2)", ""),
        ("x.className = 'k'", "x class,null,k,null"),
        ("x.classList.add('k')", "x class,null,k,null"),
        ("x.removeAttribute('class')", ""),
    ] {
        let log = run(
            "<x-a id=x a=1></x-a>",
            &format!(
                "customElements.define('x-a', make()); out.length = 0;
                 const x = $('x'); {change}; log('end');"
            ),
        );
        let want = if want.is_empty() {
            "end".to_owned()
        } else {
            format!("{want}; end")
        };
        assert_eq!(log, want, "{change}");
    }
}

#[test]
fn a_callback_can_change_the_page_again() {
    let log = run(
        "<div id=d></div>",
        "customElements.define('x-in', class extends HTMLElement {
           connectedCallback() { log('in'); }
           disconnectedCallback() { log('out'); }
         });
         customElements.define('x-a', class extends HTMLElement {
           connectedCallback() {
             log('start'); this.innerHTML = '<x-in></x-in>'; log('filled');
             this.firstChild.remove(); log('emptied');
             if (!this.done) { this.done = true; this.remove(); log('gone'); }
           }
           disconnectedCallback() { log('left ' + this.isConnected); }
         });
         const promise = Promise.resolve().then(() => log('microtask'));
         $('d').innerHTML = '<x-a></x-a>'; log('end');",
    );
    assert_eq!(
        log,
        "start; in; filled; out; emptied; left false; gone; end; microtask"
    );
}

#[test]
fn events_that_script_sends_do_not_run_the_microtasks() {
    let log = run(
        "",
        "const target = new EventTarget(), stop = new AbortController();
         const add = name => () => { log(name); Promise.resolve().then(() => log('later')); };
         target.addEventListener('x', add('one')); target.addEventListener('x', add('two'));
         stop.signal.addEventListener('abort', add('three'));
         target.dispatchEvent(new Event('x')); stop.abort(); log('end');",
    );
    assert_eq!(log, "one; two; three; end; later; later; later");
}
