#![cfg(test)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use browsr_host::{ActorContext, ExecOptions};
use browsr_ui::{SplitAxis, SplitNode};

use super::harness::{serve_delayed_routes, spawn_live_desktop_harness};
use crate::desktop::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_split_renders_both_panes_updates_inactive_and_reflows_viewport() {
    let routes = Arc::new(vec![
        (
            "/a",
            0,
            r#"<!doctype html><html style="height:100%"><body style="margin:0;height:100%;background:#ff0000"></body></html>"#
                .to_owned(),
        ),
        (
            "/b",
            0,
            r#"<!doctype html><html style="height:100%"><body style="margin:0;height:100%;background:#0000ff"><script>setTimeout(()=>{document.body.style.background='#00ff00';},1200);</script></body></html>"#
                .to_owned(),
        ),
    ]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/a")).await;
    let _ = h.client.recv_frame().await.expect("initial tab A frame");

    let tab_a = h._state.active_tab_id(DESKTOP_WINDOW_ID).expect("tab A");
    let tab_b = h
        ._state
        .commands()
        .create_tab(
            &ActorContext::Human,
            DESKTOP_WINDOW_ID,
            None,
            &format!("{base}/b"),
            &ExecOptions::default(),
        )
        .await
        .expect("create tab B")
        .tab_id;
    let _ = h._state.set_active_tab_for_window(DESKTOP_WINDOW_ID, tab_a);

    h._state.set_ui_split_tree_for_window(
        DESKTOP_WINDOW_ID,
        Some(SplitNode::Split {
            axis: SplitAxis::Horizontal,
            ratio_milli: 500,
            first: Box::new(SplitNode::Leaf { tab_id: tab_a }),
            second: Box::new(SplitNode::Leaf { tab_id: tab_b }),
        }),
    );
    let _ = h
        .client
        .send_input(&ViewerInputEvent::PageResize {
            width: 320,
            height: 200,
            scale: 1.0,
            window_width: 320,
            window_height: 200,
        })
        .await;

    let ((width_a_50, px_a_50), (width_b_50, px_b_50)) =
        wait_for_both_panes(&mut h.client, tab_a, tab_b, |wa, wb| {
            (wa as i32 - wb as i32).abs() <= 2 && wa < 320
        })
        .await;
    assert!(
        (width_a_50 as i32 - width_b_50 as i32).abs() <= 2,
        "expected ~50/50 split, got ({width_a_50}, {width_b_50})"
    );
    assert!(
        px_a_50[0] > 200 && px_a_50[1] < 40 && px_a_50[2] < 40,
        "expected RED in tab_a at 50/50, got {px_a_50:?}"
    );

    // Wait for inactive Pane B's 1200ms timer to push a fresh green frame while Pane A stays active.
    assert_eq!(h._state.active_tab_id(DESKTOP_WINDOW_ID), Some(tab_a));
    wait_for_green_b_frame(&mut h.client, tab_b, px_b_50).await;

    // Reflow split ratio 50/50 -> 70/30 and verify both panes re-render at distinct widths.
    h._state.set_ui_split_tree_for_window(
        DESKTOP_WINDOW_ID,
        Some(SplitNode::Split {
            axis: SplitAxis::Horizontal,
            ratio_milli: 700,
            first: Box::new(SplitNode::Leaf { tab_id: tab_a }),
            second: Box::new(SplitNode::Leaf { tab_id: tab_b }),
        }),
    );
    let _ = h
        .client
        .send_input(&ViewerInputEvent::PageResize {
            width: 800,
            height: 600,
            scale: 1.0,
            window_width: 800,
            window_height: 600,
        })
        .await;
    let ((width_a_70, _), (width_b_70, _)) =
        wait_for_both_panes(&mut h.client, tab_a, tab_b, |wa, wb| wa > wb).await;
    assert!(
        width_a_70 > width_b_70,
        "expected 70/30 split widths width_a ({width_a_70}) > width_b ({width_b_70})"
    );

    srv.abort();
}

async fn wait_for_green_b_frame(
    client: &mut super::harness::AckingViewerClient,
    tab_b: u64,
    initial_px: [u8; 4],
) {
    let mut saw_green_b = initial_px[1] > 200 && initial_px[0] < 40 && initial_px[2] < 40;
    let mut last_b_px = Some(initial_px);
    let mut b_frames = 0usize;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while !saw_green_b && tokio::time::Instant::now() < deadline {
        let Ok(Ok((meta, rgba))) =
            tokio::time::timeout(Duration::from_millis(250), client.recv_frame()).await
        else {
            continue;
        };
        if meta.tab_id == tab_b
            && let Some(px) = sample_center_px(meta.width, meta.height, &rgba)
        {
            b_frames += 1;
            last_b_px = Some(px);
            if px[1] > 200 && px[0] < 40 && px[2] < 40 {
                saw_green_b = true;
            }
        }
    }
    assert!(
        saw_green_b,
        "inactive Pane B must push updated green frame on timer (b_frames={b_frames}, last_b_px={last_b_px:?})"
    );
}

fn sample_center_px(width: u32, height: u32, rgba: &[u8]) -> Option<[u8; 4]> {
    let cx = (width / 2) as usize;
    let cy = (height / 2) as usize;
    let off = (cy * width as usize + cx) * 4;
    let s = rgba.get(off..off + 4)?;
    Some([s[0], s[1], s[2], s[3]])
}

async fn wait_for_both_panes(
    client: &mut super::harness::AckingViewerClient,
    tab_a: u64,
    tab_b: u64,
    pred: impl Fn(u32, u32) -> bool,
) -> ((u32, [u8; 4]), (u32, [u8; 4])) {
    let mut seen: HashMap<u64, (u32, [u8; 4])> = HashMap::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let (Some(&a), Some(&b)) = (seen.get(&tab_a), seen.get(&tab_b))
            && pred(a.0, b.0)
        {
            return (a, b);
        }
        let Ok(Ok((meta, rgba))) =
            tokio::time::timeout(Duration::from_millis(200), client.recv_frame()).await
        else {
            continue;
        };
        if (meta.tab_id == tab_a || meta.tab_id == tab_b)
            && let Some(px) = sample_center_px(meta.width, meta.height, &rgba)
        {
            seen.insert(meta.tab_id, (meta.width, px));
        }
    }
    panic!("timed out waiting for both pane frames ({tab_a}, {tab_b}), saw: {seen:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_split_reflows_css_media_queries_independently_per_pane() {
    let routes = Arc::new(vec![
        (
            "/mq-a",
            0,
            r#"<!doctype html><html style="height:100%"><head><style>html,body{margin:0;height:100%;background:#ff0000}@media(max-width:400px){html,body{background:#ffff00}}</style></head><body></body></html>"#.to_owned(),
        ),
        (
            "/mq-b",
            0,
            r#"<!doctype html><html style="height:100%"><head><style>html,body{margin:0;height:100%;background:#0000ff}@media(max-width:400px){html,body{background:#ffff00}}</style></head><body></body></html>"#.to_owned(),
        ),
    ]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/mq-a")).await;
    let _ = h.client.recv_frame().await.expect("initial tab A frame");

    let tab_a = h._state.active_tab_id(DESKTOP_WINDOW_ID).expect("tab A");
    let tab_b = h
        ._state
        .commands()
        .create_tab(
            &ActorContext::Human,
            DESKTOP_WINDOW_ID,
            None,
            &format!("{base}/mq-b"),
            &ExecOptions::default(),
        )
        .await
        .expect("create tab B")
        .tab_id;
    let _ = h._state.set_active_tab_for_window(DESKTOP_WINDOW_ID, tab_a);

    // 70/30 split at 1000x400 -> Pane A is ~700px (>400px, RED), Pane B is ~300px (<=400px, YELLOW).
    h._state.set_ui_split_tree_for_window(
        DESKTOP_WINDOW_ID,
        Some(SplitNode::Split {
            axis: SplitAxis::Horizontal,
            ratio_milli: 700,
            first: Box::new(SplitNode::Leaf { tab_id: tab_a }),
            second: Box::new(SplitNode::Leaf { tab_id: tab_b }),
        }),
    );
    let _ = h
        .client
        .send_input(&ViewerInputEvent::PageResize {
            width: 1000,
            height: 400,
            scale: 1.0,
            window_width: 1000,
            window_height: 400,
        })
        .await;

    let ((wa, px_a), (wb, px_b)) =
        wait_for_both_panes(&mut h.client, tab_a, tab_b, |wa, wb| wa >= 600 && wb <= 400).await;
    assert!(
        wa > 400 && wb <= 400,
        "expected Pane A > 400px and Pane B <= 400px, got ({wa}, {wb})"
    );
    assert!(
        px_a[0] > 200 && px_a[1] < 40 && px_a[2] < 40,
        "expected RED in wide Pane A ({wa}px), got {px_a:?}"
    );
    assert!(
        px_b[0] > 200 && px_b[1] > 200 && px_b[2] < 40,
        "expected YELLOW in narrow Pane B ({wb}px <= 400px), got {px_b:?}"
    );

    srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_split_hidpi_close_restore_and_zoom_preserve_pane_width() {
    let html_a = r#"<!doctype html><html style="height:100%"><head><style>html,body{margin:0;height:2000px;background:#0044ff}@media(max-width:650px){html,body{background:#00cc44}}</style></head><body><pre id="m">init</pre><script>let r=0;function u(){document.getElementById('m').textContent='w='+innerWidth+';r='+r+';s='+Math.round(scrollY);}addEventListener('resize',()=>{r++;u();});addEventListener('scroll',u);u();</script></body></html>"#;
    let html_b = r#"<!doctype html><html style="height:100%"><head><style>html,body{margin:0;height:2000px;background:#ff0000}@media(max-width:650px){html,body{background:#ffff00}}</style></head><body><pre id="m">init</pre><script>let r=0;function u(){document.getElementById('m').textContent='w='+innerWidth+';r='+r+';s='+Math.round(scrollY);}addEventListener('resize',()=>{r++;u();});addEventListener('scroll',u);u();</script></body></html>"#;
    let routes = Arc::new(vec![
        ("/h-a", 0, html_a.to_owned()),
        ("/h-b", 0, html_b.to_owned()),
    ]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/h-a")).await;
    let _ = h.client.recv_frame().await.expect("initial tab A frame");

    let tab_a = h._state.active_tab_id(DESKTOP_WINDOW_ID).expect("tab A");
    let tab_b = h
        ._state
        .commands()
        .create_tab(
            &ActorContext::Human,
            DESKTOP_WINDOW_ID,
            None,
            &format!("{base}/h-b"),
            &ExecOptions::default(),
        )
        .await
        .expect("create tab B")
        .tab_id;
    let _ = h._state.set_active_tab_for_window(DESKTOP_WINDOW_ID, tab_a);

    h._state.set_ui_split_tree_for_window(
        DESKTOP_WINDOW_ID,
        Some(SplitNode::Split {
            axis: SplitAxis::Horizontal,
            ratio_milli: 500,
            first: Box::new(SplitNode::Leaf { tab_id: tab_a }),
            second: Box::new(SplitNode::Leaf { tab_id: tab_b }),
        }),
    );

    // 1. HiDPI scaling: 1200x800 logical 50/50 split -> CSS innerWidth == 600 at every DPR.
    for (scale, expected_phys_w) in [(1.0_f32, 600_u32), (1.25, 750), (1.5, 900), (2.0, 1200)] {
        let _ = h
            .client
            .send_input(&ViewerInputEvent::PageResize {
                width: 1200,
                height: 800,
                scale,
                window_width: 1200,
                window_height: 800,
            })
            .await;
        let ((wa, px_a), (wb, px_b)) =
            wait_for_both_panes(&mut h.client, tab_a, tab_b, |wa, wb| {
                (wa as i32 - expected_phys_w as i32).abs() <= 4
                    && (wb as i32 - expected_phys_w as i32).abs() <= 4
            })
            .await;
        assert!(
            (wa as i32 - expected_phys_w as i32).abs() <= 4
                && (wb as i32 - expected_phys_w as i32).abs() <= 4,
            "scale {scale}: expected phys ~{expected_phys_w}, got ({wa}, {wb})"
        );
        assert!(
            px_a[1] > 150 && px_a[2] < 80,
            "scale {scale}: expected green @media(max-width:650px) on pane A, got {px_a:?}"
        );
        assert!(
            px_b[0] > 200 && px_b[1] > 200 && px_b[2] < 40,
            "scale {scale}: expected yellow @media(max-width:650px) on pane B, got {px_b:?}"
        );
        let (css_wa, _, _) =
            wait_for_pane_metrics(&h._state, tab_a, |w, _, _| w == 600, "scale pane A w=600").await;
        let (css_wb, _, _) =
            wait_for_pane_metrics(&h._state, tab_b, |w, _, _| w == 600, "scale pane B w=600").await;
        assert_eq!(css_wa, 600, "scale {scale}: pane A CSS innerWidth");
        assert_eq!(css_wb, 600, "scale {scale}: pane B CSS innerWidth");
    }

    // 2. Zoom inside split pane preserves pane width (600 / 1.5 == 400, companion stays 600).
    let disp = browsr_host::HostAppDispatcher::new(Arc::clone(&h._state));
    browsr_app::AppDispatcher::execute(
        &disp,
        browsr_app::BrowserCommand::SetTabZoom {
            tab_id: tab_b,
            delta_milli: 500,
        },
        browsr_app::CommandContext::human(),
    )
    .await
    .expect("zoom pane B to 150%");
    let (z_wa, _, _) =
        wait_for_pane_metrics(&h._state, tab_a, |w, _, _| w == 600, "zoom pane A w=600").await;
    let (z_wb, _, _) =
        wait_for_pane_metrics(&h._state, tab_b, |w, _, _| w == 400, "zoom pane B w=400").await;
    assert_eq!(z_wa, 600, "pane A must remain 600 when pane B zooms");
    assert_eq!(z_wb, 400, "pane B at 150% inside 600px pane must be 400");
    browsr_app::AppDispatcher::execute(
        &disp,
        browsr_app::BrowserCommand::ResetTabZoom { tab_id: tab_b },
        browsr_app::CommandContext::human(),
    )
    .await
    .expect("reset pane B zoom");

    assert_split_ratio_scroll_and_focus(&mut h, tab_a, tab_b).await;
    srv.abort();
}

async fn assert_split_ratio_scroll_and_focus(
    h: &mut super::harness::LiveDesktopHarness,
    tab_a: u64,
    tab_b: u64,
) {
    // 3. Divider ratio command, JS resize events, independent scroll, and FocusPane.
    let (_, resizes_a0, _) = read_pane_metrics(&h._state, tab_a).await;
    let (_, resizes_b0, _) = read_pane_metrics(&h._state, tab_b).await;
    let disp = browsr_host::HostAppDispatcher::new(Arc::clone(&h._state));
    browsr_app::AppDispatcher::execute(
        &disp,
        browsr_app::BrowserCommand::SetSplitRatio {
            window_id: DESKTOP_WINDOW_ID,
            ratio_milli: 700,
        },
        browsr_app::CommandContext::human(),
    )
    .await
    .expect("SetSplitRatio(700)");
    let (r_wa, r_ra, _) = wait_for_pane_metrics(
        &h._state,
        tab_a,
        |w, r, _| w > 800 && r > resizes_a0,
        "SetSplitRatio(700) pane A",
    )
    .await;
    let (r_wb, r_rb, _) = wait_for_pane_metrics(
        &h._state,
        tab_b,
        |w, r, _| w < 400 && r > resizes_b0,
        "SetSplitRatio(700) pane B",
    )
    .await;
    assert!(
        r_wa > 800 && r_wb < 400,
        "expected ~840/~360 after SetSplitRatio(700), got ({r_wa}, {r_wb})"
    );
    assert!(
        r_ra > resizes_a0 && r_rb > resizes_b0,
        "both panes must fire JS resize on SetSplitRatio"
    );
    let _ = h
        .client
        .send_input(&ViewerInputEvent::Wheel { dx: 0.0, dy: 200.0 })
        .await;
    let (_, _, scroll_a) =
        wait_for_pane_metrics(&h._state, tab_a, |_, _, s| s > 0, "pane A scroll > 0").await;
    let (_, _, scroll_b) = read_pane_metrics(&h._state, tab_b).await;
    assert!(scroll_a > 0, "pane A must scroll independently");
    assert_eq!(scroll_b, 0, "pane B scrollY must remain 0");
    // Targeted wheel on inactive pane B scrolls B without stealing keyboard focus from A.
    let _ = h
        .client
        .send_input(&ViewerInputEvent::TargetPane {
            tab_id: tab_b,
            event: Box::new(ViewerInputEvent::Wheel { dx: 0.0, dy: 200.0 }),
        })
        .await;
    let (_, _, scroll_b_targeted) = wait_for_pane_metrics(
        &h._state,
        tab_b,
        |_, _, s| s > 0,
        "targeted wheel scrolls pane B",
    )
    .await;
    assert!(
        scroll_b_targeted > 0,
        "pane B must scroll on targeted wheel"
    );
    assert_eq!(
        h._state.active_tab_id(DESKTOP_WINDOW_ID),
        Some(tab_a),
        "targeted wheel on pane B must preserve keyboard focus on pane A"
    );
    let _ = h
        .client
        .send_input(&ViewerInputEvent::FocusPane { tab_id: tab_b })
        .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if h._state.active_tab_id(DESKTOP_WINDOW_ID) == Some(tab_b) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(h._state.active_tab_id(DESKTOP_WINDOW_ID), Some(tab_b));

    assert_split_close_restores_viewports(h, &disp, tab_a, tab_b).await;
}

async fn assert_split_close_restores_viewports(
    h: &mut super::harness::LiveDesktopHarness,
    disp: &browsr_host::HostAppDispatcher<super::harness::CountingAdapter>,
    tab_a: u64,
    tab_b: u64,
) {
    // 4. Close split without window resize -> surviving active tab_b restores 1200px logical
    // (2400px physical at DPR 2.0) and emits a fresh post-collapse desktop red frame, and tab_a
    // viewport also restores to 1200px.
    let pre_collapse_frame_id = drain_buffered_frame_id(&mut h.client).await;
    browsr_app::AppDispatcher::execute(
        disp,
        browsr_app::BrowserCommand::ToggleSplitPane {
            window_id: DESKTOP_WINDOW_ID,
        },
        browsr_app::CommandContext::human(),
    )
    .await
    .expect("ToggleSplitPane OFF");
    assert_eq!(h._state.active_tab_id(DESKTOP_WINDOW_ID), Some(tab_b));
    let (restored_w_b, _, _) = wait_for_pane_metrics(
        &h._state,
        tab_b,
        |w, _, _| w == 1200,
        "split close restore tab B w=1200",
    )
    .await;
    assert_eq!(
        restored_w_b, 1200,
        "surviving active tab B must restore 1200px without window resize"
    );
    wait_for_fresh_red_b_frame(&mut h.client, tab_b, pre_collapse_frame_id).await;
    let (restored_w_a, _, _) = wait_for_pane_metrics(
        &h._state,
        tab_a,
        |w, _, _| w == 1200,
        "split close restore tab A w=1200",
    )
    .await;
    assert_eq!(
        restored_w_a, 1200,
        "collapsed tab A must restore 1200px without window resize"
    );
}

async fn drain_buffered_frame_id(client: &mut super::harness::AckingViewerClient) -> u64 {
    let mut max_frame_id = 0u64;
    while let Ok(Ok((meta, _))) =
        tokio::time::timeout(Duration::from_millis(50), client.recv_frame()).await
    {
        max_frame_id = max_frame_id.max(meta.frame_id);
    }
    max_frame_id
}

async fn wait_for_fresh_red_b_frame(
    client: &mut super::harness::AckingViewerClient,
    tab_b: u64,
    pre_collapse_frame_id: u64,
) {
    let mut last = None;
    let mut frames = 0usize;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let Ok(Ok((meta, rgba))) =
            tokio::time::timeout(Duration::from_millis(250), client.recv_frame()).await
        else {
            continue;
        };
        if meta.tab_id == tab_b
            && meta.frame_id > pre_collapse_frame_id
            && let Some(px) = sample_center_px(meta.width, meta.height, &rgba)
        {
            frames += 1;
            last = Some((meta.frame_id, meta.width, px));
            if (meta.width as i32 - 2400).abs() <= 8 && px[0] > 200 && px[1] < 40 && px[2] < 40 {
                return;
            }
        }
    }
    panic!(
        "split close must emit fresh desktop red frame (~2400px at DPR 2.0, frame_id > {pre_collapse_frame_id}) for tab B (frames={frames}, last={last:?})"
    );
}

async fn wait_for_pane_metrics<A: browsr_host::EngineAdapter + 'static>(
    state: &Arc<browsr_host::BrowserServerState<A>>,
    tab_id: u64,
    pred: impl Fn(u32, u32, u32) -> bool,
    label: &str,
) -> (u32, u32, u32) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut last = (0, 0, 0);
    while tokio::time::Instant::now() < deadline {
        last = read_pane_metrics(state, tab_id).await;
        if pred(last.0, last.1, last.2) {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for pane metrics ({label}) on tab {tab_id}, last={last:?}");
}

async fn read_pane_metrics<A: browsr_host::EngineAdapter + 'static>(
    state: &Arc<browsr_host::BrowserServerState<A>>,
    tab_id: u64,
) -> (u32, u32, u32) {
    let tab = state.get_tab(tab_id).await.expect("tab");
    let obs = state
        .adapter()
        .observe(tab.root_frame_id, None, 64)
        .await
        .expect("observe");
    let browsr_ipc::WireObservation::Patch(patch) = obs else {
        panic!("expected WireObservation::Patch for tab {tab_id}, got {obs:?}");
    };
    let text = patch
        .nodes
        .iter()
        .find_map(|n| {
            let s = n.label.as_str();
            s.starts_with("w=").then_some(s)
        })
        .unwrap_or_else(|| panic!("missing w= metrics node in tab {tab_id}: {:?}", patch.nodes));
    let mut w = 0u32;
    let mut r = 0u32;
    let mut s = 0u32;
    for part in text.split(';') {
        if let Some(v) = part.strip_prefix("w=") {
            w = v.parse().unwrap_or(0);
        } else if let Some(v) = part.strip_prefix("r=") {
            r = v.parse().unwrap_or(0);
        } else if let Some(v) = part.strip_prefix("s=") {
            s = v.parse().unwrap_or(0);
        }
    }
    (w, r, s)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_resize_page_area_rollback_restores_both_split_pane_inner_widths_in_engine() {
    let html = r#"<!doctype html><html style="height:100%"><body><pre id="m">init</pre><script>let r=0;function u(){document.getElementById('m').textContent='w='+innerWidth+';r='+r+';s='+Math.round(scrollY);}addEventListener('resize',()=>{r++;u();});u();</script></body></html>"#;
    let routes = Arc::new(vec![
        ("/rb-a", 0, html.to_owned()),
        ("/rb-b", 0, html.to_owned()),
    ]);
    let (base, srv) = serve_delayed_routes(routes).await;
    let mut h = spawn_live_desktop_harness(&format!("{base}/rb-a")).await;
    let _ = h.client.recv_frame().await.expect("initial tab A frame");

    let tab_a = h._state.active_tab_id(DESKTOP_WINDOW_ID).expect("tab A");
    let tab_b = h
        ._state
        .commands()
        .create_tab(
            &ActorContext::Human,
            DESKTOP_WINDOW_ID,
            None,
            &format!("{base}/rb-b"),
            &ExecOptions::default(),
        )
        .await
        .expect("create tab B")
        .tab_id;
    let _ = h._state.set_active_tab_for_window(DESKTOP_WINDOW_ID, tab_a);

    h._state
        .commands()
        .resize_page_area(1200, 800)
        .await
        .expect("resize 1200x800");
    h._state
        .apply_window_split_tree(
            DESKTOP_WINDOW_ID,
            Some(SplitNode::Split {
                axis: SplitAxis::Horizontal,
                ratio_milli: 500,
                first: Box::new(SplitNode::Leaf { tab_id: tab_a }),
                second: Box::new(SplitNode::Leaf { tab_id: tab_b }),
            }),
        )
        .await
        .expect("apply 50/50 split");

    let (wa0, _, _) =
        wait_for_pane_metrics(&h._state, tab_a, |w, _, _| w == 600, "initial pane A w=600").await;
    let (wb0, _, _) =
        wait_for_pane_metrics(&h._state, tab_b, |w, _, _| w == 600, "initial pane B w=600").await;
    assert_eq!((wa0, wb0), (600, 600));

    // Fail the 2nd set_frame_viewport call during resize_page_area(1000, 700):
    // set_page_size(1000, 700) succeeds, pane A (500, 700) succeeds, pane B fails.
    h.arm_fail_nth_viewport_call(2);
    let err = h
        ._state
        .commands()
        .resize_page_area(1000, 700)
        .await
        .expect_err("resize_page_area must fail when pane B fails");
    assert!(
        err.to_string().contains("set_frame_viewport"),
        "expected injected viewport error, got {err}"
    );
    assert_eq!(
        h._state.commands().page_area().expect("page_area"),
        (1200, 800)
    );

    // Real CoreRenderer JS innerWidth must remain 600 for BOTH panes (global set_page_size(1200, 800)
    // ran BEFORE restoring both split leaves to 600).
    let (wa1, _, _) = wait_for_pane_metrics(
        &h._state,
        tab_a,
        |w, _, _| w == 600,
        "rollback pane A innerWidth=600",
    )
    .await;
    let (wb1, _, _) = wait_for_pane_metrics(
        &h._state,
        tab_b,
        |w, _, _| w == 600,
        "rollback pane B innerWidth=600",
    )
    .await;
    assert_eq!((wa1, wb1), (600, 600));

    srv.abort();
}
