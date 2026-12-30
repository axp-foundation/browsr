#![cfg(test)]

use super::harness::spawn_live_desktop_harness;
use super::live_loop::{
    run_bench_url_until_done, run_live_loop_until_done, spawn_fetch_test_server,
};
use crate::desktop::*;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
#[allow(clippy::too_many_arguments)]
fn cache_test_route_response(
    path: &str,
    raw_path: &str,
    port: u16,
    p1: u16,
    p2: u16,
    cookie: &str,
    inm: &str,
    hits: &std::sync::Mutex<Vec<String>>,
    seq: &std::sync::atomic::AtomicUsize,
) -> (&'static str, &'static str, String, String) {
    use std::sync::atomic::Ordering;
    match path {
            "/p_300.html" => (
                "200 OK",
                "text/html",
                String::new(),
                r#"<!doctype html><body><script>setTimeout(function(){var a=[],ok=0;function fin(m){if(fin.d)return;fin.d=1;var p=document.createElement('div');p.id='done';p.textContent=m+ok+' of 300';document.body.appendChild(p);}for(var i=0;i<300;i++)a.push(fetch('/par?'+i).then(function(r){return r.text();}).then(function(){ok++;}));Promise.all(a).then(function(){fin('all ');});setTimeout(function(){fin('LOST, got ');},4000);},20);</script></body>"#.to_owned(),
            ),
            "/g_small.html" => (
                "200 OK",
                "text/html",
                String::new(),
                r#"<!doctype html><body><script>var n=0,i=0;function go(){if(i>=150){var p=document.createElement('div');p.id='done';p.textContent='bytes '+n;document.body.appendChild(p);return;}fetch('/g1?'+i++).then(function(r){return r.text();}).then(function(t){n+=t.length;setTimeout(go,0);});}setTimeout(go,20);</script></body>"#.to_owned(),
            ),
            "/s_then.html" => (
                "200 OK",
                "text/html",
                String::new(),
                r#"<!doctype html><body><script>var out=[];fetch('/s1').then(function(r){return r.text();}).then(function(t){out.push(t);return fetch('/s2');}).then(function(r){return r.text();}).then(function(t){out.push(t);var p=document.createElement('div');p.id='done';p.textContent=out.join('|');document.body.appendChild(p);});</script></body>"#.to_owned(),
            ),
            "/n_load.html" => (
                "200 OK",
                "text/html",
                String::new(),
                r#"<!doctype html><body><script>fetch('/n1').then(function(r){return r.text();}).then(function(){location.href='/x_done.html';});</script></body>"#.to_owned(),
            ),
            "/x_done.html" => (
                "200 OK",
                "text/html",
                String::new(),
                r#"<!doctype html><body><div id="done">navigated</div></body>"#.to_owned(),
            ),
            "/s_xhr.html" => (
                "200 OK",
                "text/html",
                String::new(),
                r#"<!doctype html><body><script>var out=[];function x(u,f){var q=new XMLHttpRequest();q.onload=function(){out.push(q.responseText);f();};q.open('GET',u);q.send();}x('/x1',function(){x('/x2',function(){var p=document.createElement('div');p.id='done';p.textContent=out.join('|');document.body.appendChild(p);});});</script></body>"#.to_owned(),
            ),
            "/s_script.html" => (
                "200 OK",
                "text/html",
                String::new(),
                r#"<!doctype html><body><script>var out=[];fetch('/c1').then(function(r){return r.text();}).then(function(t){out.push(t);var s=document.createElement('script');s.src='/dyn.js?1';s.onload=s.onerror=function(){out.push('script');var p=document.createElement('div');p.id='done';p.textContent=out.join('|');document.body.appendChild(p);};document.body.appendChild(s);});</script></body>"#.to_owned(),
            ),
            "/err.html" => (
                "200 OK",
                "text/html",
                String::new(),
                r#"<!doctype html><body><script>var out=[];function fin(){if(out.length<2)return;var p=document.createElement('div');p.id='done';p.textContent=out.sort().join('|');document.body.appendChild(p);}fetch('file:///etc/passwd').then(function(){out.push('f:ok');fin();},function(){out.push('f:err');fin();});var q=new XMLHttpRequest();q.onerror=function(){out.push('x:err');fin();};q.onload=function(){out.push('x:ok');fin();};q.open('GET','file:///etc/passwd');q.send();</script></body>"#.to_owned(),
            ),
            "/frame.html" => (
                "200 OK",
                "text/html",
                String::new(),
                format!(
                    r#"<!doctype html><script>fetch('http://127.0.0.1:{p2}/only-a').then(function(r){{return r.text();}}).then(function(t){{parent.postMessage(location.origin+' READ '+t,'*');}},function(){{parent.postMessage(location.origin+' blocked','*');}});</script>"#
                ),
            ),
            "/cache_all.html" => (
                "200 OK",
                "text/html",
                String::new(),
                format!(
                    r#"<!doctype html><body><script>var out=[],B='http://127.0.0.1:{p2}';async function g(n,u,o){{var r;try{{var x=await fetch(u,o);r=x.status+':'+(await x.text());}}catch(e){{r='ERR';}}out.push(n+'='+r);}}(async function(){{await g('ec1',B+'/etag-cors');await g('ec2',B+'/etag-cors');await g('e1','/etag');await g('e2','/etag');await g('own','/etag',{{headers:{{'If-None-Match':'"e1"'}}}});await g('vo','/vary-cookie');await g('li','/login');await g('vi','/vary-cookie');await g('a1','/aged');await g('a2','/aged');await g('oa',B+'/only-a');var f=document.createElement('iframe');await new Promise(function(r){{window.onmessage=function(e){{out.push('fr='+e.data);r();}};f.src='http://localhost:{p1}/frame.html';document.body.appendChild(f);setTimeout(function(){{out.push('fr=timeout');r();}},4000);}});var p=document.createElement('div');p.id='done';p.textContent=out.join(';');document.body.appendChild(p);}})();</script></body>"#
                ),
            ),
            "/etag-cors" => {
                let n = seq.fetch_add(1, Ordering::Relaxed) + 1;
                let suffix = if inm.is_empty() { "" } else { " INM" };
                hits.lock().expect("lock").push(format!("GET {port}{raw_path}{suffix}"));
                let hdr = "ETag: \"e1\"\r\nAccess-Control-Allow-Origin: *\r\n".to_owned();
                if inm == "\"e1\"" { ("304 Not Modified", "text/plain", hdr, String::new()) } else { ("200 OK", "text/plain", hdr, format!("ec{n}")) }
            }
            "/etag" => {
                let n = seq.fetch_add(1, Ordering::Relaxed) + 1;
                let hdr = "ETag: \"e1\"\r\n".to_owned();
                if inm == "\"e1\"" { ("304 Not Modified", "text/plain", hdr, String::new()) } else { ("200 OK", "text/plain", hdr, format!("et{n}")) }
            }
            "/vary-cookie" => ("200 OK", "text/plain", "Cache-Control: max-age=60\r\nVary: Cookie\r\n".to_owned(), if cookie.contains("login=1") { "in" } else { "out" }.to_owned()),
            "/login" => ("200 OK", "text/plain", "Set-Cookie: login=1; Path=/\r\n".to_owned(), "ok".to_owned()),
            "/aged" => ("200 OK", "text/plain", "Cache-Control: max-age=60\r\nAge: 3600\r\n".to_owned(), format!("A{}", seq.fetch_add(1, Ordering::Relaxed) + 1)),
            "/only-a" => ("200 OK", "text/plain", format!("Cache-Control: max-age=60\r\nAccess-Control-Allow-Origin: http://127.0.0.1:{p1}\r\n"), "secret".to_owned()),
            "/dyn.js" => ("200 OK", "application/javascript", String::new(), "window.__dyn_ok = 1;".to_owned()),
            _ => ("200 OK", "text/plain", String::new(), format!("G{:03}", seq.fetch_add(1, Ordering::Relaxed) + 1)),
        }
}

async fn spawn_http_cache_and_loss_servers() -> (
    u16,
    u16,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
) {
    use std::sync::atomic::AtomicUsize;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let l1 = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind p1");
    let p1 = l1.local_addr().expect("p1 addr").port();
    let l2 = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind p2");
    let p2 = l2.local_addr().expect("p2 addr").port();
    let hits = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seq = std::sync::Arc::new(AtomicUsize::new(0));

    let spawn_srv = |listener: tokio::net::TcpListener,
                     port: u16,
                     hits: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
                     seq: std::sync::Arc<AtomicUsize>| {
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                let (hits, seq) = (std::sync::Arc::clone(&hits), std::sync::Arc::clone(&seq));
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let mut lines = req.lines();
                    let mut parts = lines.next().unwrap_or("").split_whitespace();
                    let method = parts.next().unwrap_or("GET");
                    let raw_path = parts.next().unwrap_or("/");
                    let path = raw_path.split('?').next().unwrap_or("/");
                    let (mut cookie, mut inm) = (String::new(), String::new());
                    for l in lines {
                        if let Some((k, v)) = l.split_once(':') {
                            if k.eq_ignore_ascii_case("cookie") {
                                cookie = v.trim().to_owned();
                            } else if k.eq_ignore_ascii_case("if-none-match") {
                                inm = v.trim().to_owned();
                            }
                        }
                    }
                    if method == "OPTIONS" {
                        hits.lock()
                            .expect("lock")
                            .push(format!("OPTIONS {port}{raw_path}"));
                        let _ = s
                            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                            .await;
                        return;
                    }
                    let (status, ct, extra, body) = cache_test_route_response(
                        path, raw_path, port, p1, p2, &cookie, &inm, &hits, &seq,
                    );
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        })
    };

    let s1 = spawn_srv(
        l1,
        p1,
        std::sync::Arc::clone(&hits),
        std::sync::Arc::clone(&seq),
    );
    let s2 = spawn_srv(l2, p2, std::sync::Arc::clone(&hits), seq);
    (p1, p2, hits, s1, s2)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_requests_regressions_bench_url_and_live_loop() {
    let (p1, _p2, _hits, s1, s2) = spawn_http_cache_and_loss_servers().await;
    let base = format!("http://127.0.0.1:{p1}");
    let pages = [
        "/p_300.html",
        "/g_small.html",
        "/s_then.html",
        "/n_load.html",
        "/s_xhr.html",
        "/s_script.html",
        "/err.html",
    ];

    for mode in ["bench-url", "live-loop"] {
        for path in pages {
            let url = format!("{base}{path}");
            let out = if mode == "bench-url" {
                Box::pin(run_bench_url_until_done(url)).await
            } else {
                Box::pin(run_live_loop_until_done(&url)).await
            };
            match path {
                "/p_300.html" => assert_eq!(out, "all 300 of 300", "{mode} p_300"),
                "/g_small.html" => assert_eq!(out, "bytes 600", "{mode} g_small"),
                "/s_then.html" => {
                    assert_eq!(out.split('|').count(), 2, "{mode} s_then: {out}");
                }
                "/n_load.html" => assert_eq!(out, "navigated", "{mode} n_load"),
                "/s_xhr.html" => assert_eq!(out.split('|').count(), 2, "{mode} s_xhr: {out}"),
                "/s_script.html" => {
                    assert!(out.ends_with("|script"), "{mode} s_script: {out}");
                }
                "/err.html" => assert_eq!(out, "f:err|x:err", "{mode} err"),
                _ => panic!("unexpected path: {path}"),
            }
        }
    }

    s1.abort();
    s2.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_cache_regressions_bench_url_and_live_loop() {
    let (p1, _p2, hits, s1, s2) = spawn_http_cache_and_loss_servers().await;
    let base = format!("http://127.0.0.1:{p1}");

    // B1-B5 through bench-url
    hits.lock().expect("lock").clear();
    let cache_b = run_bench_url_until_done(format!("{base}/cache_all.html")).await;
    assert!(cache_b.contains("own=304:"), "B2 own INM 304: {cache_b}");
    assert!(
        cache_b.contains("vo=200:out;li=200:ok;vi=200:in"),
        "B1 Vary Cookie: {cache_b}"
    );
    assert!(
        cache_b.contains(&format!("fr=http://localhost:{p1} blocked")),
        "B5 origin isolation: {cache_b}"
    );
    let map: std::collections::HashMap<&str, &str> = cache_b
        .split(';')
        .filter_map(|kv| kv.split_once('='))
        .collect();
    assert_eq!(map.get("ec1"), map.get("ec2"), "B4 CORS ETag: {cache_b}");
    assert_eq!(map.get("e1"), map.get("e2"), "ETag reuse: {cache_b}");
    assert_ne!(map.get("a1"), map.get("a2"), "B3 Age header: {cache_b}");
    let recorded = hits.lock().expect("lock").clone();
    assert!(
        !recorded.iter().any(|h| h.starts_with("OPTIONS ")),
        "B4 browser If-None-Match must not preflight: {recorded:?}"
    );

    // B1-B5 through the real live loop
    let cache_l = Box::pin(run_live_loop_until_done(&format!("{base}/cache_all.html"))).await;
    assert!(cache_l.contains("own=304:"), "live loop B2: {cache_l}");
    assert!(
        cache_l.contains("vo=200:out;li=200:ok;vi=200:in"),
        "live loop B1: {cache_l}"
    );
    assert!(
        cache_l.contains(&format!("fr=http://localhost:{p1} blocked")),
        "live loop B5: {cache_l}"
    );

    s1.abort();
    s2.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn post_message_cross_origin_iframe_bench_url_and_live_loop() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let parent_html = format!(
        r#"<!doctype html><body><script>var out=[];function done(){{if(done.d)return;done.d=1;var p=document.createElement("div");p.id="done";p.textContent=out.join(" ; ");document.body.appendChild(p);}}window.onmessage=function(e){{out.push(e.data+"@"+e.origin+(e.source===f.contentWindow?" src":" NOSRC"));}};var f=document.createElement("iframe");f.src="http://localhost:{port}/e_pmc.html";document.body.appendChild(f);f.onload=function(){{f.contentWindow.postMessage("wrong","http://evil.test");f.contentWindow.postMessage("right","http://localhost:{port}");f.contentWindow.postMessage("star","*");setTimeout(done,250);}};</script></body>"#
    );
    let child_html = format!(
        r#"<!doctype html><script>parent.postMessage("to-wrong","http://evil.test");parent.postMessage("to-star","*");parent.postMessage("to-parent","http://127.0.0.1:{port}");window.addEventListener("message",function(e){{parent.postMessage("child got "+e.data+" from "+e.origin,"*");}});</script>"#
    );
    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let p = parent_html.clone();
            let c = child_html.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let body = if path == "/e_pmc.html" { c } else { p };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });

    let url = format!("http://127.0.0.1:{port}/e_pm.html");
    for mode in ["bench-url", "live-loop"] {
        let out = if mode == "bench-url" {
            Box::pin(run_bench_url_until_done(url.clone())).await
        } else {
            Box::pin(run_live_loop_until_done(&url)).await
        };
        let parts: Vec<&str> = out.split(" ; ").collect();
        for expected in [
            format!("to-star@http://localhost:{port} src"),
            format!("to-parent@http://localhost:{port} src"),
            format!("child got right from http://127.0.0.1:{port}@http://localhost:{port} src"),
            format!("child got star from http://127.0.0.1:{port}@http://localhost:{port} src"),
        ] {
            assert!(
                parts.contains(&expected.as_str()),
                "{mode} missing '{expected}' in: {out}"
            );
        }
        assert!(
            !out.contains("wrong") && !out.contains("to-wrong"),
            "{mode} delivered blocked message: {out}"
        );
    }
    srv.abort();
}

async fn spawn_part_b_test_server() -> (u16, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind part b server");
    let port = listener.local_addr().expect("addr").port();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let raw_path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let path = raw_path.split('?').next().unwrap_or("/");
                if path == "/reset" {
                    drop(s);
                    return;
                }
                let (status, ct, body) = match path {
                        "/slow" => {
                            tokio::time::sleep(Duration::from_millis(400)).await;
                            ("200 OK", "text/plain", "slow".to_owned())
                        }
                        "/slow_long" => {
                            tokio::time::sleep(Duration::from_millis(2_000)).await;
                            ("200 OK", "text/plain", "slow".to_owned())
                        }
                        "/slow_iframe.html" => {
                            tokio::time::sleep(Duration::from_millis(250)).await;
                            (
                                "200 OK",
                                "text/html",
                                "<!doctype html><script>parent.postMessage('iframe-ok','*');</script>"
                                    .to_owned(),
                            )
                        }
                        "/a.js" => (
                            "200 OK",
                            "text/javascript",
                            "window.aran=(window.aran||0)+1;".to_owned(),
                        ),
                        "/bad.js" => ("404 Not Found", "text/plain", "nf".to_owned()),
                        "/ok" => ("200 OK", "text/plain", "ok".to_owned()),
                        "/b_slow12.html" => (
                            "200 OK",
                            "text/html",
                            r#"<!doctype html><body><script>(async()=>{var a=[];for(var i=0;i<12;i++)a.push(fetch('/slow?'+i).then(r=>r.status));var rs=await Promise.all(a);var p=document.createElement('div');p.id='done';p.textContent=rs.filter(s=>s===200).length+' ok of 12';document.body.appendChild(p);})();</script></body>"#
                                .to_owned(),
                        ),
                        "/b_iframe.html" => (
                            "200 OK",
                            "text/html",
                            r#"<!doctype html><body><script>window.onmessage=e=>{var p=document.createElement('div');p.id='done';p.textContent=e.data;document.body.appendChild(p);};var f=document.createElement('iframe');f.src='/slow_iframe.html';document.body.appendChild(f);</script></body>"#
                                .to_owned(),
                        ),
                        "/b_abort.html" => (
                            "200 OK",
                            "text/html",
                            r#"<!doctype html><body><script>var out=[];function done(){var p=document.createElement('div');p.id='done';p.textContent=out.join(' ; ');document.body.appendChild(p);}(async()=>{var c=new AbortController();setTimeout(()=>c.abort(),80);var t=Date.now();try{await fetch('/slow_long?a',{signal:c.signal});out.push('abort=OK');}catch(e){out.push('abort=ERR '+e.name);}out.push('early='+(Date.now()-t<1200));var x=new XMLHttpRequest();x.open('GET','/slow_long?x');x.timeout=120;await new Promise(r=>{x.ontimeout=()=>{out.push('xhr timeout');r();};x.onload=x.onerror=e=>{out.push('xhr '+e.type);r();};x.send();});var y=new XMLHttpRequest();y.open('GET','/slow_long?y');await new Promise(r=>{y.onabort=()=>{out.push('xhr abort');r();};y.onload=y.onerror=e=>{out.push('xhr '+e.type);r();};y.send();setTimeout(()=>y.abort(),80);});var z=new XMLHttpRequest();z.open('GET','/reset');await new Promise(r=>{z.onload=z.onerror=z.ontimeout=e=>{out.push('xhr reset '+e.type+z.status);r();};z.send();});done();})();</script></body>"#
                                .to_owned(),
                        ),
                        "/b_script.html" => (
                            "200 OK",
                            "text/html",
                            r#"<!doctype html><body><script>var out=[];function done(){if(done.d)return;done.d=1;var p=document.createElement('div');p.id='done';p.textContent=out.join(' ; ');document.body.appendChild(p);}setTimeout(()=>{out.push('TIMEOUT');done();},5000);function sc(u,f){var s=document.createElement('script');s.onload=()=>{out.push(u+' load '+window.aran);f();};s.onerror=()=>{out.push(u+' error');f();};s.src=u;document.body.appendChild(s);}sc('/a.js',()=>sc('/bad.js',()=>sc('/a.js',()=>sc('http://127.0.0.1:9/x.js',done))));</script></body>"#
                                .to_owned(),
                        ),
                        _ => ("404 Not Found", "text/plain", "nf".to_owned()),
                    };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });
    (port, srv)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn part_b_concurrency_iframe_abort_and_script_events_bench_url_and_live_loop() {
    let (port, srv) = spawn_part_b_test_server().await;
    let base = format!("http://127.0.0.1:{port}");
    let cases = [
        ("/b_slow12.html", "12 ok of 12"),
        ("/b_iframe.html", "iframe-ok"),
        (
            "/b_abort.html",
            "abort=ERR AbortError ; early=true ; xhr timeout ; xhr abort ; xhr reset error0",
        ),
        (
            "/b_script.html",
            "/a.js load 1 ; /bad.js error ; /a.js load 2 ; http://127.0.0.1:9/x.js error",
        ),
    ];
    for (path, expected) in cases {
        let url = format!("{base}{path}");
        for mode in ["bench-url", "live-loop"] {
            let out = if mode == "bench-url" {
                Box::pin(run_bench_url_until_done(url.clone())).await
            } else {
                Box::pin(run_live_loop_until_done(&url)).await
            };
            assert_eq!(out, expected, "{mode} {path}");
        }
    }
    srv.abort();
}

const REDIR_PARENT_HTML: &str = r#"<!doctype html><body><iframe id="f" src="/redir_to_b"></iframe><script>
window.parentSecret = 'no-peek';
window.addEventListener('message', function(e){
  var f = document.getElementById('f');
  var cdNull = f.contentDocument === null;
  var p = document.createElement('div');
  p.id = 'done';
  p.textContent = e.data + '|cdNull=' + cdNull;
  document.body.appendChild(p);
});
</script></body>"#;

const SB_SCRIPTS_HTML: &str = r#"<!doctype html><body><script>
(async function(){
  function isSec(fn){ try{ fn(); return false; }catch(e){ return e && e.name === 'SecurityError'; } }
  var pBlocked = isSec(function(){ return window.parent.parentSecret; });
  var lsBlocked = isSec(function(){ return window.localStorage.getItem('x'); });
  var fetched = await fetch('/echo_origin').then(function(r){ return r.text(); }).catch(function(e){ return 'ERR:' + e; });
  window.parent.postMessage('locOrigin=' + location.origin + '|pBlk=' + pBlocked + '|lsBlk=' + lsBlocked + '|hdr=' + fetched, '*');
})();
</script></body>"#;

const SB_NOSCRIPTS_HTML: &str = r#"<!doctype html><body><script>window.parent.postMessage('NO_SCRIPTS_RAN', '*');</script></body>"#;

const SRCDOC_PARENT_HTML: &str = r#"<!doctype html><body>
<iframe id="sd" srcdoc="<!doctype html><body><script>(async function(){var t=await fetch('/echo_origin').then(function(r){return r.text();}); window.parent.postMessage('sd='+location.origin+'|'+t, '*');})();</script></body>"></iframe>
<iframe id="ab" src="about:blank"></iframe>
<script>
var got = {};
var sdLoaded = false;
document.getElementById('sd').onload = function(){ sdLoaded = true; maybeDone(); };
function maybeDone(){
  if (got.sd && got.ab && sdLoaded) {
    var p = document.createElement('div');
    p.id = 'done';
    p.textContent = got.sd + ' ; ' + got.ab + ' ; sdLoad=' + sdLoaded;
    document.body.appendChild(p);
  }
}
window.addEventListener('message', function(e){
  if (String(e.data).indexOf('sd=') === 0) got.sd = e.data;
  if (String(e.data).indexOf('ab=') === 0) got.ab = e.data;
  maybeDone();
});
var ad = document.getElementById('ab').contentDocument;
ad.open();
ad.write("<!doctype html><body><script>(async function(){var t=await fetch('/echo_origin').then(function(r){return r.text();}); window.parent.postMessage('ab='+t, '*');})();<\/script></body>");
ad.close();
</script></body>"#;

const PM_PARENT_HTML: &str = r#"<!doctype html><body><iframe id="c" srcdoc="<!doctype html><body><script>
window.addEventListener('message', function(e){
  var d = e.data;
  if (d && d.kind === 'clone') { window.parent.postMessage({kind:'ackClone', v:d.v}, '*'); }
  else if (d instanceof ArrayBuffer) {
    var u = new Uint8Array(d);
    window.parent.postMessage({kind:'ackBuf', bytes: Array.from(u).join(',')}, '*');
  }
});
window.parent.postMessage('READY', '*');
</script></body>"></iframe><script>
var res = [];
var buf = new Uint8Array([1, 2, 3, 4]).buffer;
window.addEventListener('message', function(e){
  var d = e.data;
  if (d === 'READY') {
    var cw = document.getElementById('c').contentWindow;
    var obj = { kind: 'clone', v: 1 };
    cw.postMessage(obj, '*');
    obj.v = 999;
    var fnErr = 'none';
    try { cw.postMessage(function(){}, '*'); } catch (err) { fnErr = err && err.name; }
    res.push('fnErr=' + fnErr);
    cw.postMessage(buf, '*', [buf]);
    res.push('detachedLen=' + buf.byteLength);
  } else if (d && d.kind === 'ackClone') {
    res.push('cloneV=' + d.v);
  } else if (d && d.kind === 'ackBuf') {
    res.push('rxBytes=' + d.bytes);
    var p = document.createElement('div');
    p.id = 'done';
    p.textContent = res.join('|');
    document.body.appendChild(p);
  }
});
</script></body>"#;

const XORIG_CHILD_HTML: &str = r#"<!doctype html><body><script>
window.secret = 'child-secret';
function isSec(fn){ try{ fn(); return false; }catch(err){ return err && err.name === 'SecurityError'; } }
var out = [];
out.push('bare=' + (typeof parentSecret));
out.push('feNull=' + (window.frameElement === null));
out.push('cSecP=' + isSec(function(){ return window.parent.parentSecret; }));
out.push('cSecTop=' + isSec(function(){ return window.top.document; }));
out.push('cSecPP=' + isSec(function(){ return window.parent.parent.parentSecret; }));
window.parent.postMessage(out.join(','), '*');
</script></body>"#;

fn regression_xorig_parent_html(ob: &str) -> String {
    format!(
        r#"<!doctype html><body><iframe id="f" src="{ob}/xorig_child.html"></iframe><script>
window.parentSecret = 'top-secret';
function finish(msg){{ var p=document.createElement('div'); p.id='done'; p.textContent=msg; document.body.appendChild(p); }}
window.addEventListener('message', function(e){{
  var r = [];
  r.push('child=' + e.data);
  var f = document.getElementById('f');
  var cw = f.contentWindow;
  var f0 = window.frames[0];
  var es = e.source;
  r.push('cdNull=' + (f.contentDocument === null));
  r.push('len=' + window.length);
  r.push('closed=' + (cw.closed === false));
  r.push('hasAllowed=' + (typeof cw.postMessage === 'function' && typeof cw.close === 'function' && typeof cw.focus === 'function' && typeof cw.blur === 'function' && cw.opener !== undefined && cw.parent !== undefined && cw.self !== undefined && cw.top !== undefined && cw.window !== undefined && cw.frames !== undefined && typeof cw.location.replace === 'function'));
  function isSec(fn){{ try{{ fn(); return false; }}catch(err){{ return err && err.name === 'SecurityError'; }} }}
  r.push('pSecCw=' + isSec(function(){{ return cw.secret; }}));
  r.push('pSecF0=' + isSec(function(){{ return f0.document; }}));
  r.push('pSecEs=' + isSec(function(){{ return es.secret; }}));
  r.push('pSecLoc=' + isSec(function(){{ return cw.location.pathname; }}));
  finish(r.join('|'));
}});
</script></body>"#
    )
}

fn regression_sb_parent_html(oa: &str) -> String {
    format!(
        r#"<!doctype html><body>
<iframe id="sb1" sandbox="allow-scripts" src="{oa}/sb_scripts.html"></iframe>
<iframe id="sb2" sandbox="" src="{oa}/sb_noscripts.html"></iframe>
<script>
window.parentSecret = 'sb-secret';
window.noscriptRan = false;
window.addEventListener('message', function(e){{
  if (e.data === 'NO_SCRIPTS_RAN') {{ window.noscriptRan = true; return; }}
  setTimeout(function(){{
    var p = document.createElement('div');
    p.id = 'done';
    p.textContent = 'evOrigin=' + e.origin + '|' + e.data + '|noscript=' + window.noscriptRan;
    document.body.appendChild(p);
  }}, 120);
}});
</script></body>"#
    )
}

fn regression_limits_parent_html(ob: &str) -> String {
    format!(
        r#"<!doctype html><body><script>
(function(){{
  for (var i = 0; i < 64; i++) {{ fetch('/slow_req?i=' + i).catch(function(){{}}); }}
  var t0 = Date.now();
  fetch('{ob}/fast_req').then(function(r){{ return r.text(); }}).then(function(t){{
    var dt = Date.now() - t0;
    var p = document.createElement('div');
    p.id = 'done';
    p.textContent = t + '|fast=' + (dt < 500);
    document.body.appendChild(p);
  }});
}})();
</script></body>"#
    )
}

fn regression_redir_target_html(oa: &str, ob: &str) -> String {
    format!(
        r#"<!doctype html><body><script>
(async function(){{
  var sec = false;
  try {{ window.parent.parentSecret; }} catch(e) {{ sec = e && e.name === 'SecurityError'; }}
  var hdr = await fetch('{oa}/echo_origin').then(function(r){{ return r.text(); }}).catch(function(e){{ return 'ERR:' + e; }});
  var okHref = location.href.indexOf('{ob}') === 0;
  var okOrig = location.origin === '{ob}';
  window.parent.postMessage('okHref=' + okHref + '|okOrig=' + okOrig + '|sec=' + sec + '|hdr=' + (hdr === '{ob}'), '*');
}})();
</script></body>"#
    )
}

fn parse_regression_request(req: &str) -> (&str, String) {
    let path = req
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("/");
    let origin_hdr = req
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case("origin").then(|| v.trim())
        })
        .unwrap_or("none")
        .to_owned();
    let p_base = path.split('?').next().unwrap_or(path);
    (p_base, origin_hdr)
}

fn regression_server_a_route(
    p_base: &str,
    origin_hdr: String,
    oa: &str,
    ob: &str,
) -> (&'static str, &'static str, String) {
    match p_base {
        "/echo_origin" => ("200 OK", "text/plain", origin_hdr),
        "/xorig_parent.html" => ("200 OK", "text/html", regression_xorig_parent_html(ob)),
        "/redir_parent.html" => ("200 OK", "text/html", REDIR_PARENT_HTML.to_owned()),
        "/sb_parent.html" => ("200 OK", "text/html", regression_sb_parent_html(oa)),
        "/sb_scripts.html" => ("200 OK", "text/html", SB_SCRIPTS_HTML.to_owned()),
        "/sb_noscripts.html" => ("200 OK", "text/html", SB_NOSCRIPTS_HTML.to_owned()),
        "/srcdoc_parent.html" => ("200 OK", "text/html", SRCDOC_PARENT_HTML.to_owned()),
        "/limits_parent.html" => ("200 OK", "text/html", regression_limits_parent_html(ob)),
        "/pm_parent.html" => ("200 OK", "text/html", PM_PARENT_HTML.to_owned()),
        _ => ("404 Not Found", "text/plain", "nf".to_owned()),
    }
}

fn regression_server_b_route(
    p_base: &str,
    oa: &str,
    ob: &str,
) -> (&'static str, &'static str, String) {
    match p_base {
        "/fast_req" => ("200 OK", "text/plain", "fast-ok".to_owned()),
        "/xorig_child.html" => ("200 OK", "text/html", XORIG_CHILD_HTML.to_owned()),
        "/redir_target.html" => ("200 OK", "text/html", regression_redir_target_html(oa, ob)),
        _ => ("404 Not Found", "text/plain", "nf".to_owned()),
    }
}

async fn serve_regression_a(mut s: tokio::net::TcpStream, oa: String, ob: String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut buf = [0u8; 4096];
    let n = s.read(&mut buf).await.unwrap_or(0);
    let req = String::from_utf8_lossy(&buf[..n]);
    let (p_base, origin_hdr) = parse_regression_request(&req);
    if p_base == "/slow_req" {
        tokio::time::sleep(Duration::from_millis(2000)).await;
        let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: 4\r\nConnection: close\r\n\r\nslow";
        let _ = s.write_all(resp.as_bytes()).await;
        return;
    }
    if p_base == "/redir_to_b" {
        let resp = format!(
            "HTTP/1.1 302 Found\r\nLocation: {ob}/redir_target.html\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let _ = s.write_all(resp.as_bytes()).await;
        return;
    }
    let (status, ct, body) = regression_server_a_route(p_base, origin_hdr, &oa, &ob);
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = s.write_all(resp.as_bytes()).await;
    let _ = s.shutdown().await;
}

async fn serve_regression_b(mut s: tokio::net::TcpStream, oa: String, ob: String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut buf = [0u8; 4096];
    let n = s.read(&mut buf).await.unwrap_or(0);
    let req = String::from_utf8_lossy(&buf[..n]);
    let (p_base, _origin_hdr) = parse_regression_request(&req);
    let (status, ct, body) = regression_server_b_route(p_base, &oa, &ob);
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = s.write_all(resp.as_bytes()).await;
    let _ = s.shutdown().await;
}

async fn spawn_regression_servers() -> (
    String,
    String,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
) {
    let listener_a = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind a");
    let port_a = listener_a.local_addr().expect("addr a").port();
    let listener_b = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind b");
    let port_b = listener_b.local_addr().expect("addr b").port();
    let origin_a = format!("http://127.0.0.1:{port_a}");
    let origin_b = format!("http://127.0.0.1:{port_b}");

    let ob_for_a = origin_b.clone();
    let oa_for_a = origin_a.clone();
    let srv_a = tokio::spawn(async move {
        loop {
            let Ok((s, _)) = listener_a.accept().await else {
                break;
            };
            tokio::spawn(serve_regression_a(s, oa_for_a.clone(), ob_for_a.clone()));
        }
    });

    let oa_for_b = origin_a.clone();
    let ob_for_b = origin_b.clone();
    let srv_b = tokio::spawn(async move {
        loop {
            let Ok((s, _)) = listener_b.accept().await else {
                break;
            };
            tokio::spawn(serve_regression_b(s, oa_for_b.clone(), ob_for_b.clone()));
        }
    });

    (origin_a, origin_b, srv_a, srv_b)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_cross_origin_redirect_sandbox_srcdoc_limits_post_message() {
    let (oa, _ob, srv_a, srv_b) = spawn_regression_servers().await;
    let expected_xorig = "child=bare=undefined,feNull=true,cSecP=true,cSecTop=true,cSecPP=true|cdNull=true|len=1|closed=true|hasAllowed=true|pSecCw=true|pSecF0=true|pSecEs=true|pSecLoc=true";
    let expected_redir = "okHref=true|okOrig=true|sec=true|hdr=true|cdNull=true";
    let expected_sb = "evOrigin=null|locOrigin=null|pBlk=true|lsBlk=true|hdr=null|noscript=false";
    let expected_srcdoc = format!("sd={oa}|none ; ab=none ; sdLoad=true");
    let cases = [
        ("/xorig_parent.html", expected_xorig),
        ("/redir_parent.html", expected_redir),
        ("/sb_parent.html", expected_sb),
        ("/srcdoc_parent.html", expected_srcdoc.as_str()),
        ("/limits_parent.html", "fast-ok|fast=true"),
        (
            "/pm_parent.html",
            "fnErr=DataCloneError|detachedLen=0|cloneV=1|rxBytes=1,2,3,4",
        ),
    ];
    for (path, expected) in cases {
        let url = format!("{oa}{path}");
        for mode in ["bench-url", "live-loop"] {
            let out = if mode == "bench-url" {
                Box::pin(run_bench_url_until_done(url.clone())).await
            } else {
                Box::pin(run_live_loop_until_done(&url)).await
            };
            assert_eq!(out, expected, "{mode} {path}");
        }
    }
    srv_a.abort();
    srv_b.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_loop_in_flight_fetch_entries_returns_to_zero_after_fetches_complete() {
    let (base, _hits, srv) = spawn_fetch_test_server().await;
    let url = format!("{base}/f.html");
    let h = spawn_live_desktop_harness(&url).await;
    let mut scheduler = LiveTabScheduler::new(Arc::clone(&h._state), None);
    scheduler.sync_tabs().await;
    let (_, fid, _) = active_tab_frame(&h._state).await.expect("active frame");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    let mut done = false;
    while tokio::time::Instant::now() < deadline {
        let _ = scheduler.run_due_tabs().await;
        while let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(10), scheduler.recv_bg_event()).await
        {
            let _ = scheduler.handle_bg_event(ev).await;
        }
        let q = h
            ._state
            .adapter()
            .inner
            .query_selector_text(fid, "#done")
            .await
            .expect("query #done");
        if q.found {
            done = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(16)).await;
    }
    assert!(done, "#done must appear during scheduler test");
    let settle = tokio::time::Instant::now() + Duration::from_secs(2);
    while scheduler.in_flight_fetch_entries() > 0 && tokio::time::Instant::now() < settle {
        let _ = scheduler.run_due_tabs().await;
        while let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(10), scheduler.recv_bg_event()).await
        {
            let _ = scheduler.handle_bg_event(ev).await;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        scheduler.in_flight_fetch_entries(),
        0,
        "in_flight_fetch_entries must return to 0 after fetches complete"
    );
    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    let _ = h.loop_task.await;
    srv.abort();
}
