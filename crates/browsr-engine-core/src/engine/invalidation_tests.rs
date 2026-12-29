//! Tests for unified `FrameState` pipeline state and incremental invalidation.

#![cfg(test)]

use browsr_ipc::{HostToRenderer, RendererToHost, WireInputEvent};

use crate::css::StyleDamage;
use crate::engine::CoreRenderer;
use crate::engine::input_scroll::{ScrollStep, scroll_page};

fn open(renderer: &mut CoreRenderer, html: &str) -> u64 {
    match renderer
        .open_url(1, "https://a.example/invalidation", Some(html), Vec::new())
        .expect("open page")
    {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("unexpected reply: {other:?}"),
    }
}

fn hover_at(renderer: &mut CoreRenderer, frame_id: u64, x: u32, y: u32) {
    let _ = renderer.handle_command_sync(HostToRenderer::InputEvent {
        frame_id,
        event: WireInputEvent::PointerMove { x, y },
    });
}

#[test]
fn scroll_does_not_trigger_layout() {
    let mut renderer = CoreRenderer::new();
    let page = open(
        &mut renderer,
        r#"<!doctype html><body style="margin:0"><div style="height:3000px"></div></body>"#,
    );
    renderer
        .refresh_frame_layout_with_resources(page)
        .expect("initial layout");
    let before_runs = renderer
        .frames
        .get(&page)
        .expect("frame")
        .pipeline
        .timings
        .layout_runs;
    let moved = {
        let frame = renderer.frames.get_mut(&page).expect("frame");
        scroll_page(frame, ScrollStep::Pixels(0.0, 200.0))
    };
    assert!(moved, "expected page scroll to move");
    let frame = renderer.frames.get(&page).expect("frame");
    assert!((frame.viewport.scroll_y - 200.0).abs() < 0.01);
    assert!(!frame.layout_dirty, "scroll must not set layout_dirty");
    assert_eq!(frame.pipeline.timings.layout_runs, before_runs);
    assert!(
        frame
            .pipeline
            .invalidation_log
            .iter()
            .any(|e| e.trigger == "scroll" && e.damage == StyleDamage::None)
    );
}

#[test]
fn paint_only_hover_skips_layout() {
    let mut renderer = CoreRenderer::new();
    let page = open(
        &mut renderer,
        r#"<!doctype html><head><style>
            #target { width: 200px; height: 100px; color: black; background-color: white; }
            #target:hover { color: red; background-color: yellow; }
        </style></head><body style="margin:0"><div id="target">Hover</div></body>"#,
    );
    renderer
        .refresh_frame_layout_with_resources(page)
        .expect("initial layout");
    let before_runs = renderer
        .frames
        .get(&page)
        .expect("frame")
        .pipeline
        .timings
        .layout_runs;

    hover_at(&mut renderer, page, 50, 50);

    let frame = renderer.frames.get(&page).expect("frame");
    assert_eq!(
        frame.pipeline.timings.layout_runs, before_runs,
        "paint-only hover must not trigger layout"
    );
    assert!(
        frame
            .pipeline
            .invalidation_log
            .iter()
            .any(|e| e.trigger == "hover" && e.damage == StyleDamage::PaintOnly),
        "expected PaintOnly hover invalidation record: {:?}",
        frame.pipeline.invalidation_log
    );
}

#[test]
fn layout_hover_triggers_layout() {
    let mut renderer = CoreRenderer::new();
    let page = open(
        &mut renderer,
        r#"<!doctype html><head><style>
            #target { width: 200px; height: 100px; }
            #target:hover { width: 320px; }
        </style></head><body style="margin:0"><div id="target">Hover</div></body>"#,
    );
    renderer
        .refresh_frame_layout_with_resources(page)
        .expect("initial layout");
    let before_runs = renderer
        .frames
        .get(&page)
        .expect("frame")
        .pipeline
        .timings
        .layout_runs;

    hover_at(&mut renderer, page, 50, 50);

    let frame = renderer.frames.get(&page).expect("frame");
    assert!(
        frame.pipeline.timings.layout_runs > before_runs,
        "layout-affecting hover must trigger layout"
    );
    assert!(
        frame
            .pipeline
            .invalidation_log
            .iter()
            .any(|e| e.trigger == "hover" && e.damage == StyleDamage::Layout),
        "expected Layout hover invalidation record: {:?}",
        frame.pipeline.invalidation_log
    );
}

#[test]
fn non_visual_observe_never_rasterizes() {
    let mut renderer = CoreRenderer::new();
    let page = open(
        &mut renderer,
        r#"<!doctype html><body><button>Click</button></body>"#,
    );
    let reply = renderer.observe(page, None, 64).expect("observe");
    assert!(matches!(reply, RendererToHost::Observation(_)));
    let frame = renderer.frames.get(&page).expect("frame");
    assert_eq!(frame.pipeline.timings.raster_allocs, 0);
}
