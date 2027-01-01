//! Tests of page sizes and iframe sizes.

use browsr_ipc::{HostToRenderer, RendererToHost, WireCrossProcessMessage};

use crate::dom::SlabDom;
use crate::engine::CoreRenderer;

const LOGGER: &str = r#"<script>
    const log = t => { const o = document.getElementById('out'); o.textContent += t + ';'; };
    log('start ' + innerWidth + 'x' + innerHeight);
    addEventListener('resize', () => log('resize ' + innerWidth + 'x' + window.innerHeight));
</script>"#;

fn open(renderer: &mut CoreRenderer, html: &str) -> u64 {
    match renderer
        .open_url(1, "https://a.example/top", Some(html), Vec::new())
        .expect("open page")
    {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("unexpected reply: {other:?}"),
    }
}

fn set_size(renderer: &mut CoreRenderer, width: u32, height: u32) {
    let reply = renderer.handle_command_sync(HostToRenderer::SetViewport { width, height });
    assert!(
        matches!(reply, RendererToHost::ControlGenAck { .. }),
        "{reply:?}"
    );
}

/// Run one tick and return the time of the next one.
fn tick(renderer: &mut CoreRenderer, page: u64) -> Option<u64> {
    match renderer.tick_frame(page, 16).expect("tick") {
        RendererToHost::TickFrameResult { next_due_ms, .. } => next_due_ms,
        other => panic!("unexpected reply: {other:?}"),
    }
}

fn text(dom: &SlabDom, id: &str) -> String {
    let slot = dom
        .iter_slots()
        .find(|s| s.attr("id") == Some(id))
        .expect("element with id");
    dom.text_content(slot.slot_index)
}

fn page_text(renderer: &CoreRenderer, page: u64, id: &str) -> String {
    text(renderer.dom(page).expect("dom"), id)
}

fn width_of(renderer: &mut CoreRenderer, page: u64, id: &str) -> f32 {
    renderer
        .refresh_frame_layout_with_resources(page)
        .expect("layout");
    let frame = renderer.frames.get(&page).expect("frame");
    let slot = frame
        .dom
        .iter_slots()
        .find(|s| s.attr("id") == Some(id))
        .expect("element with id")
        .slot_index;
    frame.layout.bounds(slot).expect("bounds")[2]
}

#[test]
fn a_new_page_size_reaches_layout_media_queries_and_scripts() {
    let mut renderer = CoreRenderer::new();
    let html = format!(
        r#"<!doctype html><style>
            body {{ margin: 0 }}
            #half {{ width: 50vw; height: 10px }}
            #query {{ width: 10px; height: 10px }}
            @media (max-width: 900px) {{ #query {{ width: 20px }} }}
        </style><div id="half"></div><div id="query"></div><p id="out"></p>{LOGGER}<script>
            matchMedia('(max-width: 900px)').addEventListener('change', e => log('small ' + e.matches));
            visualViewport.addEventListener('resize', () => log('visual ' + visualViewport.width));
        </script>"#
    );
    let page = open(&mut renderer, &html);
    tick(&mut renderer, page);
    assert_eq!(page_text(&renderer, page, "out"), "start 1280x720;");
    assert_eq!(width_of(&mut renderer, page, "half"), 640.0);

    set_size(&mut renderer, 1000, 700);
    set_size(&mut renderer, 800, 600);
    assert_eq!(width_of(&mut renderer, page, "half"), 400.0);
    assert_eq!(width_of(&mut renderer, page, "query"), 20.0);
    tick(&mut renderer, page);
    let once = "start 1280x720;resize 800x600;visual 800;small true;";
    assert_eq!(page_text(&renderer, page, "out"), once);

    set_size(&mut renderer, 800, 600);
    tick(&mut renderer, page);
    assert_eq!(page_text(&renderer, page, "out"), once);
}

#[test]
fn a_page_that_opens_later_starts_at_the_page_size() {
    let mut renderer = CoreRenderer::new();
    set_size(&mut renderer, 806, 911);
    let html = format!(r#"<!doctype html><p id="out"></p>{LOGGER}"#);
    let page = open(&mut renderer, &html);
    tick(&mut renderer, page);
    assert_eq!(page_text(&renderer, page, "out"), "start 806x911;");

    renderer
        .navigate_with_idb(
            1,
            page,
            "https://a.example/next",
            Some(&html),
            Vec::new(),
            Vec::new(),
        )
        .expect("navigate");
    tick(&mut renderer, page);
    assert_eq!(page_text(&renderer, page, "out"), "start 806x911;");
}

#[test]
fn a_larger_page_keeps_the_scroll_offset_inside_the_document() {
    let mut renderer = CoreRenderer::new();
    let page = open(
        &mut renderer,
        r#"<!doctype html><body style="margin:0"><div style="height:1000px"></div>"#,
    );
    renderer
        .frames
        .get_mut(&page)
        .expect("frame")
        .viewport
        .scroll_y = 280.0;
    set_size(&mut renderer, 1280, 900);
    assert_eq!(renderer.frames[&page].viewport.scroll_y, 100.0);
}

#[test]
fn a_same_origin_iframe_follows_the_size_of_its_box() {
    let mut renderer = CoreRenderer::new();
    let child = format!(r#"<p id="out"></p>{LOGGER}"#).replace('"', "&quot;");
    let page = open(
        &mut renderer,
        &format!(
            r#"<!doctype html><body style="margin:0"><iframe srcdoc="{child}" style="display:block;border:0;width:50vw;height:200px"></iframe><script>1</script>"#
        ),
    );
    let child_log = |renderer: &CoreRenderer| {
        let frame = &renderer.frames[&page];
        text(
            &frame.child_frames.values().next().expect("child").dom,
            "out",
        )
    };
    for _ in 0..4 {
        tick(&mut renderer, page);
    }
    let before = child_log(&renderer);
    assert!(before.ends_with("640x200;"), "{before}");

    set_size(&mut renderer, 1000, 700);
    assert_eq!(tick(&mut renderer, page), Some(0), "a second tick is due");
    tick(&mut renderer, page);
    assert_eq!(child_log(&renderer), format!("{before}resize 500x200;"));
    tick(&mut renderer, page);
    assert_eq!(child_log(&renderer), format!("{before}resize 500x200;"));
}

#[test]
fn a_resize_message_resizes_an_iframe_of_another_process() {
    let mut renderer = CoreRenderer::new();
    let html = format!(
        r#"<!doctype html><body style="margin:0"><div id="full" style="height:5px"></div><p id="out"></p>{LOGGER}"#
    );
    let reply = renderer.handle_command_sync(HostToRenderer::OpenChildFrame {
        tab_id: 1,
        child_frame_id: 20,
        parent_frame_id: 10,
        top_frame_id: 10,
        parent_length: 1,
        viewport_width: 400,
        viewport_height: 300,
        referrer: String::new(),
        attention: browsr_ipc::WirePageAttention::Visible,
        url: "https://c.example/child".to_owned(),
        html,
        undecoded: None,
        top_url: "https://a.example/top".to_owned(),
        local_storage_seed: Vec::new(),
        idb_seed: Vec::new(),
    });
    let RendererToHost::Navigated { frame_id, .. } = reply else {
        panic!("unexpected reply: {reply:?}");
    };
    // The page size belongs to pages, not to an iframe of a page in another process.
    set_size(&mut renderer, 1000, 700);
    tick(&mut renderer, frame_id);
    assert_eq!(page_text(&renderer, frame_id, "out"), "start 400x300;");

    let reply = renderer.handle_command_sync(HostToRenderer::DeliverCrossProcessMessage {
        frame_id,
        message: WireCrossProcessMessage::Resize {
            target_frame_id: 20,
            width: 250,
            height: 100,
        },
    });
    assert!(
        matches!(reply, RendererToHost::ControlGenAck { .. }),
        "{reply:?}"
    );
    assert_eq!(width_of(&mut renderer, frame_id, "full"), 250.0);
    tick(&mut renderer, frame_id);
    assert_eq!(
        page_text(&renderer, frame_id, "out"),
        "start 400x300;resize 250x100;"
    );
}

#[test]
fn masks_of_password_fields_follow_image_size_and_scroll() {
    let mut renderer = CoreRenderer::new();
    let page = open(
        &mut renderer,
        r#"<!doctype html><body style="margin:0"><input type="password" style="display:block;position:absolute;left:100px;top:300px;width:200px;height:40px;box-sizing:border-box"><div style="height:3000px"></div>"#,
    );
    set_size(&mut renderer, 800, 600);
    renderer
        .frames
        .get_mut(&page)
        .expect("frame")
        .viewport
        .scroll_y = 100.0;
    renderer.frames.get_mut(&page).expect("frame").layout_dirty = true;
    let reply = renderer.capture(page, 1600, 1200).expect("capture");
    let RendererToHost::CaptureFrame {
        width,
        height,
        sensitive_rects,
        ..
    } = reply
    else {
        panic!("unexpected reply: {reply:?}");
    };
    assert_eq!((width, height), (1600, 1200));
    let r = &sensitive_rects[0];
    assert_eq!((r.x, r.y, r.width, r.height), (200, 400, 400, 80));
}

fn red_bbox(rgba: &[u8], width: u32, height: u32) -> (u32, u32) {
    let (mut min_x, mut min_y) = (width, height);
    let (mut max_x, mut max_y) = (0u32, 0u32);
    let mut found = false;
    for y in 0..height {
        for x in 0..width {
            let i = ((y * width + x) * 4) as usize;
            if rgba[i] > 200 && rgba[i + 1] < 50 && rgba[i + 2] < 50 {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
                found = true;
            }
        }
    }
    assert!(found, "expected red box pixels in capture");
    (max_x - min_x + 1, max_y - min_y + 1)
}

fn eval_str(renderer: &mut CoreRenderer, frame_id: u64, expr: &str) -> String {
    renderer
        .eval_console_expression(frame_id, expr)
        .expect("eval console")
        .value
}

#[test]
fn set_page_zoom_scales_rendered_pixels_and_viewport_globals() {
    let mut renderer = CoreRenderer::new();
    let page = open(
        &mut renderer,
        r#"<!doctype html><body style="margin:0;background:#ffffff"><div style="width:200px;height:100px;background:#ff0000"></div></body>"#,
    );
    set_size(&mut renderer, 800, 600);

    let capture_bbox = |r: &mut CoreRenderer| -> (u32, u32) {
        let RendererToHost::CaptureFrame {
            width,
            height,
            rgba,
            ..
        } = r.capture(page, 800, 600).expect("capture")
        else {
            panic!("expected CaptureFrame");
        };
        assert_eq!((width, height), (800, 600));
        red_bbox(&rgba, width, height)
    };

    let (w0, h0) = capture_bbox(&mut renderer);
    assert!(
        (w0 as i32 - 200).abs() <= 1 && (h0 as i32 - 100).abs() <= 1,
        "default bbox: {w0}x{h0}"
    );
    assert_eq!(
        eval_str(&mut renderer, page, "String(window.innerWidth)"),
        "800"
    );
    assert_eq!(
        eval_str(&mut renderer, page, "String(window.devicePixelRatio)"),
        "1"
    );

    let reply = renderer.handle_command_sync(HostToRenderer::SetPageZoom {
        frame_id: page,
        zoom_milli: 2000,
    });
    assert!(
        matches!(reply, RendererToHost::ControlGenAck { .. }),
        "{reply:?}"
    );
    let (w1, h1) = capture_bbox(&mut renderer);
    assert!(
        (w1 as i32 - 400).abs() <= 1 && (h1 as i32 - 200).abs() <= 1,
        "200% bbox: {w1}x{h1}"
    );
    assert_eq!(
        eval_str(&mut renderer, page, "String(window.innerWidth)"),
        "400"
    );
    assert_eq!(
        eval_str(&mut renderer, page, "String(window.devicePixelRatio)"),
        "2"
    );

    let reply = renderer.handle_command_sync(HostToRenderer::SetPageZoom {
        frame_id: page,
        zoom_milli: 1000,
    });
    assert!(
        matches!(reply, RendererToHost::ControlGenAck { .. }),
        "{reply:?}"
    );
    let (w2, h2) = capture_bbox(&mut renderer);
    assert!(
        (w2 as i32 - 200).abs() <= 1 && (h2 as i32 - 100).abs() <= 1,
        "reset bbox: {w2}x{h2}"
    );
    assert_eq!(
        eval_str(&mut renderer, page, "String(window.innerWidth)"),
        "800"
    );
    assert_eq!(
        eval_str(&mut renderer, page, "String(window.devicePixelRatio)"),
        "1"
    );
}

#[test]
fn set_frame_viewport_reflows_css_media_queries_independently_per_frame() {
    let mut renderer = CoreRenderer::new();
    let html = format!(
        r#"<!doctype html><style>
            body {{ margin: 0; background: #0000ff; }}
            @media (max-width: 500px) {{ body {{ background: #ffff00; }} }}
        </style><p id="out"></p>{LOGGER}"#
    );
    let f1 = open(&mut renderer, &html);
    let f2 = match renderer
        .open_url(1, "https://a.example/top-2", Some(&html), Vec::new())
        .expect("open second page")
    {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("unexpected reply: {other:?}"),
    };
    tick(&mut renderer, f1);
    tick(&mut renderer, f2);

    let r1 = renderer.handle_command_sync(HostToRenderer::SetFrameViewport {
        frame_id: f1,
        width: 800,
        height: 400,
    });
    assert!(matches!(r1, RendererToHost::ControlGenAck { .. }), "{r1:?}");
    let r2 = renderer.handle_command_sync(HostToRenderer::SetFrameViewport {
        frame_id: f2,
        width: 300,
        height: 400,
    });
    assert!(matches!(r2, RendererToHost::ControlGenAck { .. }), "{r2:?}");
    tick(&mut renderer, f1);
    tick(&mut renderer, f2);

    assert_eq!(
        eval_str(&mut renderer, f1, "String(window.innerWidth)"),
        "800"
    );
    assert_eq!(
        eval_str(
            &mut renderer,
            f1,
            "String(matchMedia('(max-width: 500px)').matches)"
        ),
        "false"
    );
    assert_eq!(
        eval_str(&mut renderer, f2, "String(window.innerWidth)"),
        "300"
    );
    assert_eq!(
        eval_str(
            &mut renderer,
            f2,
            "String(matchMedia('(max-width: 500px)').matches)"
        ),
        "true"
    );
    assert!(
        page_text(&renderer, f2, "out").contains("resize 300x400;"),
        "expected resize event on frame 2, got {}",
        page_text(&renderer, f2, "out")
    );

    let RendererToHost::CaptureFrame { rgba: rgba1, .. } =
        renderer.capture(f1, 800, 400).expect("capture f1")
    else {
        panic!("expected CaptureFrame f1");
    };
    let (p1r, p1g, p1b) = (rgba1[0], rgba1[1], rgba1[2]);
    assert!(
        p1b > 200 && p1r < 40,
        "expected non-yellow blue on frame 1, got ({p1r}, {p1g}, {p1b})"
    );

    let RendererToHost::CaptureFrame { rgba: rgba2, .. } =
        renderer.capture(f2, 300, 400).expect("capture f2")
    else {
        panic!("expected CaptureFrame f2");
    };
    let (p2r, p2g, p2b) = (rgba2[0], rgba2[1], rgba2[2]);
    assert!(
        p2r > 200 && p2g > 200 && p2b < 40,
        "expected yellow on frame 2, got ({p2r}, {p2g}, {p2b})"
    );
}

#[test]
fn assigned_viewport_preserved_across_zoom_restore_and_navigation() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><body style="margin:0"><p id="out"></p></body>"#;
    set_size(&mut renderer, 1200, 800);
    let frame_a = open(&mut renderer, html);
    let frame_b = match renderer
        .open_url(2, "https://b.example/start", Some(html), Vec::new())
        .expect("open frame_b")
    {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("unexpected reply: {other:?}"),
    };

    let r_vp = renderer.handle_command_sync(HostToRenderer::SetFrameViewport {
        frame_id: frame_b,
        width: 600,
        height: 800,
    });
    assert!(matches!(r_vp, RendererToHost::ControlGenAck { .. }));

    let r_zoom = renderer.handle_command_sync(HostToRenderer::SetPageZoom {
        frame_id: frame_b,
        zoom_milli: 1500,
    });
    assert!(matches!(r_zoom, RendererToHost::ControlGenAck { .. }));
    assert_eq!(
        eval_str(&mut renderer, frame_b, "String(window.innerWidth)"),
        "400"
    );
    assert_eq!(
        eval_str(&mut renderer, frame_b, "String(window.devicePixelRatio)"),
        "1.5"
    );
    assert_eq!(
        eval_str(&mut renderer, frame_a, "String(window.innerWidth)"),
        "1200"
    );

    let r_restore = renderer.handle_command_sync(HostToRenderer::SetFrameViewport {
        frame_id: frame_b,
        width: 1200,
        height: 800,
    });
    assert!(matches!(r_restore, RendererToHost::ControlGenAck { .. }));
    assert_eq!(
        eval_str(&mut renderer, frame_b, "String(window.innerWidth)"),
        "800"
    );

    let r_reset = renderer.handle_command_sync(HostToRenderer::SetPageZoom {
        frame_id: frame_b,
        zoom_milli: 1000,
    });
    assert!(matches!(r_reset, RendererToHost::ControlGenAck { .. }));
    assert_eq!(
        eval_str(&mut renderer, frame_b, "String(window.innerWidth)"),
        "1200"
    );

    let r_narrow = renderer.handle_command_sync(HostToRenderer::SetFrameViewport {
        frame_id: frame_b,
        width: 600,
        height: 800,
    });
    assert!(matches!(r_narrow, RendererToHost::ControlGenAck { .. }));
    renderer
        .navigate_with_idb(
            2,
            frame_b,
            "https://b.example/next",
            Some(html),
            Vec::new(),
            Vec::new(),
        )
        .expect("navigate inside narrow pane");
    assert_eq!(
        renderer
            .frames
            .get(&frame_b)
            .expect("frame_b")
            .assigned_viewport,
        (600, 800)
    );
    assert_eq!(
        eval_str(&mut renderer, frame_b, "String(window.innerWidth)"),
        "600"
    );
}

#[test]
fn window_name_persists_same_site_and_clears_cross_site() {
    let mut renderer = CoreRenderer::new();
    let page1 = r#"<!doctype html><html><body>
        <div id="out"></div>
        <script>
            window.name = 'kept-name';
            document.getElementById('out').textContent = window.name;
        </script>
    </body></html>"#;
    let read_page = r#"<!doctype html><html><body>
        <div id="out"></div>
        <script>
            document.getElementById('out').textContent = window.name;
        </script>
    </body></html>"#;

    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://app.example.test/one", Some(page1), Vec::new())
        .expect("open page1")
    else {
        panic!("expected Navigated");
    };
    assert_eq!(
        renderer
            .frames
            .get(&frame_id)
            .and_then(|f| f.frame_tree.node(f.frame_tree.root_frame_id()))
            .map(|n| n.name.as_str()),
        Some("kept-name")
    );

    let _ = renderer
        .navigate(
            1,
            frame_id,
            "https://sub.example.test/two",
            Some(read_page),
            Vec::new(),
        )
        .expect("same-site navigate");
    assert_eq!(page_text(&renderer, frame_id, "out"), "kept-name");

    let _ = renderer
        .navigate(
            1,
            frame_id,
            "https://other.example/three",
            Some(read_page),
            Vec::new(),
        )
        .expect("cross-site navigate");
    assert_eq!(page_text(&renderer, frame_id, "out"), "");
}
