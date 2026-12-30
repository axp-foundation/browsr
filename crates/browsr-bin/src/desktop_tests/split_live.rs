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
