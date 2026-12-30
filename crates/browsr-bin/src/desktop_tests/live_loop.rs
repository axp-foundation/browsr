#![cfg(test)]

use super::harness::{serve_delayed_routes, spawn_live_desktop_harness};
use crate::desktop::*;
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_loop_slow_3s_server_does_not_block_click_active_or_background() {
    let routes = Arc::new(vec![
            (
                "/active",
                0,
                r#"<!doctype html><html><body style="margin:0"><div id="b" style="width:160px;height:100px;background:#222" onclick="this.style.background='#0a0'">click</div><script>fetch('/slow');</script></body></html>"#.to_owned(),
            ),
            (
                "/bg",
                0,
                r#"<!doctype html><html><body><script>fetch('/slow');</script></body></html>"#.to_owned(),
            ),
            ("/slow", 3_000, r#"slow-ok"#.to_owned()),
        ]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/active")).await;

    let (m1, _) = h.client.recv_frame().await.expect("initial frame");
    tokio::time::sleep(Duration::from_millis(60)).await;

    let t0 = std::time::Instant::now();
    h.client
        .send_input(&ViewerInputEvent::PointerDown {
            x: 20,
            y: 20,
            button: 0,
        })
        .await
        .expect("down");
    let (m2, _) = tokio::time::timeout(Duration::from_millis(100), h.client.recv_frame())
        .await
        .expect("active-tab click blocked by slow 3s fetch (>100ms)")
        .expect("frame after active click");
    assert!(m2.frame_id > m1.frame_id);
    assert!(
        t0.elapsed() < Duration::from_millis(100),
        "click latency exceeded 100ms: {:?}",
        t0.elapsed()
    );

    h.ctrl_tx
        .send(ShellControlCommand::CreateTab {
            url: Some(format!("{base}/bg")),
        })
        .await
        .expect("create bg tab");
    let _ = h.client.recv_frame().await.expect("bg tab frame");
    tokio::time::sleep(Duration::from_millis(60)).await;
    h.ctrl_tx
        .send(ShellControlCommand::ActivateTab { tab_id: 1 })
        .await
        .expect("activate tab 1");
    let (m3, _) = h.client.recv_frame().await.expect("reactivated tab 1");

    let t1 = std::time::Instant::now();
    h.client
        .send_input(&ViewerInputEvent::PointerUp {
            x: 20,
            y: 20,
            button: 0,
        })
        .await
        .expect("up");
    let (m4, _) = tokio::time::timeout(Duration::from_millis(100), h.client.recv_frame())
        .await
        .expect("click blocked by background tab 3s fetch (>100ms)")
        .expect("frame after bg-fetch click");
    assert!(m4.frame_id > m3.frame_id);
    assert!(
        t1.elapsed() < Duration::from_millis(100),
        "click latency during bg fetch exceeded 100ms: {:?}",
        t1.elapsed()
    );

    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    let _ = h.loop_task.await;
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_loop_fetch_then_set_timeout_runs_without_input() {
    let routes = Arc::new(vec![
            (
                "/chain",
                0,
                r#"<!doctype html><html><body style="margin:0;background:#fff"><div id="box" style="width:160px;height:120px;background:#111">init</div><script>fetch('/data').then(function(r){ return r.text(); }).then(function(txt){ setTimeout(function(){ var b = document.getElementById('box'); b.textContent = txt; b.style.background = '#09f'; }, 30); });</script></body></html>"#.to_owned(),
            ),
            ("/data", 20, r#"fetched-and-timed"#.to_owned()),
        ]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/chain")).await;

    let (m1, rgba1) = h.client.recv_frame().await.expect("initial frame");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut saw_updated_pixels = false;
    while tokio::time::Instant::now() < deadline {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        if let Ok(Ok((m, rgba))) = tokio::time::timeout(rem, h.client.recv_frame()).await
            && m.frame_id > m1.frame_id
            && rgba != rgba1
        {
            saw_updated_pixels = true;
            break;
        }
    }
    assert!(
        saw_updated_pixels,
        "fetch().then(() => setTimeout(...)) must deliver updated pixels without input"
    );

    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    let _ = h.loop_task.await;
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_loop_set_interval_100ms_with_50ms_handler_runs_about_10_per_sec() {
    let routes = Arc::new(vec![(
            "/iv",
            0,
            r#"<!doctype html><html><body><div id="cnt">0</div><script>var n = 0; setInterval(function(){ n++; document.getElementById('cnt').textContent = String(n); }, 100);</script></body></html>"#.to_owned(),
        )]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/iv")).await;
    h.tick_handler_delay_ms
        .store(50, std::sync::atomic::Ordering::Release);

    let (_m1, _) = h.client.recv_frame().await.expect("initial frame");
    let deadline = tokio::time::Instant::now() + Duration::from_millis(1_050);
    let mut frames = 0usize;
    while tokio::time::Instant::now() < deadline {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        if let Ok(Ok(_)) = tokio::time::timeout(rem, h.client.recv_frame()).await {
            frames += 1;
        }
    }
    assert!(
        (8..=12).contains(&frames),
        "100ms setInterval with 50ms handler should run ~10 times/sec, got {frames} frames"
    );

    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    let _ = h.loop_task.await;
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_loop_failed_capture_does_not_end_session() {
    let routes = Arc::new(vec![(
            "/cap",
            0,
            r#"<!doctype html><html><body style="margin:0"><div style="width:160px;height:120px;background:#333" onclick="this.style.background='#0a0'">ok</div></body></html>"#.to_owned(),
        )]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/cap")).await;

    let (m1, _) = h.client.recv_frame().await.expect("initial frame");
    h.fail_next_capture
        .store(true, std::sync::atomic::Ordering::Release);
    h.client
        .send_input(&ViewerInputEvent::PointerDown {
            x: 20,
            y: 20,
            button: 0,
        })
        .await
        .expect("down");
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        !h.loop_task.is_finished(),
        "failed capture must not end the desktop session"
    );

    h.client
        .send_input(&ViewerInputEvent::PointerUp {
            x: 20,
            y: 20,
            button: 0,
        })
        .await
        .expect("up");
    let (m2, _) = tokio::time::timeout(Duration::from_secs(2), h.client.recv_frame())
        .await
        .expect("session must still deliver frames after capture failure")
        .expect("recovered frame");
    assert!(m2.frame_id > m1.frame_id);

    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    let _ = h.loop_task.await;
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_loop_raf_for_1s_with_acks_runs_50_to_65_callbacks() {
    let routes = Arc::new(vec![(
        "/raf",
        0,
        r#"<!doctype html><html><body><div id="n">0</div><script>
            var n = 0;
            function step() {
                n++;
                document.getElementById('n').textContent = String(n);
                requestAnimationFrame(step);
            }
            requestAnimationFrame(step);
            </script></body></html>"#
            .to_owned(),
    )]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/raf")).await;

    let _ = h.client.recv_frame().await.expect("initial frame");
    let end = tokio::time::Instant::now() + Duration::from_secs(1);
    while tokio::time::Instant::now() < end {
        let rem = end.saturating_duration_since(tokio::time::Instant::now());
        let _ = tokio::time::timeout(rem, h.client.recv_frame()).await;
    }
    let (_, fid, _) = active_tab_frame(&h._state).await.expect("active frame");
    let text = h
        ._state
        .adapter()
        .inner
        .query_selector_text(fid, "#n")
        .await
        .expect("query #n")
        .text
        .unwrap_or_default();
    let count: usize = text.trim().parse().expect("numeric #n");
    assert!(
        (50..=65).contains(&count),
        "rAF for 1s with AckFrame should run 50..=65 callbacks, got {count}"
    );

    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    let _ = h.loop_task.await;
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_loop_set_timeout_200ms_during_raf_fires_within_300ms() {
    let routes = Arc::new(vec![(
        "/raftimer",
        0,
        r#"<!doctype html><html><body><div id="raf">0</div><div id="done">pending</div><script>
            var r = 0;
            function step() {
                r++;
                document.getElementById('raf').textContent = String(r);
                requestAnimationFrame(step);
            }
            requestAnimationFrame(step);
            setTimeout(function() {
                document.getElementById('done').textContent = 'fired';
            }, 200);
            </script></body></html>"#
            .to_owned(),
    )]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/raftimer")).await;

    let _ = h.client.recv_frame().await.expect("initial frame");
    let start = std::time::Instant::now();
    let (_, fid, _) = active_tab_frame(&h._state).await.expect("active frame");
    let mut fired_at = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        let _ = tokio::time::timeout(Duration::from_millis(50), h.client.recv_frame()).await;
        let text = h
            ._state
            .adapter()
            .inner
            .query_selector_text(fid, "#done")
            .await
            .expect("query #done")
            .text
            .unwrap_or_default();
        if text.trim() == "fired" {
            fired_at = Some(start.elapsed());
            break;
        }
    }
    let elapsed = fired_at.expect("200ms setTimeout during rAF must fire");
    assert!(
        elapsed <= Duration::from_millis(300),
        "200ms setTimeout during rAF must fire within 300ms, took {elapsed:?}"
    );

    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    let _ = h.loop_task.await;
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_loop_set_timeout_200ms_during_pointer_move_every_5ms_fires_within_300ms() {
    let routes = Arc::new(vec![(
            "/pmove",
            0,
            r#"<!doctype html><html><body style="margin:0;background:#111"><div id="done">pending</div><script>
            setTimeout(function() {
                document.body.style.background = '#00aa00';
                document.getElementById('done').textContent = 'fired';
            }, 200);
            </script></body></html>"#
                .to_owned(),
        )]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/pmove")).await;

    let (_m1, rgba1) = h.client.recv_frame().await.expect("initial frame");
    let start = std::time::Instant::now();
    let mut x = 10u32;
    let mut fired_at = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        x = (x + 1) % 300;
        h.client
            .send_input(&ViewerInputEvent::PointerMove { x, y: 20 })
            .await
            .expect("pointer move");
        if let Ok(Ok((_m, rgba))) =
            tokio::time::timeout(Duration::from_millis(5), h.client.recv_frame()).await
            && rgba != rgba1
        {
            fired_at = Some(start.elapsed());
            break;
        }
    }
    let elapsed = fired_at.expect("200ms setTimeout during PointerMove stream must fire");
    assert!(
        elapsed <= Duration::from_millis(300),
        "200ms setTimeout during 5ms PointerMove must fire within 300ms, took {elapsed:?}"
    );

    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    let _ = h.loop_task.await;
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_loop_two_fetches_fast_10ms_and_slow_3s_fast_runs_within_200ms() {
    let routes = Arc::new(vec![
            (
                "/page",
                0,
                r#"<!doctype html><html><body style="margin:0;background:#222"><div id="out">wait</div><script>
                setTimeout(function() {
                    fetch('/slow').then(function(r){ return r.text(); }).then(function(t){
                        document.getElementById('out').textContent = 'slow:' + t;
                    });
                    fetch('/fast').then(function(r){ return r.text(); }).then(function(t){
                        document.body.style.background = '#00bb00';
                        document.getElementById('out').textContent = t;
                    });
                }, 10);
                </script></body></html>"#
                    .to_owned(),
            ),
            ("/fast", 10, "FAST_OK".to_owned()),
            ("/slow", 3_000, "SLOW_OK".to_owned()),
        ]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/page")).await;

    let (_m1, rgba1) = h.client.recv_frame().await.expect("initial frame");
    let start = std::time::Instant::now();
    let mut fast_at = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(rem, h.client.recv_frame()).await {
            Ok(Ok((_m, rgba))) if rgba != rgba1 => {
                fast_at = Some(start.elapsed());
                break;
            }
            Ok(Ok(_)) => continue,
            _ => break,
        }
    }
    let (_, fid, _) = active_tab_frame(&h._state).await.expect("active frame");
    let text = h
        ._state
        .adapter()
        .inner
        .query_selector_text(fid, "#out")
        .await
        .expect("query #out")
        .text
        .unwrap_or_default();
    let ticks = h.tick_count.load(std::sync::atomic::Ordering::Relaxed);
    let elapsed = fast_at
        .unwrap_or_else(|| panic!("fast fetch must update frame (ticks={ticks}, #out={text:?})"));
    assert!(
        elapsed <= Duration::from_millis(200),
        "10ms fetch must run callback within 200ms despite 3s sibling fetch, took {elapsed:?}"
    );
    assert_eq!(text.trim(), "FAST_OK");

    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    let _ = h.loop_task.await;
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_loop_link_click_to_3s_server_keeps_close_tab_and_input_responsive() {
    let routes = Arc::new(vec![
            (
                "/tab1",
                0,
                r#"<!doctype html><html><body style="margin:0"><a href="/slow" style="display:block;width:320px;height:200px;background:#333">go</a></body></html>"#
                    .to_owned(),
            ),
            (
                "/tab2",
                0,
                r#"<!doctype html><html><body style="margin:0"><div style="width:320px;height:200px;background:#222" onclick="this.style.background='#00cc00'">btn</div></body></html>"#
                    .to_owned(),
            ),
            (
                "/slow",
                3_000,
                r#"<!doctype html><html><body>slow destination</body></html>"#.to_owned(),
            ),
        ]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/tab1")).await;
    let _ = h.client.recv_frame().await.expect("initial tab1 frame");
    let tab1_id = h._state.active_tab_id(DESKTOP_WINDOW_ID).expect("tab1");

    // Open a second tab so closing tab1 switches cleanly to tab2.
    h.ctrl_tx
        .send(ShellControlCommand::CreateTab {
            url: Some(format!("{base}/tab2")),
        })
        .await
        .expect("create tab2");
    let _ = tokio::time::timeout(Duration::from_secs(2), h.client.recv_frame())
        .await
        .expect("tab2 frame")
        .expect("frame ok");
    // Switch back to tab1.
    h.ctrl_tx
        .send(ShellControlCommand::ActivateTab { tab_id: tab1_id })
        .await
        .expect("activate tab1");
    let _ = tokio::time::timeout(Duration::from_secs(2), h.client.recv_frame())
        .await
        .expect("tab1 active frame")
        .expect("frame ok");

    // Click the link to the 3s slow server on tab1.
    h.client.click_at(20, 20).await.expect("click link");
    tokio::time::sleep(Duration::from_millis(50)).await;

    // While /slow is waiting 3s, close tab1 and verify it completes immediately.
    let t_close = std::time::Instant::now();
    h.ctrl_tx
        .send(ShellControlCommand::CloseTab { tab_id: tab1_id })
        .await
        .expect("close tab1");
    let (_m_tab2, rgba_tab2) =
        tokio::time::timeout(Duration::from_millis(300), h.client.recv_frame())
            .await
            .expect("CloseTab during 3s link navigation must not block")
            .expect("tab2 frame");
    assert!(
        t_close.elapsed() <= Duration::from_millis(250),
        "CloseTab took {:?}",
        t_close.elapsed()
    );

    // Input on the remaining active tab2 must also be handled immediately.
    let t_click = std::time::Instant::now();
    h.client.click_at(20, 20).await.expect("click tab2");
    let mut clicked = false;
    while t_click.elapsed() < Duration::from_millis(250) {
        let rem = Duration::from_millis(250).saturating_sub(t_click.elapsed());
        if let Ok(Ok((_m, rgba))) = tokio::time::timeout(rem, h.client.recv_frame()).await
            && rgba != rgba_tab2
        {
            clicked = true;
            break;
        }
    }
    assert!(
        clicked,
        "click on tab2 during slow link navigation must complete within 250ms"
    );

    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    let _ = h.loop_task.await;
    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_loop_one_failed_tick_later_timer_still_runs_without_input() {
    let routes = Arc::new(vec![(
            "/retry",
            0,
            r#"<!doctype html><html><body style="margin:0;background:#111"><div id="msg">before</div><script>
            setTimeout(function() {
                document.body.style.background = '#00bb00';
                document.getElementById('msg').textContent = 'after';
            }, 120);
            </script></body></html>"#
                .to_owned(),
        )]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/retry")).await;

    let (_m1, rgba1) = h.client.recv_frame().await.expect("initial frame");
    // Inject one tick failure right after load; no input will be sent.
    h.fail_next_ticks
        .store(1, std::sync::atomic::Ordering::Release);

    // Retry runs after 1s without input and fires the 120ms timer.
    let mut updated = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        if let Ok(Ok((_m, rgba))) = tokio::time::timeout(rem, h.client.recv_frame()).await
            && rgba != rgba1
        {
            updated = true;
            break;
        }
    }
    assert!(
        updated,
        "after a single failed tick, a later timer must still run via 1s retry without input"
    );

    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    let _ = h.loop_task.await;
    srv.abort();
}

fn fetch_test_page_html(path: &str) -> Option<&'static str> {
    match path {
        "/f.html" => Some(
            r#"<!doctype html><html><body><script>
var o=[]; function g(n,p){ return p.then(function(r){return r.text()}).then(function(t){o.push(n+"="+t)},function(e){o.push(n+" ERR "+e)}); }
setTimeout(function(){
 Promise.all([ g("same1",fetch("/p",{method:"POST",body:"x"})), g("same2",fetch("/p",{method:"POST",body:"x"})) ])
 .then(function(){ return g("again",fetch("/p",{method:"POST",body:"x"})); })
 .then(function(){ return g("poll1",fetch("/g")); }).then(function(){ return g("poll2",fetch("/g")); }).then(function(){ return g("nostore",fetch("/g",{cache:"no-store"})); })
 .then(function(){ return new Promise(function(r){ var x=new XMLHttpRequest(); x.open("GET","/g"); x.onload=function(){o.push("xhr="+x.responseText); r();}; x.onerror=r; x.send(); }); })
 .then(function(){ return g("log",fetch("/log")); }).then(function(){ var d=document.createElement("div"); d.id="done"; d.textContent=o.join(" ; "); document.body.appendChild(d); });
},20);
</script></body></html>"#,
        ),
        "/cache.html" => Some(
            r#"<!doctype html><html><body><script>
setTimeout(function(){
  fetch("/cached").then(function(r){return r.text()}).then(function(a){
    return fetch("/cached").then(function(r){return r.text()}).then(function(b){
      return fetch("/cached",{cache:"no-store"}).then(function(r){return r.text()}).then(function(c){
        var d=document.createElement("div"); d.id="done"; d.textContent=a+"|"+b+"|"+c; document.body.appendChild(d);
      });
    });
  });
},20);
</script></body></html>"#,
        ),
        "/worker.html" => Some(
            r#"<!doctype html><html><body><script>
setTimeout(function(){
  var code = 'fetch("/wapi",{method:"POST",body:"w1"}).then(function(r){return r.text()}).then(function(a){ return fetch("/wapi",{method:"POST",body:"w1"}).then(function(r){return r.text()}).then(function(b){ postMessage(a+"|"+b); }); });';
  var w = new Worker(URL.createObjectURL(new Blob([code])));
  w.onmessage = function(e){ var d=document.createElement("div"); d.id="done"; d.textContent=e.data; document.body.appendChild(d); };
  w.onerror = function(e){ var d=document.createElement("div"); d.id="done"; d.textContent="WERR:"+(e && e.message); document.body.appendChild(d); };
},20);
</script></body></html>"#,
        ),
        _ => None,
    }
}

pub(super) async fn spawn_fetch_test_server() -> (
    String,
    Arc<std::sync::Mutex<Vec<String>>>,
    tokio::task::JoinHandle<()>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let hits = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let hits_ret = Arc::clone(&hits);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let hits = Arc::clone(&hits);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let mut parts = req.lines().next().unwrap_or("").split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let path = parts.next().unwrap_or("/");
                let body = req.split_once("\r\n\r\n").map_or("", |(_, b)| b);
                let (status, extra_hdr, resp_body) = if method == "GET"
                    && let Some(html) = fetch_test_page_html(path)
                {
                    ("200 OK", "Content-Type: text/html\r\n", html.to_owned())
                } else {
                    match (method, path) {
                        ("GET", "/log") => (
                            "200 OK",
                            "Content-Type: text/plain\r\n",
                            hits.lock().expect("lock").join("|"),
                        ),
                        ("GET", "/cached") => {
                            let mut g = hits.lock().expect("lock");
                            g.push("GET /cached".to_owned());
                            (
                                "200 OK",
                                "Content-Type: text/plain\r\nCache-Control: max-age=60\r\n",
                                format!("C{}", g.len()),
                            )
                        }
                        ("GET", "/g") => {
                            let n = {
                                let mut g = hits.lock().expect("lock");
                                g.push("GET /g".to_owned());
                                g.len()
                            };
                            tokio::time::sleep(Duration::from_millis(15)).await;
                            ("200 OK", "Content-Type: text/plain\r\n", format!("G{n}"))
                        }
                        ("POST", "/p") => {
                            hits.lock().expect("lock").push(format!("POST /p {body}"));
                            tokio::time::sleep(Duration::from_millis(15)).await;
                            (
                                "200 OK",
                                "Content-Type: text/plain\r\n",
                                format!("echo:{body}"),
                            )
                        }
                        ("POST", "/wapi") => {
                            let mut g = hits.lock().expect("lock");
                            g.push(format!("POST /wapi {body}"));
                            (
                                "200 OK",
                                "Content-Type: text/plain\r\n",
                                format!("W{}:{body}", g.len()),
                            )
                        }
                        _ => (
                            "404 Not Found",
                            "Content-Type: text/plain\r\n",
                            "404".to_owned(),
                        ),
                    }
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\n{extra_hdr}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });
    (format!("http://127.0.0.1:{}", addr.port()), hits_ret, task)
}

pub(super) async fn run_live_loop_until_done(url: &str) -> String {
    let mut h = spawn_live_desktop_harness(url).await;
    let _ = h.client.recv_frame().await.expect("initial frame");
    let (_, fid, _) = active_tab_frame(&h._state).await.expect("active frame");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    let mut result = None;
    while tokio::time::Instant::now() < deadline {
        let _ = tokio::time::timeout(Duration::from_millis(40), h.client.recv_frame()).await;
        let q = h
            ._state
            .adapter()
            .inner
            .query_selector_text(fid, "#done")
            .await
            .expect("query #done");
        if q.found {
            result = q.text;
            break;
        }
    }
    let err = h
        ._state
        .adapter()
        .inner
        .tick_frame(fid, 0)
        .await
        .ok()
        .and_then(|t| t.last_script_error);
    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    let _ = h.loop_task.await;
    result.unwrap_or_else(|| {
        panic!("#done must appear in live loop for {url} (last_script_error={err:?})")
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fetch_request_id_http_cache_xhr_and_worker_through_live_loop() {
    let (base, hits, srv) = spawn_fetch_test_server().await;

    // 1. Identical POSTs (concurrent + sequential), GET polling, no-store, XHR
    let f_out = run_live_loop_until_done(&format!("{base}/f.html")).await;
    assert!(
        f_out.contains("log=POST /p x|POST /p x|POST /p x|GET /g|GET /g|GET /g|GET /g"),
        "f.html must record 3 POST and 4 GET requests, got: {f_out}"
    );
    assert!(f_out.contains("xhr=G7"), "XHR must get fresh G7: {f_out}");

    // 2. Cache-Control: max-age=60 reuse + no-store bypass
    let _ = run_live_loop_until_done(&format!("{base}/cache.html")).await;
    let c_out = run_live_loop_until_done(&format!("{base}/cache.html")).await;
    let parts: Vec<&str> = c_out.split('|').collect();
    assert_eq!(parts.len(), 3, "cache.html output: {c_out}");
    assert_eq!(
        parts[0], parts[1],
        "max-age=60 GET must reuse cached answer: {c_out}"
    );
    assert_ne!(
        parts[1], parts[2],
        "no-store GET must bypass cache: {c_out}"
    );

    // 3. Worker fetch() with identical POSTs sends two distinct requests
    hits.lock().expect("lock").clear();
    let w_out = run_live_loop_until_done(&format!("{base}/worker.html")).await;
    let w_hits = hits.lock().expect("lock").clone();
    assert_eq!(w_hits, vec!["POST /wapi w1", "POST /wapi w1"]);
    let w_parts: Vec<&str> = w_out.split('|').collect();
    assert_eq!(w_parts.len(), 2, "worker.html output: {w_out}");
    assert_ne!(
        w_parts[0], w_parts[1],
        "worker identical POSTs must not reuse answers: {w_out}"
    );

    srv.abort();
}

pub(super) async fn run_bench_url_until_done(url: String) -> String {
    let rep = crate::bench_url::bench_url_async(crate::bench_url::BenchUrlOptions {
        url,
        click: None,
        wait_for: Some("#done".to_owned()),
        numeric: false,
        timeout_secs: 6,
        allow_loopback: true,
        allow_degraded_sandbox: false,
        proxy: None,
        browser_headers: false,
        #[cfg(feature = "bench-cpu-clock")]
        cpu_clock: false,
    })
    .await
    .expect("bench_url_async");
    assert_eq!(rep.status, "ok", "bench_url failed: {rep:?}");
    rep.result.expect("#done result")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fetch_request_id_http_cache_xhr_and_worker_through_bench_url() {
    let (base, hits, srv) = spawn_fetch_test_server().await;

    let f_out = run_bench_url_until_done(format!("{base}/f.html")).await;
    assert!(
        f_out.contains("log=POST /p x|POST /p x|POST /p x|GET /g|GET /g|GET /g|GET /g"),
        "bench-url f.html must record 3 POST and 4 GET requests, got: {f_out}"
    );
    assert!(
        f_out.contains("xhr=G7"),
        "bench-url XHR must get G7: {f_out}"
    );

    let c_out = run_bench_url_until_done(format!("{base}/cache.html")).await;
    let c_parts: Vec<&str> = c_out.split('|').collect();
    assert_eq!(c_parts.len(), 3, "bench-url cache.html output: {c_out}");
    assert_eq!(
        c_parts[0], c_parts[1],
        "bench-url max-age=60 reuse: {c_out}"
    );
    assert_ne!(c_parts[1], c_parts[2], "bench-url no-store bypass: {c_out}");

    hits.lock().expect("lock").clear();
    let w_out = run_bench_url_until_done(format!("{base}/worker.html")).await;
    let w_hits = hits.lock().expect("lock").clone();
    assert_eq!(w_hits, vec!["POST /wapi w1", "POST /wapi w1"]);
    let w_parts: Vec<&str> = w_out.split('|').collect();
    assert_eq!(w_parts.len(), 2, "bench-url worker.html output: {w_out}");
    assert_ne!(w_parts[0], w_parts[1], "bench-url worker POSTs: {w_out}");

    srv.abort();
}

async fn spawn_nav_cancel_server() -> (String, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (status, delay_ms, body) = match path {
                    "/start" => (
                        "200 OK",
                        0,
                        "<html><body><div id='p'>START</div></body></html>",
                    ),
                    "/slow1" => (
                        "200 OK",
                        2_000,
                        "<html><body><div id='p'>SLOW1</div></body></html>",
                    ),
                    "/fast1" => (
                        "200 OK",
                        0,
                        "<html><body><div id='p'>FAST1</div></body></html>",
                    ),
                    "/fail500" => ("500 Internal Server Error", 0, ""),
                    _ => ("404 Not Found", 0, "404"),
                };
                if delay_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                }
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });
    (format!("http://127.0.0.1:{}", addr.port()), srv)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nav_cancel_replaced_during_network_and_commit_when_second_fails() {
    let (base, srv) = spawn_nav_cancel_server().await;

    let mut h = spawn_live_desktop_harness(&format!("{base}/start")).await;
    let _ = h.client.recv_frame().await.expect("start frame");
    let tab_id = h._state.active_tab_id(DESKTOP_WINDOW_ID).expect("tab");

    // Case 1: Replaced during network fetch; second navigation fails (500).
    h.ctrl_tx
        .send(ShellControlCommand::Navigate {
            tab_id,
            url: format!("{base}/slow1"),
        })
        .await
        .expect("nav slow1");
    tokio::time::sleep(Duration::from_millis(50)).await;
    h.ctrl_tx
        .send(ShellControlCommand::Navigate {
            tab_id,
            url: format!("{base}/fail500"),
        })
        .await
        .expect("nav fail500");
    tokio::time::sleep(Duration::from_millis(200)).await;
    let tab = h._state.get_tab(tab_id).await.expect("tab");
    assert!(
        tab.url.ends_with("/start"),
        "tab must remain on /start: {}",
        tab.url
    );
    let dom_p = h
        ._state
        .adapter()
        .inner
        .query_selector_text(tab.root_frame_id, "#p")
        .await
        .expect("query #p")
        .text
        .unwrap_or_default();
    assert_eq!(dom_p.trim(), "START", "renderer must remain on START");

    // Case 2: Replaced after network fetch during IPC/host commit; second fails (500).
    h.nav_commit_delay_ms
        .store(150, std::sync::atomic::Ordering::Release);
    h.ctrl_tx
        .send(ShellControlCommand::Navigate {
            tab_id,
            url: format!("{base}/fast1"),
        })
        .await
        .expect("nav fast1");
    tokio::time::sleep(Duration::from_millis(40)).await;
    h.ctrl_tx
        .send(ShellControlCommand::Navigate {
            tab_id,
            url: format!("{base}/fail500"),
        })
        .await
        .expect("nav fail500 during commit");
    // /fast1 must finish IPC + host commit atomically and deliver its frame.
    let _ = tokio::time::timeout(Duration::from_secs(2), h.client.recv_frame())
        .await
        .expect("committed /fast1 frame")
        .expect("frame ok");
    let tab2 = h._state.get_tab(tab_id).await.expect("tab2");
    assert!(
        tab2.url.ends_with("/fast1"),
        "tab must match /fast1: {}",
        tab2.url
    );
    let dom_p2 = h
        ._state
        .adapter()
        .inner
        .query_selector_text(tab2.root_frame_id, "#p")
        .await
        .expect("query #p")
        .text
        .unwrap_or_default();
    assert_eq!(dom_p2.trim(), "FAST1", "renderer must match FAST1");

    let _ = h.shutdown_tx.send(true);
    drop(h.client);
    let _ = h.loop_task.await;
    srv.abort();
}
