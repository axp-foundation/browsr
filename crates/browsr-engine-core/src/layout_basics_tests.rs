//! End-to-end verification of `layout-basics.html` (all 64 layout & CSS cases).

#![cfg(test)]

use crate::dom::parse_html_chunked;
use crate::js::{JsLimits, execute_document_scripts};

const LAYOUT_BASICS_HTML: &str = include_str!("layout_basics_fixture.html");
const LAYOUT_COMBINED_HTML: &str = include_str!("layout_combined_fixture.html");

#[test]
fn layout_basics_all_64_cases_pass() {
    crate::engine::dom_hooks::ensure_dom_hooks();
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
    crate::engine::dom_hooks::ensure_dom_hooks();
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

const T_HTML_REGRESSION_FIXTURE: &str = r#"<!DOCTYPE html><html><head><style>body{margin:0;font:16px/1.4 sans-serif}code{font-family:monospace;font-size:14px}.fig{float:right;clear:right}.f2{display:table}
</style></head><body>
<div id=a1>The <code>Document</code> object</div>
<div id=a2 style="line-height:normal">The <code>Document</code> object</div>
<div id=a3 style="line-height:24px">x <code style="font-size:20px">Doc</code></div>
<div id=a4><input style="height:30px;box-sizing:border-box;padding:0;border:1px solid"></div>
<div id=a5 style="font-size:14px;line-height:21px"><input style="display:inline-block;height:40px;box-sizing:border-box"></div>
<div id=a6><img style="width:100px;height:100px" src="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7"></div>
<div id=a7><button style="height:30px">B</button></div>
<div id=a8 style="line-height:0">x<img style="width:50px;height:50px" src="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7"></div>
<div id=a9>x<span style="display:inline-block;height:20px;width:20px;vertical-align:middle"></span></div>
<figure id=b1 class=fig style="display:table;margin:0"><a><img id=b1i width=250 height=170 style="max-width:100%;height:auto" src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='250' height='170'/%3E"></a><figcaption id=b1c style="display:table-caption;caption-side:bottom">A web browser on a MacBook displaying the Wikipedia web page</figcaption></figure>
<div style="clear:both"></div>
<div style="display:flex;width:900px"><div id=c1 style="flex-shrink:0;flex-basis:auto;width:calc(100% - 296px)">main</div><div id=c2 style="width:296px;flex-shrink:0">About</div></div>
<div style="display:grid;grid-template-columns:minmax(0,calc(100% - 320px)) 0 auto;width:900px"><div id=d1 style="grid-column:1">main</div><div id=d2 style="grid-column:2/span 2">About</div></div>
<style>.dr{position:fixed;right:0;top:0;width:85%;max-width:432px;height:100%;transform:translateX(100%);transition:transform .1s}</style>
<aside id=e1 class=dr>one<div id=e2 class=dr>two</div></aside>
<style>#ck:not(:checked)~.sb{transform:translateX(-300px)}.sb{position:fixed;left:0;top:300px;width:300px;height:50px;transition:transform .3s}#ck2:not(:checked)~.sb2{transform:translateX(-300px)}.sb2{position:fixed;left:0;top:360px;width:300px;height:50px;transition:transform .3s}</style>
<input type=checkbox id=ck checked style="display:none"><script>ck.checked=false</script><script>ck.checked=true</script><nav id=f1 class=sb>nav</nav>
<input type=checkbox id=ck2 style="display:none"><nav id=f2 class=sb2>nav</nav><script>ck2.checked=true</script>
<script>onload=()=>{let o=[];for(const e of document.querySelectorAll('[id]')){const r=e.getBoundingClientRect();o.push(e.id+' '+[r.x,r.width,r.height].map(v=>v.toFixed(1)).join(' '))}const p=document.createElement('pre');p.id='out';p.textContent=o.join('\n');document.body.append(p)}</script></body></html>"#;

fn assert_near(id: &str, axis: &str, got: f32, expected: f32, tol: f32) {
    assert!(
        (got - expected).abs() <= tol,
        "{id}.{axis}: expected {expected} ± {tol}, got {got}"
    );
}

#[test]
fn t_html_chrome_layout_regressions() {
    crate::engine::dom_hooks::ensure_dom_hooks();
    let mut dom = parse_html_chunked(T_HTML_REGRESSION_FIXTURE);
    let _outcome = execute_document_scripts(&mut dom, JsLimits::default())
        .expect("execute t.html regression fixture");

    let out = dom
        .iter_slots()
        .find(|s| s.attr("id") == Some("out"))
        .map(|s| dom.text_content(s.slot_index))
        .expect("#out pre element populated by onload");

    let rects: std::collections::HashMap<&str, [f32; 3]> = out
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let mut parts = line.split_whitespace();
            let id = parts.next().expect("row id");
            let x: f32 = parts.next().expect("row x").parse().expect("parse x");
            let w: f32 = parts.next().expect("row w").parse().expect("parse w");
            let h: f32 = parts.next().expect("row h").parse().expect("parse h");
            (id, [x, w, h])
        })
        .collect();

    let get = |id: &str| {
        *rects
            .get(id)
            .unwrap_or_else(|| panic!("missing {id} in:\n{out}"))
    };

    // Inline metrics and replaced/form heights (1280x720 viewport).
    let a1 = get("a1");
    assert_near("a1", "h", a1[2], 22.4, 0.5);
    let a2 = get("a2");
    assert_near("a2", "h", a2[2], 18.0, 0.5);
    let a3 = get("a3");
    assert!(
        (24.0..=26.0).contains(&a3[2]),
        "a3.h: expected 24.0..=26.0, got {}",
        a3[2]
    );
    assert_near("a4", "h", get("a4")[2], 30.0, 0.1);
    assert_near("a5", "h", get("a5")[2], 40.0, 0.1);
    let a6 = get("a6");
    assert!(
        (105.6..=106.5).contains(&a6[2]),
        "a6.h: expected 105.7..=106.4, got {}",
        a6[2]
    );
    assert_near("a7", "h", get("a7")[2], 30.0, 0.1);
    assert_near("a8", "h", get("a8")[2], 50.0, 0.1);
    assert_near("a9", "h", get("a9")[2], 22.4, 0.5);

    // Floated display:table figure with intrinsic SVG image and bottom caption.
    let b1 = get("b1");
    assert_near("b1", "w", b1[1], 250.0, 0.5);
    let b1i = get("b1i");
    assert_near("b1i", "w", b1i[1], 250.0, 0.5);
    assert_near("b1i", "h", b1i[2], 170.0, 0.5);
    let b1c = get("b1c");
    assert_near("b1c", "w", b1c[1], 250.0, 0.5);
    assert_near("b1c", "h", b1c[2], 44.8, 0.5);

    // Flex and grid calc(100% - ...) sizing in a 900px container.
    let c1 = get("c1");
    assert_near("c1", "w", c1[1], 604.0, 0.5);
    assert_near("c1", "h", c1[2], 22.4, 0.5);
    let c2 = get("c2");
    assert_near("c2", "w", c2[1], 296.0, 0.5);
    assert_near("c2", "h", c2[2], 22.4, 0.5);
    let d1 = get("d1");
    assert_near("d1", "w", d1[1], 580.0, 0.5);
    assert_near("d1", "h", d1[2], 22.4, 0.5);
    let d2 = get("d2");
    assert_near("d2", "w", d2[1], 320.0, 0.5);
    assert_near("d2", "h", d2[2], 22.4, 0.5);

    // Fixed drawers with translateX(100%) and nested transform containing block.
    assert_near("e1", "x", get("e1")[0], 1280.0, 0.5);
    assert_near("e2", "x", get("e2")[0], 1712.0, 0.5);

    // Checkbox-driven :not(:checked) sibling rules reset after script updates.
    let f1 = get("f1");
    assert_near("f1", "x", f1[0], 0.0, 0.1);
    assert_near("f1", "w", f1[1], 300.0, 0.1);
    assert_near("f1", "h", f1[2], 50.0, 0.1);
    let f2 = get("f2");
    assert_near("f2", "x", f2[0], 0.0, 0.1);
    assert_near("f2", "w", f2[1], 300.0, 0.1);
    assert_near("f2", "h", f2[2], 50.0, 0.1);
}
