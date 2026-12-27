//! End-to-end verification of `layout-basics.html` (all 64 layout & CSS cases).

use crate::dom::parse_html_chunked;
use crate::js::{JsLimits, execute_document_scripts};

const LAYOUT_BASICS_HTML: &str = include_str!("layout_basics_fixture.html");
const LAYOUT_COMBINED_HTML: &str = include_str!("layout_combined_fixture.html");

#[test]
fn layout_basics_all_64_cases_pass() {
    let mut dom = parse_html_chunked(LAYOUT_BASICS_HTML);
    let limits = JsLimits {
        max_created_elements: 65_536,
        ..JsLimits::default()
    };
    let _outcome = execute_document_scripts(&mut dom, limits).expect("execute layout-basics.html");

    let text_by_id = |id: &str| -> String {
        dom.iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .map(|s| dom.text_content(s.slot_index))
            .unwrap_or_default()
    };

    let rn = text_by_id("rn");
    let log = text_by_id("log");
    assert_eq!(
        rn.trim(),
        "0",
        "layout-basics.html failures ({rn} wrong):\n{log}"
    );
}

#[test]
fn layout_combined_all_58_cases_pass() {
    let mut dom = parse_html_chunked(LAYOUT_COMBINED_HTML);
    let limits = JsLimits {
        max_created_elements: 65_536,
        ..JsLimits::default()
    };
    let mut realm = crate::js::FrameJsRealm::new(1);
    if let (Ok(regular), Ok(bold)) = (
        std::fs::read("/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf"),
        std::fs::read("/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf"),
    ) {
        let mut ff = crate::font_face::FontFaceRegistry::new();
        for (weight, bytes) in [(400u16, regular), (700u16, bold)] {
            ff.register(crate::font_face::FontFaceRule {
                family: "Arial".to_owned(),
                sources: Vec::new(),
                weight_min: weight,
                weight_max: weight,
                italic: false,
                stretch_min: 100.0,
                stretch_max: 100.0,
                unicode_ranges: Vec::new(),
                load_state: crate::font_face::FontFaceLoadState::Loaded,
                bytes: Some(bytes),
                font_id: Some(crate::fonts::FontId::next()),
            });
        }
        realm.set_layout_resources(crate::js::LayoutResources {
            images: None,
            font_faces: Some(std::sync::Arc::new(ff)),
            resource_epoch: 1,
        });
    }
    let fetch_cache = crate::js::http_cache::FetchCacheStore::default();
    let _outcome = realm
        .eval_document_scripts(&mut dom, limits, None, None, None, &fetch_cache)
        .expect("execute layout-combined.html");

    let text_by_id = |id: &str| -> String {
        dom.iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .map(|s| dom.text_content(s.slot_index))
            .unwrap_or_default()
    };

    let rn = text_by_id("rn");
    let log = text_by_id("log");
    assert_eq!(
        rn.trim(),
        "0",
        "layout-combined.html failures ({rn} wrong):\n{log}"
    );
}

#[test]
fn display_block_replaced_iframes_stack_vertically() {
    let html = r#"<!doctype html><body style="margin:0"><div style="width:200px;height:40px"></div><iframe id="a" style="display:block;border:0;width:200px;height:60px"></iframe><iframe id="b" style="display:block;border:0;width:200px;height:60px"></iframe><iframe id="c" style="display:block;border:0;width:200px;height:60px"></iframe></body>"#;
    let dom = parse_html_chunked(html);
    let styles = crate::css::compute_styles(&dom);
    let viewport = crate::layout::Viewport {
        width: 1280.0,
        height: 720.0,
        scroll_x: 0.0,
        scroll_y: 0.0,
    };
    let layout = crate::layout::compute_layout(&dom, &styles, viewport);
    let bounds_of = |id: &str| {
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("iframe slot")
            .slot_index;
        layout.bounds(slot).expect("iframe bounds")
    };
    assert_eq!(bounds_of("a"), [0.0, 40.0, 200.0, 60.0]);
    assert_eq!(bounds_of("b"), [0.0, 100.0, 200.0, 60.0]);
    assert_eq!(bounds_of("c"), [0.0, 160.0, 200.0, 60.0]);
}
