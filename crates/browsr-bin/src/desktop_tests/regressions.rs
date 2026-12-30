#![cfg(test)]

use super::live_loop::{run_bench_url_until_done, run_live_loop_until_done};
use crate::desktop::*;
async fn spawn_http_router(
    handler: impl Fn(String, String) -> (String, String, String) + Send + Sync + 'static,
) -> (String, u16, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind router");
    let port = listener.local_addr().expect("router addr").port();
    let origin = format!("http://127.0.0.1:{port}");
    let handler = Arc::new(handler);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_owned();
                let (status, ct, body) = handler(path, req.into_owned());
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });
    (origin, port, task)
}

async fn assert_both_modes(url: &str, expected: &str, label: &str) {
    for mode in ["bench-url", "live-loop"] {
        let out = if mode == "bench-url" {
            Box::pin(run_bench_url_until_done(url.to_owned())).await
        } else {
            Box::pin(run_live_loop_until_done(url)).await
        };
        assert_eq!(out, expected, "{mode} {label}");
    }
}

fn trap_probe_js(expr: &str, loc_expr: &str) -> String {
    format!(
        r#"function probe(t, loc, ownLoc) {{
  var fails = [];
  function ok(cond, name) {{ if (!cond) fails.push(name); }}
  function isSec(fn) {{ try {{ fn(); return false; }} catch (e) {{ return e && e.name === 'SecurityError'; }} }}
  var pmDesc = Object.getOwnPropertyDescriptor(t, 'postMessage');
  ok(pmDesc && pmDesc.enumerable === false && pmDesc.configurable === true, 'pmDesc');
  ok(Object.getOwnPropertyDescriptor(t, 'then') === undefined, 'then');
  ok(Object.getOwnPropertyDescriptor(t, Symbol.toStringTag) === undefined, 'toStringTag');
  ok(Object.getOwnPropertyDescriptor(t, Symbol.hasInstance) === undefined, 'hasInstance');
  ok(Object.getOwnPropertyDescriptor(t, Symbol.isConcatSpreadable) === undefined, 'concat');
  ok(isSec(function() {{ Object.getOwnPropertyDescriptor(t, 'secret'); }}), 'descSec');
  var hDesc = Object.getOwnPropertyDescriptor(loc, 'href');
  ok(hDesc && hDesc.get === undefined, 'locHrefGet');
  ok(isSec(function() {{ Object.defineProperty(t, 'x', {{ value: 1 }}); }}), 'defSec');
  ok(isSec(function() {{ delete t.secret; }}), 'delSec');
  ok(isSec(function() {{ t.secret = 1; }}), 'setSec');
  ok(Object.getPrototypeOf(t) === null, 'protoNull');
  ok(Reflect.setPrototypeOf(t, null) === true, 'setProtoNull');
  ok(Reflect.setPrototypeOf(t, {{}}) === false, 'setProtoObj');
  ok(Object.isExtensible(t) === true, 'isExt');
  ok(Reflect.preventExtensions(t) === false, 'prevExt');
  ok(Object.keys({{ ...t }}).length === 0, 'spread');
  var fi = 0; for (var k in t) fi++; ok(fi === 0, 'forIn');
  ok(Object.entries(t).length === 0, 'entries');
  ok(typeof t.postMessage === 'function' && t.postMessage !== null, 'pmFn');
  ok(typeof t.close === 'function', 'closeFn');
  ok(typeof t.focus === 'function', 'focusFn');
  ok(typeof t.blur === 'function', 'blurFn');
  ok(typeof loc.replace === 'function', 'repFn');
  var ownGet = Object.getOwnPropertyDescriptor(ownLoc, 'href');
  ok(isSec(function() {{ ownGet.get.call(loc); }}), 'hrefCallSec');
  return fails.length === 0 ? 'OK' : fails.join(',');
}}
var _tgt = {expr};
var _loc = {loc_expr};"#
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_item1_cross_origin_proxy_traps_both_directions() {
    let (ob, _pb, srv_b) = spawn_http_router(|path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        if p == "/child.html" {
            let probe = trap_probe_js("window.parent", "window.parent.location");
            let body = format!(
                r#"<!doctype html><body><script>
window.secret = 'cs';
{probe}
var c2p = probe(_tgt, _loc, window.location);
var topOk = probe(window.top, window.top.location, window.location);
var opNull = window.opener === null;
window.parent.postMessage(c2p + ':' + topOk + ':' + opNull, '*');
</script></body>"#
            );
            ("200 OK".to_owned(), "text/html".to_owned(), body)
        } else {
            (
                "404 Not Found".to_owned(),
                "text/plain".to_owned(),
                "nf".to_owned(),
            )
        }
    })
    .await;
    let ob_for_a = ob.clone();
    let (oa, _pa, srv_a) = spawn_http_router(move |path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            if p == "/parent.html" {
                let probe = trap_probe_js("f.contentWindow", "f.contentWindow.location");
                let body = format!(
                    r#"<!doctype html><body><iframe id="f" src="{ob_for_a}/child.html"></iframe><script>
window.parentSecret = 'ps';
var f = document.getElementById('f');
window.addEventListener('message', function(e) {{
  {probe}
  var p2c = probe(_tgt, _loc, window.location);
  var esOk = probe(e.source, e.source.location, window.location);
  var f0Ok = probe(window.frames[0], window.frames[0].location, window.location);
  var pmSame = f.contentWindow.postMessage instanceof Function;
  var d = document.createElement('div'); d.id = 'done';
  d.textContent = 'p2c=' + p2c + '|es=' + esOk + '|f0=' + f0Ok + '|c2p=' + e.data + '|pmFn=' + pmSame;
  document.body.appendChild(d);
}});
</script></body>"#
                );
                ("200 OK".to_owned(), "text/html".to_owned(), body)
            } else {
                ("404 Not Found".to_owned(), "text/plain".to_owned(), "nf".to_owned())
            }
        })
        .await;
    assert_both_modes(
        &format!("{oa}/parent.html"),
        "p2c=OK|es=OK|f0=OK|c2p=OK:OK:true|pmFn=true",
        "item1",
    )
    .await;
    srv_a.abort();
    srv_b.abort();
}

#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_item2_origin_keyed_storage_isolation() {
    let (_tmp, port_b, srv_b) = spawn_http_router(|path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        if p == "/child.html" {
            let body = r#"<!doctype html><body><script>
try {
  var ls = localStorage.getItem('k');
  var ss = sessionStorage.getItem('k');
  var ck = document.cookie;
  localStorage.setItem('child_k', 'child_v');
  sessionStorage.setItem('child_k', 'child_v');
  document.cookie = 'ck=child';
  var bcGot = false;
  var bc = new BroadcastChannel('iso');
  bc.onmessage = function() { bcGot = true; };
  var req = indexedDB.open('iso_db', 1);
  req.onsuccess = function() {
    try {
      var db = req.result;
      var hasStore = db && db.objectStoreNames && db.objectStoreNames.contains('s');
      setTimeout(function() {
        window.parent.postMessage([
          location.origin,
          'ls=' + ls, 'ss=' + ss, 'ck=' + (ck === ''), 'idb=' + Boolean(hasStore), 'bc=' + bcGot
        ].join(','), '*');
      }, 50);
    } catch (e2) {
      window.parent.postMessage(location.origin + ',sucErr=' + e2, '*');
    }
  };
  req.onerror = function(ev) {
    window.parent.postMessage(location.origin + ',idbErr=' + ev, '*');
  };
} catch (err) {
  window.parent.postMessage(location.origin + ',err=' + err, '*');
}
</script></body>"#
                .to_owned();
            ("200 OK".to_owned(), "text/html".to_owned(), body)
        } else {
            (
                "404 Not Found".to_owned(),
                "text/plain".to_owned(),
                "nf".to_owned(),
            )
        }
    })
    .await;
    let ob = format!("http://127.0.0.1:{port_b}");
    let ob_local = format!("http://localhost:{port_b}");
    let ob_c = ob.clone();
    let ol_c = ob_local.clone();
    let (oa, _pa, srv_a) = spawn_http_router(move |path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            if p == "/parent.html" {
                let body = format!(
                    r#"<!doctype html><body>
<iframe id="f1" src="{ob_c}/child.html"></iframe>
<iframe id="f2" src="{ol_c}/child.html"></iframe>
<script>
var got = {{}};
try {{
  localStorage.setItem('k', 'top_v');
  sessionStorage.setItem('k', 'top_v');
  document.cookie = 'ck=top';
  var req = indexedDB.open('iso_db', 1);
  req.onupgradeneeded = function() {{ req.result.createObjectStore('s'); }};
  var bc = new BroadcastChannel('iso');
  setTimeout(function() {{ bc.postMessage('ping'); }}, 10);
}} catch (err) {{
  var de = document.createElement('div'); de.id = 'done'; de.textContent = 'TOP_ERR=' + err; document.body.appendChild(de);
}}
window.addEventListener('message', function(e) {{
  var s = String(e.data);
  if (s.indexOf('127.0.0.1:{port_b}') !== -1) got.p = s.split(',').slice(1).join(',');
  if (s.indexOf('localhost:{port_b}') !== -1) got.h = s.split(',').slice(1).join(',');
  if (got.p && got.h) {{
    var d = document.createElement('div'); d.id = 'done';
    d.textContent = 'p=[' + got.p + ']|h=[' + got.h + ']|topHasChild=' + (localStorage.getItem('child_k') !== null);
    document.body.appendChild(d);
  }}
}});
setTimeout(function() {{
  if (!document.getElementById('done')) {{
    var d = document.createElement('div'); d.id = 'done';
    d.textContent = 'PARTIAL p=' + got.p + ' h=' + got.h;
    document.body.appendChild(d);
  }}
}}, 500);
</script></body>"#
                );
                ("200 OK".to_owned(), "text/html".to_owned(), body)
            } else {
                ("404 Not Found".to_owned(), "text/plain".to_owned(), "nf".to_owned())
            }
        })
        .await;
    assert_both_modes(
            &format!("{oa}/parent.html"),
            "p=[ls=null,ss=null,ck=false,idb=false,bc=false]|h=[ls=null,ss=null,ck=true,idb=false,bc=false]|topHasChild=false",
            "item2",
        )
        .await;
    srv_a.abort();
    srv_b.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_item3_html_structured_clone_all_channels() {
    let (oa, _pa, srv_a) = spawn_http_router(|path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            if p == "/clone.html" {
                let body = r#"<!doctype html><body><script>
function checkPayload(c) {
  var ok = [];
  ok.push(c.dt instanceof Date && c.dt.getTime() === 1700000000000);
  ok.push(c.re instanceof RegExp && c.re.source === 'abc' && c.re.flags === 'gi');
  ok.push(c.mp instanceof Map && c.mp.get('self') === c.mp);
  ok.push(c.st instanceof Set && c.st.has(c.st));
  ok.push(c.er instanceof TypeError && c.er.message === 'boom');
  ok.push(typeof c.bb === 'object' && c.bb.valueOf() === true);
  ok.push(typeof c.bn === 'object' && c.bn.valueOf() === 42);
  ok.push(typeof c.bs === 'object' && c.bs.valueOf() === 'hi');
  ok.push(typeof c.bi === 'bigint' && c.bi === 12345678901234567890n);
  ok.push(typeof c.bbi === 'object' && c.bbi.valueOf() === 9n);
  ok.push(c.v1.buffer === c.v2.buffer && c.v1[0] === 7 && c.v2.getUint8(1) === 8);
  ok.push(c.sp.length === 3 && !(1 in c.sp) && c.sp[2] === 'z');
  ok.push(c.bl.size === 3 && c.bl.type === 'text/plain');
  ok.push(c.fl.name === 'a.txt' && c.fl.size === 2);
  ok.push(c.im.width === 1 && c.im.height === 1 && c.im.data[0] === 255);
  return ok.every(Boolean) ? 'true' : ok.map(function(x,i){return x?'':i;}).filter(Boolean).join(',');
}
function makePayload() {
  var mp = new Map(); mp.set('self', mp);
  var st = new Set(); st.add(st);
  var ab = new Uint8Array([7, 8, 9, 10]).buffer;
  var sp = []; sp[0] = 'a'; sp[2] = 'z';
  return {
    dt: new Date(1700000000000), re: /abc/gi, mp: mp, st: st,
    er: new TypeError('boom'),
    bb: new Boolean(true), bn: new Number(42), bs: new String('hi'),
    bi: 12345678901234567890n, bbi: Object(9n),
    v1: new Uint8Array(ab, 0, 2), v2: new DataView(ab, 0, 4),
    sp: sp, bl: new Blob(['hey'], { type: 'text/plain' }),
    fl: new File(['ok'], 'a.txt', { type: 'text/plain', lastModified: 100 }),
    im: { width: 1, height: 1, data: new Uint8ClampedArray([255, 0, 0, 255]) }
  };
}
var res = {};
var finish = function() {
  if (res.mc !== undefined && res.pm !== undefined && res.wk !== undefined) {
    if (document.getElementById('done')) return;
    var d = document.createElement('div'); d.id = 'done';
    d.textContent = 'sc=' + res.sc + '|dt=' + res.dtErr + '|fn=' + res.fnErr + '|hs=' + res.hs + '|mc=' + res.mc + '|pm=' + res.pm + '|wk=' + res.wk;
    document.body.appendChild(d);
  }
};
try {
  res.sc = checkPayload(structuredClone(makePayload()));
  var dtErr = 'none';
  var tbuf = new Uint8Array([1, 2]).buffer;
  structuredClone(tbuf, { transfer: [tbuf] });
  try { structuredClone(tbuf, { transfer: [tbuf] }); } catch (e) { dtErr = e && e.name; }
  var fnErr = 'none';
  try { structuredClone(function() {}); } catch (e) { fnErr = e && e.name; }
  res.dtErr = dtErr === 'DataCloneError' && tbuf.byteLength === 0;
  res.fnErr = fnErr === 'DataCloneError';
  history.replaceState(makePayload(), '');
  res.hs = checkPayload(history.state);
  var mc = new MessageChannel();
  mc.port1.onmessage = function(e) { res.mc = checkPayload(e.data); finish(); };
  mc.port2.postMessage(makePayload());
  window.addEventListener('message', function(e) { if (e.data && e.data.dt) { res.pm = checkPayload(e.data); finish(); } });
  window.postMessage(makePayload(), '*');
  var wAlive = false;
  setTimeout(function() {
    var wurl = URL.createObjectURL(new Blob(['postMessage("ALIVE");onmessage=function(e){postMessage(e.data);};'], { type: 'text/javascript' }));
    var w = new Worker(wurl);
    w.onmessage = function(e) { if (e.data === 'ALIVE') { wAlive = true; return; } res.wk = checkPayload(e.data); finish(); w.terminate(); };
    w.onerror = function(e) { res.wk = 'ERR:' + (e && e.message); finish(); w.terminate(); };
    w.postMessage(makePayload());
  }, 20);
  setTimeout(function() {
    finish();
    if (!document.getElementById('done')) {
      var d = document.createElement('div'); d.id = 'done';
      d.textContent = 'PARTIAL ' + JSON.stringify({sc:res.sc,dt:res.dtErr,fn:res.fnErr,hs:res.hs,mc:res.mc,pm:res.pm,wk:res.wk,wAlive:wAlive});
      document.body.appendChild(d);
    }
  }, 3000);
} catch (err) {
  var d = document.createElement('div'); d.id = 'done';
  d.textContent = 'ERR=' + err;
  document.body.appendChild(d);
}
</script></body>"#.to_owned();
                ("200 OK".to_owned(), "text/html".to_owned(), body)
            } else {
                ("404 Not Found".to_owned(), "text/plain".to_owned(), "nf".to_owned())
            }
        })
        .await;
    assert_both_modes(
        &format!("{oa}/clone.html"),
        "sc=true|dt=true|fn=true|hs=true|mc=true|pm=true|wk=true",
        "item3",
    )
    .await;
    srv_a.abort();
}

#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_item4_cookie_referrer_get_root_node_timers_content_window() {
    let (ob, _pb, srv_b) = spawn_http_router(|path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            let body = match p {
                "/ref_x.html" => r#"<!doctype html><body><script>
try { window.parent.postMessage('rx=' + document.referrer, '*'); } catch (e) { window.parent.postMessage('rx=ERR:' + e, '*'); }
</script></body>"#
                    .to_owned(),
                "/nav_x.html" => r#"<!doctype html><body><script>
try { window.parent.postMessage('navReady', '*'); } catch (e) { window.parent.postMessage('navErr=' + e, '*'); }
</script></body>"#
                    .to_owned(),
                _ => "nf".to_owned(),
            };
            ("200 OK".to_owned(), "text/html".to_owned(), body)
        })
        .await;
    let ob_for_a = ob.clone();
    let (oa, _pa, srv_a) = spawn_http_router(move |path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            let body = match p {
                "/main_dom.html" => format!(
                    r#"<!doctype html><body>
<iframe id="same" src="/ref_same.html"></iframe>
<iframe id="xorig" src="{ob_for_a}/ref_x.html"></iframe>
<script>
var out = {{}};
out.ckEmpty = document.cookie === '';
out.topRef = document.referrer === '';
var det = document.createElement('div');
out.grDet = det.getRootNode() === det;
var con = document.createElement('div'); document.body.appendChild(con);
out.grCon = con.getRootNode() === document;
var host = document.createElement('div'); document.body.appendChild(host);
var sr = host.attachShadow({{ mode: 'open' }});
var inner = document.createElement('span'); sr.appendChild(inner);
out.grSr = inner.getRootNode() === sr;
out.grComp = inner.getRootNode({{ composed: true }}) === document;
window.addEventListener('message', function(e) {{
  var s = String(e.data);
  if (s.indexOf('rs=') === 0) out.rs = s.slice(3);
  if (s.indexOf('rx=') === 0) out.rx = s.slice(3);
  if (out.rs !== undefined && out.rx !== undefined) {{
    var d = document.createElement('div'); d.id = 'done';
    d.textContent = [
      'ck=' + out.ckEmpty, 'tr=' + out.topRef,
      'gr=' + (out.grDet && out.grCon && out.grSr && out.grComp),
      'rs=' + (out.rs === location.href),
      'rx=' + (out.rx === location.origin + '/')
    ].join('|');
    document.body.appendChild(d);
  }}
}});
</script></body>"#
                ),
                "/main_timers.html" => r#"<!doctype html><body>
<iframe src="/ref_same.html"></iframe>
<script>
window._tOk = false; window._iCnt = 0; window._iid = null;
setTimeout("window._tOk = true;", 0);
window._iid = setInterval("window._iCnt++; if (window._iCnt >= 2) clearInterval(window._iid);", 5);
window.addEventListener('message', function(e) {
  if (String(e.data).indexOf('ifTimer=') === 0) {
    setTimeout(function() {
      var d = document.createElement('div'); d.id = 'done';
      d.textContent = 't=' + (window._tOk && window._iCnt >= 2 && e.data === 'ifTimer=true');
      document.body.appendChild(d);
    }, 60);
  }
});
</script></body>"#
                    .to_owned(),
                "/main_cw.html" => format!(
                    r#"<!doctype html><body>
<iframe id="nav" src="/nav_same.html"></iframe>
<script>
var navFrame = document.getElementById('nav');
var wBefore = navFrame.contentWindow;
window.addEventListener('message', function(e) {{
  if (e.data === 'sameReady') {{ navFrame.src = '{ob_for_a}/nav_x.html'; }}
  if (e.data === 'navReady') {{
    var wAfter = navFrame.contentWindow;
    var sec = false; try {{ wBefore.document; }} catch (err) {{ sec = err && err.name === 'SecurityError'; }}
    var d = document.createElement('div'); d.id = 'done';
    d.textContent = 'cw=' + ((wBefore === wAfter) && sec && (wBefore.closed === false) && (navFrame.contentDocument === null));
    document.body.appendChild(d);
  }}
}});
</script></body>"#
                ),
                "/main_noref.html" => format!(
                    r#"<!doctype html><head><meta name="referrer" content="no-referrer"></head><body>
<iframe src="{ob_for_a}/ref_x.html"></iframe>
<script>
window.addEventListener('message', function(e) {{
  var d = document.createElement('div'); d.id = 'done';
  d.textContent = 'rn=' + (e.data === 'rx=');
  document.body.appendChild(d);
}});
</script></body>"#
                ),
                "/ref_same.html" => r#"<!doctype html><body><script>
window._ifOk = false;
setTimeout("window._ifOk = true; window.parent.postMessage('ifTimer=' + window._ifOk, '*');", 0);
window.parent.postMessage('rs=' + document.referrer, '*');
</script></body>"#
                    .to_owned(),
                "/nav_same.html" => r#"<!doctype html><body><script>window.parent.postMessage('sameReady', '*');</script></body>"#
                    .to_owned(),
                _ => "nf".to_owned(),
            };
            ("200 OK".to_owned(), "text/html".to_owned(), body)
        })
        .await;
    assert_both_modes(&format!("{oa}/main_noref.html"), "rn=true", "item4-noref").await;
    assert_both_modes(
        &format!("{oa}/main_dom.html"),
        "ck=true|tr=true|gr=true|rs=true|rx=true",
        "item4-dom",
    )
    .await;
    assert_both_modes(&format!("{oa}/main_timers.html"), "t=true", "item4-timers").await;
    assert_both_modes(&format!("{oa}/main_cw.html"), "cw=true", "item4-cw").await;
    srv_a.abort();
    srv_b.abort();
}

async fn spawn_http_router_headers<F>(handler: F) -> (String, u16, tokio::task::JoinHandle<()>)
where
    F: Fn(String, String) -> (String, Vec<(String, String)>, String) + Send + Sync + 'static,
{
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind router");
    let port = listener.local_addr().expect("router addr").port();
    let origin = format!("http://127.0.0.1:{port}");
    let handler = Arc::new(handler);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_owned();
                let (status, headers, body) = handler(path, req.into_owned());
                let mut resp = format!("HTTP/1.1 {status}\r\n");
                for (k, v) in headers {
                    resp.push_str(&format!("{k}: {v}\r\n"));
                }
                resp.push_str(&format!(
                    "Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ));
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });
    (origin, port, task)
}

#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_item1_callbacks_in_registering_frame_and_removed_iframe() {
    let (ob, _pb, srv_b) = spawn_http_router(|path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            match p {
                "/x.json" => (
                    "200 OK".to_owned(),
                    "application/json".to_owned(),
                    r#"{"ok":1}"#.to_owned(),
                ),
                "/w.js" => (
                    "200 OK".to_owned(),
                    "application/javascript".to_owned(),
                    "self.onmessage=function(e){self.postMessage(e.data);};".to_owned(),
                ),
                "/child.html" => (
                    "200 OK".to_owned(),
                    "text/html".to_owned(),
                    r#"<!doctype html><head><title>CT</title></head><body><div id="m"></div><div id="r"></div><script>
var results = {};
var diffs = [];
var expected = ['mo','wk','mc','bc','idb','xhr','fr','io','ro','ric','ce','rs','ab','to'];
function check(name) {
  var titleOk = document.title === 'CT';
  var secVarOk = typeof window.secretVar === 'undefined';
  var secParOk = false;
  try { var d = window.parent.document; } catch (e) { secParOk = !!(e && e.name === 'SecurityError'); }
  if (!titleOk || !secVarOk || !secParOk) {
    diffs.push('DIFF:' + name + ':t=' + document.title + ',sv=' + typeof window.secretVar + ',sp=' + secParOk);
  }
  results[name] = true;
  if (Object.keys(results).length === expected.length) {
    var msg = diffs.length === 0 ? 'OK:' + expected.length : diffs.join(';');
    window.parent.postMessage(msg, '*');
  }
}
var mEl = document.getElementById('m');
new MutationObserver(function() { check('mo'); }).observe(mEl, { childList: true });
mEl.appendChild(document.createElement('span'));
try {
  var w = new Worker('/w.js');
  w.onmessage = function() { check('wk'); };
  w.postMessage('ping');
} catch (_) { check('wk'); }
var ch = new MessageChannel();
ch.port1.onmessage = function() { check('mc'); };
ch.port2.postMessage('hi');
var bc1 = new BroadcastChannel('axp-cb-test');
var bc2 = new BroadcastChannel('axp-cb-test');
bc1.onmessage = function() { check('bc'); };
bc2.postMessage('bc');
var req = indexedDB.open('axp_cb_db', 1);
req.onsuccess = function() { check('idb'); };
req.onerror = function() { check('idb'); };
var xhr = new XMLHttpRequest();
xhr.open('GET', '/x.json', true);
xhr.onload = function() { check('xhr'); };
xhr.send();
var fr = new FileReader();
fr.onload = function() { check('fr'); };
fr.readAsText(new Blob(['hello']));
var io = new IntersectionObserver(function() { check('io'); });
io.observe(document.getElementById('r'));
var ro = new ResizeObserver(function() { check('ro'); });
ro.observe(document.getElementById('r'));
requestIdleCallback(function() { check('ric'); });
customElements.define('cb-el', class extends HTMLElement { connectedCallback() { check('ce'); } });
document.body.appendChild(document.createElement('cb-el'));
var rs = new ReadableStream({ start: function(c) { c.enqueue('v'); c.close(); } });
rs.getReader().read().then(function() { check('rs'); });
var ac = new AbortController();
ac.signal.addEventListener('abort', function() { check('ab'); });
ac.abort();
setTimeout(function() { check('to'); }, 0);
</script></body>"#
                        .to_owned(),
                ),
                "/removed.html" => (
                    "200 OK".to_owned(),
                    "text/html".to_owned(),
                    r#"<!doctype html><body><script>
setTimeout(function() { window.parent.postMessage('LEAKED', '*'); }, 40);
window.parent.postMessage('REM_ARMED', '*');
</script></body>"#
                        .to_owned(),
                ),
                _ => (
                    "404 Not Found".to_owned(),
                    "text/plain".to_owned(),
                    "nf".to_owned(),
                ),
            }
        })
        .await;
    let ob_for_a = ob.clone();
    let (oa, _pa, srv_a) = spawn_http_router(move |path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            let body = match p {
                "/main.html" => format!(
                    r#"<!doctype html><head><title>PT</title></head><body>
<iframe id="f1" src="{ob_for_a}/child.html"></iframe>
<iframe id="f2" src="{ob_for_a}/removed.html"></iframe>
<script>
window.secretVar = 'TOP_SECRET';
var childRes = null;
var leaked = false;
var remDone = false;
function finish() {{
  if (childRes !== null && remDone) {{
    var d = document.createElement('div'); d.id = 'done';
    d.textContent = childRes + '|leaked=' + leaked;
    document.body.appendChild(d);
  }}
}}
window.addEventListener('message', function(e) {{
  if (e.data === 'REM_ARMED') {{
    var f2 = document.getElementById('f2');
    if (f2 && f2.parentNode) f2.parentNode.removeChild(f2);
    setTimeout(function() {{ remDone = true; finish(); }}, 90);
  }} else if (e.data === 'LEAKED') {{
    leaked = true;
  }} else if (typeof e.data === 'string' && (e.data.indexOf('OK:') === 0 || e.data.indexOf('DIFF:') === 0)) {{
    childRes = e.data;
    finish();
  }}
}});
</script></body>"#
                ),
                _ => "nf".to_owned(),
            };
            ("200 OK".to_owned(), "text/html".to_owned(), body)
        })
        .await;
    assert_both_modes(
        &format!("{oa}/main.html"),
        "OK:14|leaked=false",
        "item1-callbacks",
    )
    .await;
    srv_a.abort();
    srv_b.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_item2_structured_clone_edge_cases() {
    let (origin, _port, srv) = spawn_http_router(|path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            if p == "/sc.html" {
                let body = r#"<!doctype html><body><script>
var fails = [];
function ok(c, n) { if (!c) fails.push(n); }
function deep(n) { var o = { leaf: 1 }; for (var i = 0; i < n; i++) o = { n: o }; return o; }
function dl(o) { var d = 0; while (o && o.n) { d++; o = o.n; } return d; }
ok(dl(structuredClone(deep(10000))) === 10000, 'depth10k');
var ls = '\ud800x';
var cls = structuredClone(ls);
ok(cls.length === 2 && cls.charCodeAt(0) === 0xd800 && cls.charCodeAt(1) === 120, 'loneSurrStr');
var ko = {}; ko['\ud800'] = 1;
var cko = structuredClone(ko);
ok(cko['\ud800'] === 1 && Object.keys(cko)[0].charCodeAt(0) === 0xd800, 'loneSurrKey');
var nul = structuredClone('a\0b');
ok(nul.length === 3 && nul.charCodeAt(1) === 0, 'nulStr');
var a = [1, , 3]; a.x = 9;
var qa = structuredClone(a);
ok(qa.length === 3 && !(1 in qa) && qa.x === 9, 'sparseExtra');
var po = JSON.parse('{"__proto__":{"z":1}}');
var qp = structuredClone(po);
ok(Object.getOwnPropertyNames(qp).indexOf('__proto__') !== -1 && qp.z === undefined, 'protoOwn');
var symErr = '';
try { structuredClone(Object(Symbol())); } catch (e) { symErr = e && e.name; }
ok(symErr === 'DataCloneError', 'symObj');
var buf = new ArrayBuffer(8);
new Uint8Array(buf)[0] = 42;
var cbuf = structuredClone(buf, { transfer: new Set([buf]) });
ok(buf.byteLength === 0 && new Uint8Array(cbuf)[0] === 42, 'iterTransfer');
var mapProto = Map.prototype;
var origMapSet = mapProto.set;
mapProto.set = function() { throw new Error('POISON'); };
var m = new Map();
origMapSet.call(m, 'k', 7);
delete window.Map;
var cm = structuredClone(m);
mapProto.set = origMapSet;
ok(cm.get('k') === 7, 'patchedMap');
ok(typeof __axp_clone_helpers === 'undefined', 'noGlobalHelpers');
var mc1 = new MessageChannel();
var scPort = structuredClone(mc1.port1, { transfer: [mc1.port1] });
var portOk = false;
var mc2 = new MessageChannel();
function finishSc() {
  var d = document.createElement('div'); d.id = 'done';
  d.textContent = fails.length === 0 && portOk && !!scPort ? 'OK' : fails.join(',') + '|port=' + portOk;
  document.body.appendChild(d);
}
window.addEventListener('message', function(e) {
  if (e.data === 'ports') {
    var tp = e.ports && e.ports[0];
    if (!tp) { finishSc(); return; }
    tp.onmessage = function(ev) {
      portOk = ev.data === 'go';
      finishSc();
    };
    mc2.port2.postMessage('go');
  }
});
window.postMessage('ports', '*', [mc2.port1]);
</script></body>"#
                    .to_owned();
                ("200 OK".to_owned(), "text/html".to_owned(), body)
            } else {
                ("404 Not Found".to_owned(), "text/plain".to_owned(), "nf".to_owned())
            }
        })
        .await;
    assert_both_modes(&format!("{origin}/sc.html"), "OK", "item2-structured-clone").await;
    srv.abort();
}

#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_item3_cookie_jar_bidirectional_sync() {
    let (ob, _pb, srv_b) = spawn_http_router_headers(|path, req| {
        let p = path.split('?').next().unwrap_or("/");
        let cookie_hdr = req
            .lines()
            .find(|l| l.to_ascii_lowercase().starts_with("cookie:"))
            .map(|l| l[7..].trim().to_owned())
            .unwrap_or_default();
        if p == "/cookie" {
            (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                cookie_hdr,
            )
        } else if p == "/pageb.html" {
            let body = r#"<!doctype html><body><script>
fetch('/cookie').then(function(r){return r.text();}).then(function(txt){
  window.parent.postMessage('B:' + document.cookie + '|' + txt, '*');
});
</script></body>"#
                .to_owned();
            (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/html".to_owned())],
                body,
            )
        } else {
            (
                "404 Not Found".to_owned(),
                vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                "nf".to_owned(),
            )
        }
    })
    .await;
    let ob_for_a = ob.clone();
    let (oa, _pa, srv_a) = spawn_http_router_headers(move |path, req| {
        let p = path.split('?').next().unwrap_or("/");
        let cookie_hdr = req
            .lines()
            .find(|l| l.to_ascii_lowercase().starts_with("cookie:"))
            .map(|l| l[7..].trim().to_owned())
            .unwrap_or_default();
        match p {
            "/setc" => (
                "200 OK".to_owned(),
                vec![
                    ("Content-Type".to_owned(), "text/plain".to_owned()),
                    ("Set-Cookie".to_owned(), "h1=a; Path=/".to_owned()),
                    ("Set-Cookie".to_owned(), "h2=b; Path=/; HttpOnly".to_owned()),
                ],
                "ok".to_owned(),
            ),
            "/cookie" => (
                "200 OK".to_owned(),
                vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                cookie_hdr,
            ),
            "/index.html" => {
                let body = format!(
                    r#"<!doctype html><body><script>
var fails = [];
function ok(c, n) {{ if (!c) fails.push(n); }}
ok(document.cookie.indexOf('doc=1') !== -1, 'pageSetCookie');
document.cookie = 'js1=x; path=/';
document.cookie = 'other=1; path=/other';
document.cookie = 'ho=1; path=/; HttpOnly';
document.cookie = 'fd=1; domain=example.com; path=/';
ok(document.cookie.indexOf('other=1') === -1, 'pathOtherHidden');
ok(document.cookie.indexOf('ho=1') === -1, 'scriptHttpOnlyIgnored');
ok(document.cookie.indexOf('fd=1') === -1, 'foreignDomainRefused');
fetch('/cookie').then(function(r){{return r.text();}}).then(function(c1){{
  ok(c1.indexOf('js1=x') !== -1, 'js1SentInFetch');
  return fetch('/setc');
}}).then(function(){{
  ok(document.cookie.indexOf('h1=a') !== -1, 'h1Visible');
  ok(document.cookie.indexOf('h2=b') === -1, 'h2Hidden');
  return fetch('/cookie');
}}).then(function(r){{return r.text();}}).then(function(c2){{
  ok(c2.indexOf('h2=b') !== -1, 'h2SentInFetch');
  document.cookie = 'js1=; max-age=0; path=/';
  ok(document.cookie.indexOf('js1=x') === -1, 'js1ExpiredDoc');
  return fetch('/cookie');
}}).then(function(r){{return r.text();}}).then(function(c3){{
  ok(c3.indexOf('js1=x') === -1, 'js1ExpiredFetch');
  window.addEventListener('message', function(e) {{
    var s = String(e.data);
    if (s.indexOf('B:') === 0) {{
      var parts = s.slice(2).split('|');
      ok(parts[0].indexOf('h1=a') !== -1 && parts[0].indexOf('doc=1') !== -1, 'portBDoc');
      ok(parts[1].indexOf('h2=b') !== -1, 'portBFetch');
      var d = document.createElement('div'); d.id = 'done';
      d.textContent = fails.length === 0 ? 'OK' : fails.join(',');
      document.body.appendChild(d);
    }}
  }});
  var f = document.createElement('iframe');
  f.src = '{ob_for_a}/pageb.html';
  document.body.appendChild(f);
}});
</script></body>"#
                );
                (
                    "200 OK".to_owned(),
                    vec![
                        ("Content-Type".to_owned(), "text/html".to_owned()),
                        ("Set-Cookie".to_owned(), "doc=1; Path=/".to_owned()),
                    ],
                    body,
                )
            }
            _ => (
                "404 Not Found".to_owned(),
                vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                "nf".to_owned(),
            ),
        }
    })
    .await;
    assert_both_modes(&format!("{oa}/index.html"), "OK", "item3-cookies").await;
    srv_a.abort();
    srv_b.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_item4_per_document_history_state() {
    let (ob, _pb, srv_b) = spawn_http_router(|path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        if p == "/child.html" {
            (
                "200 OK".to_owned(),
                "text/html".to_owned(),
                r#"<!doctype html><body><script>
var initialNull = history.state === null;
history.replaceState({ s: 'CSTATE' }, '');
var childVal = history.state && history.state.s;
window.parent.postMessage('H:' + initialNull + ':' + childVal, '*');
</script></body>"#
                    .to_owned(),
            )
        } else {
            (
                "404 Not Found".to_owned(),
                "text/plain".to_owned(),
                "nf".to_owned(),
            )
        }
    })
    .await;
    let ob_for_a = ob.clone();
    let (oa, _pa, srv_a) = spawn_http_router(move |path, _req| {
        let p = path.split('?').next().unwrap_or("/");
        if p == "/parent.html" {
            let body = format!(
                r#"<!doctype html><body>
<script>history.replaceState({{ s: 'PSTATE' }}, '');</script>
<iframe src="{ob_for_a}/child.html"></iframe>
<script>
window.addEventListener('message', function(e) {{
  var p = history.state && history.state.s;
  var d = document.createElement('div'); d.id = 'done';
  d.textContent = String(e.data) + '|P:' + p;
  document.body.appendChild(d);
}});
</script></body>"#
            );
            ("200 OK".to_owned(), "text/html".to_owned(), body)
        } else {
            (
                "404 Not Found".to_owned(),
                "text/plain".to_owned(),
                "nf".to_owned(),
            )
        }
    })
    .await;
    assert_both_modes(
        &format!("{oa}/parent.html"),
        "H:true:CSTATE|P:PSTATE",
        "item4-history-state",
    )
    .await;
    srv_a.abort();
    srv_b.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_item5_fourteen_callback_events() {
    let (origin, _port, srv) = spawn_http_router_headers(|path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            match p {
                "/m.js" => (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "application/javascript".to_owned())],
                    "window._hit('module');".to_owned(),
                ),
                "/es" => (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/event-stream".to_owned())],
                    "data: ok\n\n".to_owned(),
                ),
                "/m_one.html" => (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/html".to_owned())],
                    r#"<!doctype html><body><div id="io"></div><div id="sh"></div><script>
var hits = {};
var need = ['ric','io','inline-script','img-onerror','hashchange','window-error','onerror','rejection','attrChanged','slotchange','module','ws','es','reader'];
var doneSent = false;
function emitDone(txt) {
  if (doneSent) return;
  doneSent = true;
  var d = document.createElement('div'); d.id = 'done';
  d.textContent = txt;
  document.body.appendChild(d);
}
window._hit = function(n) {
  hits[n] = (hits[n] || 0) + 1;
  if (Object.keys(hits).length === need.length) {
    emitDone('OK:' + Object.keys(hits).length);
  }
};
setTimeout(function() {
  var missing = [];
  for (var i = 0; i < need.length; i++) if (!hits[need[i]]) missing.push(need[i]);
  emitDone(missing.length === 0 ? 'OK:' + Object.keys(hits).length : 'MISS:' + missing.join(','));
}, 1500);
requestIdleCallback(function() { window._hit('ric'); });
new IntersectionObserver(function() { window._hit('io'); }).observe(document.getElementById('io'));
var s = document.createElement('script');
s.textContent = "window._hit('inline-script');";
document.body.appendChild(s);
var img = document.createElement('img');
img.onerror = function() { window._hit('img-onerror'); };
img.src = '/missing.png';
document.body.appendChild(img);
window.addEventListener('hashchange', function() { window._hit('hashchange'); });
location.hash = '#go';
window.addEventListener('error', function() { window._hit('window-error'); });
window.onerror = function() { window._hit('onerror'); };
setTimeout(function() { throw new Error('boom'); }, 0);
window.addEventListener('unhandledrejection', function() { window._hit('rejection'); });
Promise.reject('rej');
customElements.define('ev-ce', class extends HTMLElement {
  static get observedAttributes() { return ['data-x']; }
  attributeChangedCallback() { window._hit('attrChanged'); }
});
var ce = document.createElement('ev-ce');
document.body.appendChild(ce);
ce.setAttribute('data-x', '1');
var sh = document.getElementById('sh');
var sr = sh.attachShadow({ mode: 'open' });
var sl = document.createElement('slot');
sl.addEventListener('slotchange', function() { window._hit('slotchange'); });
sr.appendChild(sl);
sh.appendChild(document.createElement('span'));
var m = document.createElement('script');
m.type = 'module';
m.src = '/m.js';
document.body.appendChild(m);
var ws = new WebSocket('ws://127.0.0.1:' + location.port + '/ws');
ws.onerror = function() { window._hit('ws'); };
ws.onopen = function() { window._hit('ws'); };
var es = new EventSource('/es');
es.onmessage = function() { window._hit('es'); };
es.onerror = function() { window._hit('es'); };
var rs = new ReadableStream({ start: function(c) { c.enqueue('r'); c.close(); } });
rs.getReader().read().then(function() { window._hit('reader'); });
</script></body>"#.to_owned(),
                ),
                _ => ("404 Not Found".to_owned(), vec![("Content-Type".to_owned(), "text/plain".to_owned())], "nf".to_owned()),
            }
        })
        .await;
    assert_both_modes(
        &format!("{origin}/m_one.html"),
        "OK:14",
        "item5-fourteen-events",
    )
    .await;
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_non_ascii_cookies_nameless_path_order_and_real_time_max_age() {
    let (origin, _port, srv) = spawn_http_router_headers(|path, req| {
            let p = path.split('?').next().unwrap_or("/");
            let cookie_hdr = req
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.trim()
                        .eq_ignore_ascii_case("cookie")
                        .then(|| v.trim().to_owned())
                })
                .unwrap_or_else(|| "NONE".to_owned());
            match p {
                "/echo" => (
                    "200 OK".to_owned(),
                    vec![
                        ("Content-Type".to_owned(), "text/plain".to_owned()),
                        ("Cache-Control".to_owned(), "no-store".to_owned()),
                    ],
                    cookie_hdr,
                ),
                "/set-utf8" => (
                    "200 OK".to_owned(),
                    vec![
                        ("Content-Type".to_owned(), "text/plain".to_owned()),
                        ("Cache-Control".to_owned(), "no-store".to_owned()),
                        ("Set-Cookie".to_owned(), "srv=café; Path=/".to_owned()),
                    ],
                    "ok".to_owned(),
                ),
                "/n_cookies.html" => (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/html".to_owned())],
                    r#"<!doctype html><body><script>
(async () => {
  document.cookie = 'dup=1; path=/';
  document.cookie = 'dup=2; path=/n_cookies.html';
  document.cookie = '=novalue; path=/';
  document.cookie = 'g=é; path=/';
  document.cookie = 'e=😀; path=/';
  document.cookie = 'ttl=1; max-age=60; path=/';
  var dc = document.cookie;
  var dupOrder = dc.indexOf('dup=2') !== -1 && dc.indexOf('dup=1') !== -1 && dc.indexOf('dup=2') < dc.indexOf('dup=1');
  var hasNoVal = dc.indexOf('novalue') !== -1 && dc.indexOf('=novalue') === -1;
  var hasLatin = dc.indexOf('g=é') !== -1;
  var hasTtl = dc.indexOf('ttl=1') !== -1;
  await fetch('/set-utf8');
  var echo = await (await fetch('/echo')).text();
  var echoOk = echo.indexOf('novalue') !== -1 && echo.indexOf('g=é') !== -1 && echo.indexOf('e=😀') !== -1 && echo.indexOf('srv=café') !== -1;
  var d = document.createElement('div');
  d.id = 'done';
  d.textContent = 'dup=' + dupOrder + '|noval=' + hasNoVal + '|latin=' + hasLatin + '|ttl=' + hasTtl + '|echo=' + echoOk;
  document.body.appendChild(d);
})().catch(e => {
  var d = document.createElement('div'); d.id = 'done'; d.textContent = 'ERR:' + e; document.body.appendChild(d);
});
</script></body>"#.to_owned(),
                ),
                _ => (
                    "404 Not Found".to_owned(),
                    vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                    "nf".to_owned(),
                ),
            }
        })
        .await;
    assert_both_modes(
        &format!("{origin}/n_cookies.html"),
        "dup=true|noval=true|latin=true|ttl=true|echo=true",
        "item1-non-ascii-cookies",
    )
    .await;
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_inline_module_top_level_await_and_image_constructor() {
    let (origin, _port, srv) = spawn_http_router_headers(|path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            match p {
                "/n_mod_img.html" => (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/html".to_owned())],
                    r#"<!doctype html><body><script>
(async () => {
  var i1 = new Image(120, 80);
  var i2 = new Image();
  var imgOk = i1.tagName === 'IMG' && i1.width === 120 && i1.height === 80
    && i2.width === 0 && i2.height === 0
    && (i1 instanceof HTMLImageElement) && (i1 instanceof Image);
  var modRes = await new Promise(r => {
    window.__tlaDone = r;
    var s = document.createElement('script');
    s.type = 'module';
    s.textContent = 'await 0; window.__tlaDone("ran");';
    document.body.appendChild(s);
    setTimeout(() => r('timeout'), 1500);
  });
  var d = document.createElement('div');
  d.id = 'done';
  d.textContent = 'img=' + (imgOk ? 'true' : JSON.stringify([i1.tagName, i1.width, i1.height, i2.width, i2.height, i1 instanceof HTMLImageElement, i1 instanceof Image])) + '|mod=' + modRes;
  document.body.appendChild(d);
})().catch(e => {
  var d = document.createElement('div'); d.id = 'done'; d.textContent = 'ERR:' + e; document.body.appendChild(d);
});
</script></body>"#.to_owned(),
                ),
                _ => (
                    "404 Not Found".to_owned(),
                    vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                    "nf".to_owned(),
                ),
            }
        })
        .await;
    assert_both_modes(
        &format!("{origin}/n_mod_img.html"),
        "img=true|mod=ran",
        "item3-inline-module-and-image",
    )
    .await;
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_iframe_cleanup_history_and_inline_scripts_no_leak() {
    let (origin, _port, srv) = spawn_http_router_headers(|path, _req| {
            let p = path.split('?').next().unwrap_or("/");
            match p {
                "/child.html" => (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/html".to_owned())],
                    r#"<!doctype html><body><script>
history.pushState({ child: 1 }, '', '/child.html?step=1');
var s = document.createElement('script');
s.textContent = 'window.__childInline = 1;';
document.body.appendChild(s);
window.parent.postMessage('child-ready:' + (history.state && history.state.child), '*');
</script></body>"#.to_owned(),
                ),
                "/n_mem.html" => (
                    "200 OK".to_owned(),
                    vec![("Content-Type".to_owned(), "text/html".to_owned())],
                    r#"<!doctype html><body><script>
history.replaceState({ parent: 99 }, '');
(async () => {
  var ok = 0;
  for (var i = 0; i < 12; i++) {
    await new Promise(resolve => {
      var f = document.createElement('iframe');
      function onMsg(ev) {
        if (ev.data === 'child-ready:1') {
          window.removeEventListener('message', onMsg);
          f.remove();
          ok++;
          resolve();
        }
      }
      window.addEventListener('message', onMsg);
      f.src = '/child.html?i=' + i;
      document.body.appendChild(f);
    });
  }
  var d = document.createElement('div');
  d.id = 'done';
  d.textContent = 'cycles=' + ok + '|parentState=' + (history.state && history.state.parent);
  document.body.appendChild(d);
})().catch(e => {
  var d = document.createElement('div'); d.id = 'done'; d.textContent = 'ERR:' + e; document.body.appendChild(d);
});
</script></body>"#.to_owned(),
                ),
                _ => (
                    "404 Not Found".to_owned(),
                    vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                    "nf".to_owned(),
                ),
            }
        })
        .await;
    assert_both_modes(
        &format!("{origin}/n_mem.html"),
        "cycles=12|parentState=99",
        "item2-iframe-cleanup-cycles",
    )
    .await;
    srv.abort();
}
