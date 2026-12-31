//! Tests for all 11 zero-raster typed pipeline inspection stages.

#![cfg(test)]

use browsr_ipc::{HostToRenderer, RendererToHost};
use browsr_proto::{InspectPayload, InspectRequest, InspectResponse, InspectStage};

use crate::engine::CoreRenderer;

fn open_fixture(renderer: &mut CoreRenderer) -> u64 {
    let html = r#"<!doctype html><html><head><style>
        .card { width: 200px; height: 100px; color: #111111; background-color: #eeeeee; }
    </style></head><body style="margin:0">
        <div id="c1" class="card">Hello</div>
        <button id="btn">Run</button>
    </body></html>"#;
    match renderer
        .open_url(1, "https://a.example/inspect", Some(html), Vec::new())
        .expect("open")
    {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("unexpected reply: {other:?}"),
    }
}

#[test]
fn inspect_all_11_stages_zero_raster_and_read_only() {
    let mut renderer = CoreRenderer::new();
    let frame_id = open_fixture(&mut renderer);
    let seq_before = renderer.frames.get(&frame_id).expect("frame").mutation_seq;

    for stage in [
        InspectStage::Dom,
        InspectStage::Styles,
        InspectStage::Cascade,
        InspectStage::Layout,
        InspectStage::Fragments,
        InspectStage::Paint,
        InspectStage::Layers,
        InspectStage::Fonts,
        InspectStage::Accessibility,
        InspectStage::Invalidation,
        InspectStage::Performance,
    ] {
        let req = InspectRequest::new(frame_id, stage);
        let resp = renderer.inspect(&req).expect("inspect stage");
        assert_eq!(resp.frame_id, frame_id);
        assert_eq!(resp.mutation_seq, seq_before, "stage {stage:?} mutated seq");
        match resp.payload {
            InspectPayload::Dom(v) => assert!(!v.is_empty()),
            InspectPayload::Styles(v) => assert!(!v.is_empty()),
            InspectPayload::Cascade(v) => assert!(!v.is_empty()),
            InspectPayload::Layout(v) => assert!(!v.is_empty()),
            InspectPayload::Fragments(v) => assert!(!v.is_empty()),
            InspectPayload::Paint(v) => assert!(!v.is_empty()),
            InspectPayload::Layers(v) => assert!(!v.is_empty()),
            InspectPayload::Fonts(f) => assert!(!f.fallback_chain.is_empty()),
            InspectPayload::Accessibility(v) => assert!(!v.is_empty()),
            InspectPayload::Invalidation(_) => {}
            InspectPayload::Performance(p) => {
                assert_eq!(p.raster_allocs, 0);
                assert!(p.dom_nodes > 0);
            }
        }
    }

    let frame = renderer.frames.get(&frame_id).expect("frame");
    assert_eq!(frame.pipeline.timings.raster_allocs, 0);
    assert_eq!(frame.mutation_seq, seq_before);
}

#[test]
fn inspect_paginates_and_round_trips_over_ipc() {
    let mut renderer = CoreRenderer::new();
    let frame_id = open_fixture(&mut renderer);
    let req = InspectRequest {
        max_entries: 2,
        ..InspectRequest::new(frame_id, InspectStage::Dom)
    };
    let req_json = serde_json::to_string(&req).expect("encode req");
    let reply = renderer.handle_command_sync(HostToRenderer::Inspect {
        frame_id,
        request_json: req_json,
    });
    let RendererToHost::InspectResult {
        frame_id: out_fid,
        response_json,
    } = reply
    else {
        panic!("expected InspectResult, got {reply:?}");
    };
    assert_eq!(out_fid, frame_id);
    let resp: InspectResponse = serde_json::from_str(&response_json).expect("decode resp");
    assert!(resp.truncated);
    assert_eq!(resp.next_cursor, Some(2));
    assert!(matches!(resp.payload, InspectPayload::Dom(v) if v.len() == 2));
}

#[test]
fn inspect_cascade_reports_real_selectors_specificity_and_winners() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><head><style>
        button { color: black; }
        .primary { color: blue; }
        #checkout { color: red !important; }
    </style></head><body>
        <button id="checkout" class="primary">Buy</button>
    </body></html>"#;
    let frame_id = match renderer
        .open_url(1, "https://a.example/cascade", Some(html), Vec::new())
        .expect("open")
    {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("unexpected reply: {other:?}"),
    };
    let btn_slot = renderer
        .frames
        .get(&frame_id)
        .expect("frame")
        .dom
        .iter_slots()
        .find(|s| s.attr("id") == Some("checkout"))
        .expect("checkout button")
        .slot_index;
    let req = InspectRequest {
        node_id: Some(u64::from(btn_slot)),
        ..InspectRequest::new(frame_id, InspectStage::Cascade)
    };
    let resp = renderer.inspect(&req).expect("inspect cascade");
    let InspectPayload::Cascade(rules) = resp.payload else {
        panic!("expected Cascade payload");
    };
    assert_eq!(rules.len(), 3, "got rules: {rules:?}");
    let find = |sel: &str| {
        rules
            .iter()
            .find(|r| r.selector == sel)
            .unwrap_or_else(|| panic!("missing selector {sel} in {rules:?}"))
    };
    let r_btn = find("button");
    assert_eq!(r_btn.specificity, (0, 0, 1));
    assert!(!r_btn.declarations[0].important);
    assert!(!r_btn.declarations[0].won);

    let r_cls = find(".primary");
    assert_eq!(r_cls.specificity, (0, 1, 0));
    assert!(!r_cls.declarations[0].important);
    assert!(!r_cls.declarations[0].won);

    let r_id = find("#checkout");
    assert_eq!(r_id.specificity, (1, 0, 0));
    assert!(r_id.declarations[0].important);
    assert!(r_id.declarations[0].won);
    assert_eq!(
        renderer
            .frames
            .get(&frame_id)
            .expect("frame")
            .pipeline
            .timings
            .raster_allocs,
        0
    );
}

#[test]
fn inspect_paint_layers_and_fonts_reflect_real_pipeline_zero_raster() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><head><style>
        body { margin: 0; font-family: "CustomBrand", Georgia, serif; }
        #card {
            width: 200px;
            height: 100px;
            background-color: #fafafa;
            border: 2px solid #222222;
            box-shadow: 4px 4px 8px rgba(0,0,0,0.5);
            opacity: 0.75;
            transform: translateX(12px);
        }
        #scroller { width: 120px; height: 80px; overflow: scroll; }
        #sticky { position: fixed; top: 0; left: 0; width: 40px; height: 20px; }
    </style></head><body>
        <div id="card">Hello</div>
        <div id="scroller"><div style="height:300px">Tall</div></div>
        <div id="sticky">Bar</div>
    </body></html>"#;
    let frame_id = match renderer
        .open_url(1, "https://a.example/paint-layers", Some(html), Vec::new())
        .expect("open")
    {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("unexpected reply: {other:?}"),
    };
    let card_slot = renderer
        .frames
        .get(&frame_id)
        .expect("frame")
        .dom
        .iter_slots()
        .find(|s| s.attr("id") == Some("card"))
        .expect("card slot")
        .slot_index;

    let paint_resp = renderer
        .inspect(&InspectRequest {
            node_id: Some(u64::from(card_slot)),
            ..InspectRequest::new(frame_id, InspectStage::Paint)
        })
        .expect("inspect paint");
    let InspectPayload::Paint(ops) = paint_resp.payload else {
        panic!("expected Paint payload");
    };
    let kinds: Vec<&str> = ops.iter().map(|op| op.kind.as_str()).collect();
    for expected in [
        "transform",
        "opacity-group",
        "box-shadow",
        "background",
        "border",
        "text",
    ] {
        assert!(
            kinds.contains(&expected),
            "missing paint op {expected} in {kinds:?}"
        );
    }

    let layers_resp = renderer
        .inspect(&InspectRequest::new(frame_id, InspectStage::Layers))
        .expect("inspect layers");
    let InspectPayload::Layers(layers) = layers_resp.payload else {
        panic!("expected Layers payload");
    };
    assert!(
        layers.len() >= 4,
        "expected root + promoted card/scroller/sticky layers, got {layers:?}"
    );
    assert_eq!(layers[0].layer_id, 0);
    assert_eq!(layers[0].parent_id, None);
    assert!(layers[1..].iter().all(|l| l.parent_id == Some(0)));

    let fonts_resp = renderer
        .inspect(&InspectRequest::new(frame_id, InspectStage::Fonts))
        .expect("inspect fonts");
    let InspectPayload::Fonts(fonts) = fonts_resp.payload else {
        panic!("expected Fonts payload");
    };
    assert!(
        fonts.fallback_chain.iter().any(|f| f == "CustomBrand"),
        "expected declared font family in fallback chain, got {:?}",
        fonts.fallback_chain
    );
    assert!(
        fonts.fallback_chain.iter().any(|f| f == "Georgia"),
        "expected Georgia in fallback chain, got {:?}",
        fonts.fallback_chain
    );
    assert_eq!(
        renderer
            .frames
            .get(&frame_id)
            .expect("frame")
            .pipeline
            .timings
            .raster_allocs,
        0
    );
}

#[test]
fn inspect_measures_real_raster_alloc_counter_with_positive_control() {
    let mut renderer = CoreRenderer::new();
    let frame_id = open_fixture(&mut renderer);
    let before_inspect = browsr_engine_paint::raster_alloc_count();

    for stage in [
        InspectStage::Dom,
        InspectStage::Styles,
        InspectStage::Cascade,
        InspectStage::Layout,
        InspectStage::Fragments,
        InspectStage::Paint,
        InspectStage::Layers,
        InspectStage::Fonts,
        InspectStage::Accessibility,
        InspectStage::Invalidation,
        InspectStage::Performance,
    ] {
        let resp = renderer
            .inspect(&InspectRequest::new(frame_id, stage))
            .expect("inspect stage");
        if let InspectPayload::Performance(perf) = resp.payload {
            assert_eq!(perf.raster_allocs, 0);
        }
    }
    assert_eq!(
        browsr_engine_paint::raster_alloc_count(),
        before_inspect,
        "inspect must perform zero real Pixmap allocations"
    );

    let capture = renderer.capture(frame_id, 320, 240).expect("real capture");
    assert!(matches!(capture, RendererToHost::CaptureFrame { .. }));
    assert!(
        browsr_engine_paint::raster_alloc_count() > before_inspect,
        "real capture must increment raster_alloc_count()"
    );
}

#[test]
fn inspect_paint_matches_rastr_display_list_zero_raster() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><head><style>
        body { margin: 0; }
        #card {
            width: 120px;
            height: 60px;
            background: linear-gradient(90deg, #ff0000, #0000ff);
            box-shadow: 3px 3px 6px rgba(0, 0, 0, 0.5);
            opacity: 0.75;
        }
    </style></head><body><div id="card">ok</div></body></html>"#;
    let frame_id = match renderer
        .open_url(1, "https://a.example/rastr-plan", Some(html), Vec::new())
        .expect("open")
    {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("unexpected reply: {other:?}"),
    };
    let before = browsr_engine_paint::raster_alloc_count();
    let _ = renderer
        .inspect(&InspectRequest::new(frame_id, InspectStage::Paint))
        .expect("inspect paint");
    let frame = renderer.frames.get(&frame_id).expect("frame");
    let list = browsr_engine_paint::build_rastr_display_list(&frame.layout, &frame.styles);
    assert_eq!(browsr_engine_paint::raster_alloc_count(), before);
    use browsr_engine_paint::rastr::{DisplayOp, Paint};
    assert!(
        list.ops
            .iter()
            .any(|op| matches!(op, DisplayOp::PushLayer { .. }))
    );
    assert!(
        list.ops
            .iter()
            .any(|op| matches!(op, DisplayOp::DrawShadow { .. }))
    );
    assert!(list.ops.iter().any(|op| matches!(
        op,
        DisplayOp::FillRect {
            paint: Paint::LinearGradient { .. },
            ..
        } | DisplayOp::FillRoundedRect {
            paint: Paint::LinearGradient { .. },
            ..
        }
    )));
}
