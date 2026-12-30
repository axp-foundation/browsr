//! Integration tests combining `browsr-engine-layout` with `raster` and `js`.

#![cfg(test)]

use crate::css::compute_styles;
use crate::dom::parse_html_chunked;
use crate::layout::{HitTestOutcome, LayoutTree, Viewport, compute_layout};
use crate::raster::{PaintContext, render_layout_rgba, render_rgba_with_resources};
use crate::{FrameJsRealm, JsLimits};

fn slot_by_id(dom: &crate::dom::SlabDom, id: &str) -> u32 {
    (0..dom.len() as u32)
        .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some(id))
        .unwrap_or_else(|| panic!("missing #{id}"))
}

fn layout_html(html: &str) -> (crate::dom::SlabDom, LayoutTree) {
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let layout = compute_layout(&dom, &styles, Viewport::default());
    (dom, layout)
}

fn count_red_pixels(rgba: &[u8]) -> usize {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[0] > 200 && px[1] < 50 && px[2] < 50 && px[3] > 200)
        .count()
}

fn render_and_hit(html: &str, x: u32, y: u32) -> ([u8; 4], HitTestOutcome, u32, u32) {
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let vp = Viewport {
        width: 320.0,
        height: 120.0,
        scroll_x: 0.0,
        scroll_y: 0.0,
    };
    let layout = compute_layout(&dom, &styles, vp);
    let rendered =
        render_rgba_with_resources(&dom, &layout, &styles, &PaintContext::default(), 320, 120)
            .expect("render");
    let idx = ((y * rendered.width + x) * 4) as usize;
    let px = [
        rendered.rgba[idx],
        rendered.rgba[idx + 1],
        rendered.rgba[idx + 2],
        rendered.rgba[idx + 3],
    ];
    let hit = layout.hit_test_point(x as f32, y as f32);
    let y_slot = (0..dom.len() as u32)
        .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("under"))
        .unwrap_or(0);
    let c_slot = slot_by_id(&dom, "over");
    (px, hit, y_slot, c_slot)
}

#[test]
fn closed_details_keeps_child_layout_box_without_expanding_or_painting() {
    let html = r#"<!doctype html><html><body style="margin:0">
        <details id="d">
            <summary id="s" style="height:32px;margin:0;padding:0">Toggle</summary>
            <ol id="c" style="margin:0;padding:0;height:120px;background:rgb(255,0,0)">
                <li id="item" style="height:40px">Entry</li>
            </ol>
        </details>
    </body></html>"#;
    let (dom, layout) = layout_html(html);
    let d_box = layout.get(slot_by_id(&dom, "d")).unwrap();
    let s_box = layout.get(slot_by_id(&dom, "s")).unwrap();
    let c_box = layout.get(slot_by_id(&dom, "c")).unwrap();
    let item_box = layout.get(slot_by_id(&dom, "item")).unwrap();

    assert!((s_box.bounds.height - 32.0).abs() < 0.1);
    assert!((d_box.bounds.height - 32.0).abs() < 0.1);
    assert!(d_box.visible);
    assert!(s_box.visible);

    assert!((c_box.bounds.y - (s_box.bounds.y + s_box.bounds.height)).abs() < 0.1);
    assert!((c_box.bounds.height - 120.0).abs() < 0.1);
    assert!(!c_box.visible);
    assert!(!item_box.visible);

    let (_w, _h, rgba) = render_layout_rgba(&layout, 400, 300);
    assert_eq!(count_red_pixels(&rgba), 0);
}

#[test]
fn open_details_includes_child_height_and_paints_content() {
    let html = r#"<!doctype html><html><body style="margin:0">
        <details id="d" open>
            <summary id="s" style="height:32px;margin:0;padding:0">Toggle</summary>
            <ol id="c" style="margin:0;padding:0;height:120px;background:rgb(255,0,0)">
                <li id="item" style="height:40px">Entry</li>
            </ol>
        </details>
    </body></html>"#;
    let (dom, layout) = layout_html(html);
    let d_box = layout.get(slot_by_id(&dom, "d")).unwrap();
    let c_box = layout.get(slot_by_id(&dom, "c")).unwrap();
    let item_box = layout.get(slot_by_id(&dom, "item")).unwrap();

    assert!((d_box.bounds.height - 152.0).abs() < 0.1);
    assert!(d_box.visible);
    assert!(c_box.visible);
    assert!(item_box.visible);

    let (_w, _h, rgba) = render_layout_rgba(&layout, 400, 300);
    assert!(count_red_pixels(&rgba) > 100);
}

#[test]
fn abspos_before_relative_paints_and_hits_relative_on_top() {
    let html = r#"<!doctype html><style>body{margin:0}
        .y{background:#fdd;position:absolute;top:0;left:0;width:300px;height:100px}
        .c{background:#0a0;width:200px;height:50px;position:relative}</style>
        <body><div id="under" class="y"></div><div id="over" class="c">text</div></body>"#;
    let (px, hit, _, c_slot) = render_and_hit(html, 150, 10);
    assert_eq!(px, [0x00, 0xAA, 0x00, 0xFF], "expected green at (150,10)");
    assert_eq!(hit, HitTestOutcome::Hit { slot_index: c_slot });
}

#[test]
fn abspos_before_relative_in_flex_container_paints_green_on_top() {
    let html = r#"<!doctype html><style>body{margin:0}
        .f{display:flex;position:relative}
        .y{background:#fdd;position:absolute;top:0;left:0;width:300px;height:100px}
        .c{background:#0a0;width:200px;height:50px;position:relative}</style>
        <body><div class="f"><div id="under" class="y"></div><div id="over" class="c">text</div></div></body>"#;
    let (px, hit, _, c_slot) = render_and_hit(html, 150, 10);
    assert_eq!(px, [0x00, 0xAA, 0x00, 0xFF]);
    assert_eq!(hit, HitTestOutcome::Hit { slot_index: c_slot });
}

#[test]
fn abspos_before_relative_with_z_index_zero_paints_green_on_top() {
    let html = r#"<!doctype html><style>body{margin:0}
        .y{background:#fdd;position:absolute;top:0;left:0;width:300px;height:100px}
        .c{background:#0a0;width:200px;height:50px;position:relative;z-index:0}</style>
        <body><div id="under" class="y"></div><div id="over" class="c">text</div></body>"#;
    let (px, hit, _, c_slot) = render_and_hit(html, 150, 10);
    assert_eq!(px, [0x00, 0xAA, 0x00, 0xFF]);
    assert_eq!(hit, HitTestOutcome::Hit { slot_index: c_slot });
}

#[test]
fn nested_stacking_context_traps_child_z_index_999_below_sibling_z_index_2() {
    let html = r#"<!doctype html><style>body{margin:0}
        .p1{position:absolute;top:0;left:0;width:100px;height:100px;z-index:1;background:#f00}
        .kid{position:absolute;top:0;left:0;width:100px;height:100px;z-index:999;background:#00f}
        .p2{position:absolute;top:0;left:0;width:100px;height:100px;z-index:2;background:#0a0}</style>
        <body><div class="p1"><div id="under" class="kid"></div></div><div id="over" class="p2"></div></body>"#;
    let (px, hit, _, c_slot) = render_and_hit(html, 50, 50);
    assert_eq!(
        px,
        [0x00, 0xAA, 0x00, 0xFF],
        "z-index:2 sibling must paint above z-index:999 child inside z-index:1 parent"
    );
    assert_eq!(hit, HitTestOutcome::Hit { slot_index: c_slot });
}

#[test]
fn wrapped_inline_produces_per_line_client_rects_and_union_bcr() {
    crate::engine::dom_hooks::ensure_dom_hooks();
    let mut dom = parse_html_chunked(
        r#"<!doctype html><body style="margin:0;font-size:10px;line-height:12px">
            <div style="width:45px"><span id="m">word1 word2 word3 word4</span></div>
        </body>"#,
    );
    let mut realm = FrameJsRealm::new(1);
    let cache = crate::js::FetchCacheMap::default();
    let out = realm
        .eval_script(
            &mut dom,
            r#"
            var el = document.getElementById("m");
            var rs = el.getClientRects();
            var b = el.getBoundingClientRect();
            var minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
            for (var i = 0; i < rs.length; i++) {
                minX = Math.min(minX, rs[i].x);
                minY = Math.min(minY, rs[i].y);
                maxX = Math.max(maxX, rs[i].x + rs[i].width);
                maxY = Math.max(maxY, rs[i].y + rs[i].height);
            }
            console.log([
                rs.length >= 2,
                Math.abs(b.x - minX) < 0.5,
                Math.abs(b.y - minY) < 0.5,
                Math.abs(b.width - (maxX - minX)) < 0.5,
                Math.abs(b.height - (maxY - minY)) < 0.5
            ].join("|"));
            "#,
            JsLimits::default(),
            Some("http://127.0.0.1:8080/index.html"),
            None,
            &cache,
        )
        .expect("eval wrapped inline");
    assert_eq!(out.console_logs, vec!["true|true|true|true|true"]);
}

#[test]
fn png_data_url_reports_natural_dimensions_via_layout_hook() {
    crate::engine::dom_hooks::ensure_dom_hooks();
    let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAMgAAACWAQMAAAChElVaAAAABGdBTUEAALGPC/xhBQAAACBjSFJNAAB6JgAAgIQAAPoAAACA6AAAdTAAAOpgAAA6mAAAF3CculE8AAAABlBMVEUAgAD///8UPy9PAAAAAWJLR0QB/wIt3gAAAAd0SU1FB+MBDwkdA1Cz/EMAAAAbSURBVEjH7cGBAAAAAMOg+VPf4ARVAQAAAM8ADzwAAeM8wQsAAAAldEVYdGRhdGU6Y3JlYXRlADIwMTktMDEtMTVUMTc6Mjk6MDMtMDg6MDCYDy9IAAAAJXRFWHRkYXRlOm1vZGlmeQAyMDE5LTAxLTE1VDE3OjI5OjAzLTA4OjAw6VKX9AAAAABJRU5ErkJggg==";
    let html = format!(r#"<!doctype html><body style="margin:0"><img id="p" src="{png}"></body>"#);
    let (dom, layout) = layout_html(&html);
    let img_box = layout.get(slot_by_id(&dom, "p")).expect("img layout box");
    assert_eq!(
        (img_box.bounds.width, img_box.bounds.height),
        (200.0, 150.0)
    );
}
