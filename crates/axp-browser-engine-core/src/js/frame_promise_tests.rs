//! Tests for promise callbacks across frames and for DOM writes that change nothing.

use crate::dom::parse_html_chunked;
use crate::js::backend::JsLimits;
use crate::js::realm::FrameJsRealm;

#[test]
fn parent_listener_on_frame_node_sees_parent_globals() {
    let mut dom = parse_html_chunked(
        r#"<html><body><iframe id="f"></iframe><div id="out"></div></body></html>"#,
    );
    let mut realm = FrameJsRealm::new(1);
    let cache = crate::js::FetchCacheMap::default();
    let script = r#"
        var log = [];
        var frame = document.getElementById('f');
        var cw = frame.contentWindow;
        var cd = frame.contentDocument;
        cw.FRAME_TAG = 'child-1';
        var btn = cd.createElement('button');
        cd.body.appendChild(btn);
        btn.addEventListener('click', function() {
            log.push('click:' + window.FRAME_TAG + ':' + (document === cd));
            Promise.resolve('ok').then(function(v) {
                log.push('then:' + v + ':' + window.FRAME_TAG + ':' + (document === cd));
            });
            Promise.reject('err').catch(function(e) {
                log.push('catch:' + e + ':' + window.FRAME_TAG + ':' + (document === cd));
            }).finally(function() {
                log.push('finally:' + window.FRAME_TAG + ':' + (document === cd));
            });
        });
        btn.click();
        log.push('after-click:' + (typeof window.FRAME_TAG));
        Promise.resolve().then(function() {
            log.push('parent-then:' + (document !== cd));
        }).then(function() {
            document.getElementById('out').textContent = log.join('|');
        });
    "#;
    realm
        .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
        .expect("eval script");
    let out_slot = dom
        .iter_slots()
        .find(|s| s.attr("id") == Some("out"))
        .expect("out div");
    assert_eq!(
        dom.text_content(out_slot.slot_index),
        "click:undefined:false|after-click:undefined|then:ok:undefined:false|catch:err:undefined:false|parent-then:true|finally:undefined:false"
    );
}

#[test]
fn parent_promise_callbacks_run_after_iframe_removal() {
    let mut dom = parse_html_chunked(
        r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
    );
    let mut realm = FrameJsRealm::new(1);
    let cache = crate::js::FetchCacheMap::default();
    let script = r#"
        var log = [];
        var host = document.getElementById('host');
        var f1 = document.createElement('iframe');
        host.appendChild(f1);
        var b1 = f1.contentDocument.createElement('button');
        f1.contentDocument.body.appendChild(b1);
        b1.addEventListener('click', function() {
            Promise.resolve('stale').then(function(v) {
                log.push('f1:' + v);
            });
        });
        b1.click();
        host.removeChild(f1);

        var f2 = document.createElement('iframe');
        host.appendChild(f2);
        f2.contentWindow.TAG = 'f2-live';
        var b2 = f2.contentDocument.createElement('button');
        f2.contentDocument.body.appendChild(b2);
        b2.addEventListener('click', function() {
            Promise.resolve('ok').then(function(v) {
                log.push('f2:' + v + ':' + window.TAG);
            });
        });
        b2.click();
        Promise.resolve().then(function() {
            document.getElementById('out').textContent = log.join('|');
        });
    "#;
    realm
        .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
        .expect("eval script");
    let out_slot = dom
        .iter_slots()
        .find(|s| s.attr("id") == Some("out"))
        .expect("out div");
    assert_eq!(
        dom.text_content(out_slot.slot_index),
        "f1:stale|f2:ok:undefined"
    );
}

#[test]
fn noop_dom_writes_do_not_bump_mutation_epoch() {
    let mut dom = parse_html_chunked(
        r#"<html><body><input id="cb" class="a b" data-k="v" checked /></body></html>"#,
    );
    let mut realm = FrameJsRealm::new(1);
    let cache = crate::js::FetchCacheMap::default();
    realm
        .eval_script(
            &mut dom,
            "var el = document.getElementById('cb');",
            JsLimits::default(),
            None,
            None,
            &cache,
        )
        .expect("init");
    let epoch_before = dom.mutation_epoch();
    let noop_script = r#"
        el.setAttribute('data-k', 'v');
        el.setAttributeNS(null, 'data-k', 'v');
        el.removeAttribute('nonexistent');
        el.checked = true;
        el.classList.add('a');
        el.classList.remove('z');
        el.classList.toggle('a', true);
        el.classList.toggle('z', false);
    "#;
    realm
        .eval_script(
            &mut dom,
            noop_script,
            JsLimits::default(),
            None,
            None,
            &cache,
        )
        .expect("noop writes");
    assert_eq!(dom.mutation_epoch(), epoch_before);

    realm
        .eval_script(
            &mut dom,
            "el.setAttribute('data-k', 'v2');",
            JsLimits::default(),
            None,
            None,
            &cache,
        )
        .expect("real write");
    assert!(dom.mutation_epoch() > epoch_before);
}
