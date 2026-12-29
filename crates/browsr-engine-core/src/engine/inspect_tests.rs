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
