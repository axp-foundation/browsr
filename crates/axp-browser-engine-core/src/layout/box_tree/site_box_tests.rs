//! Regression tests for systemic site-box layout fixes.

use crate::css::{InteractionState, MediaEnv, StyleMap, recompute_styles_incremental};
use crate::dom::{SlabDom, parse_html_chunked};
use crate::layout::Viewport;

fn compute_styles(dom: &SlabDom) -> StyleMap {
    let mut styles = StyleMap::new();
    let _ = recompute_styles_incremental(
        dom,
        &mut styles,
        &[],
        true,
        &MediaEnv::default(),
        &[],
        &InteractionState::default(),
    );
    styles
}

fn slot_by_id(dom: &SlabDom, id: &str) -> u32 {
    dom.iter_slots()
        .find(|s| s.attr("id") == Some(id))
        .expect("element with id")
        .slot_index
}

fn default_vp() -> Viewport {
    Viewport {
        width: 1280.0,
        height: 720.0,
        scroll_x: 0.0,
        scroll_y: 0.0,
    }
}

#[test]
fn flex_child_pct_height_indefinite_does_not_use_viewport_height() {
    let html = r#"<!doctype html><html><head><style>
      body { margin: 0; }
      .indef { display: flex; align-items: center; }
      .def { display: flex; align-items: flex-start; height: 200px; }
      .pct { height: 100%; width: 100px; }
      .fixed { height: 40px; width: 100px; }
    </style></head><body>
      <div class="indef">
        <a id="logo" class="pct"><span style="display:block;height:38px;"></span></a>
        <div class="fixed"></div>
      </div>
      <div class="def">
        <div id="stretch" class="pct"></div>
      </div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let layout = crate::layout::compute_layout(&dom, &styles, default_vp());
    let logo = layout.get(slot_by_id(&dom, "logo")).expect("logo");
    assert!(
        logo.bounds.height <= 45.0,
        "height:100% inside indefinite flex container must not resolve to viewport 720px, got {}",
        logo.bounds.height
    );
    let stretch = layout.get(slot_by_id(&dom, "stretch")).expect("stretch");
    assert!(
        (stretch.bounds.height - 200.0).abs() <= 1.0,
        "height:100% inside definite 200px flex container must resolve to 200px, got {}",
        stretch.bounds.height
    );
}

#[test]
fn display_block_svg_emits_child_shapes_and_cross_svg_use() {
    let html = r##"<!doctype html><html><head><style>
      body { margin: 0; }
      svg { display: block; }
    </style></head><body>
      <svg style="display:none"><defs><symbol id="icon-star"><rect x="2" y="3" width="10" height="12"/></symbol></defs></svg>
      <svg id="s1" width="24" height="24" viewBox="0 0 24 24">
        <path id="p1" d="M 1 2 L 10 2 L 10 12 Z"/>
        <circle id="c1" cx="12" cy="12" r="5"/>
      </svg>
      <svg id="s2" width="20" height="20">
        <use id="u1" href="#icon-star"/>
      </svg>
    </body></html>"##;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let layout = crate::layout::compute_layout(&dom, &styles, default_vp());
    let p1 = layout
        .get(slot_by_id(&dom, "p1"))
        .expect("svg path inside display:block svg");
    assert!((p1.bounds.width - 9.0).abs() <= 0.5 && (p1.bounds.height - 10.0).abs() <= 0.5);
    let c1 = layout
        .get(slot_by_id(&dom, "c1"))
        .expect("svg circle inside display:block svg");
    assert!((c1.bounds.width - 10.0).abs() <= 0.5 && (c1.bounds.height - 10.0).abs() <= 0.5);
    let u1 = layout
        .get(slot_by_id(&dom, "u1"))
        .expect("svg use referencing cross-svg symbol");
    assert!((u1.bounds.width - 10.0).abs() <= 0.5 && (u1.bounds.height - 12.0).abs() <= 0.5);
}

#[test]
fn out_of_flow_survives_flex_grid_items_and_positioned_ancestors() {
    let html = r#"<!doctype html><html><head><style>
      body { margin: 0; display: flex; flex-direction: column; }
      #panel { position: fixed; top: 0; left: 0; width: 300px; height: 720px; }
      #flex-abs { position: absolute; top: 10px; right: 20px; width: 50px; height: 30px; }
      .grid { display: grid; width: 400px; position: relative; }
      #grid-abs { position: absolute; top: 5px; left: 15px; width: 40px; height: 20px; }
      .item { position: relative; width: 200px; height: 60px; }
      #item-abs { position: absolute; top: 4px; left: 8px; width: 18px; height: 18px; }
      #nested-fixed { position: fixed; bottom: 0; right: 0; width: 80px; height: 25px; }
      #inline-abs { position: absolute; top: 2px; left: 2px; width: 1px; height: 1px; }
    </style></head><body>
      <div id="panel"></div>
      <div id="flex-abs"></div>
      <div class="grid">
        <div id="grid-abs"></div>
        <div class="item">
          <span id="item-abs"><div id="nested-fixed"></div></span>
        </div>
      </div>
      <p>Hello <span id="inline-abs"></span> world</p>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let layout = crate::layout::compute_layout(&dom, &styles, default_vp());
    let panel = layout
        .get(slot_by_id(&dom, "panel"))
        .expect("fixed child of flex body");
    assert_eq!(
        (
            panel.bounds.x,
            panel.bounds.y,
            panel.bounds.width,
            panel.bounds.height
        ),
        (0.0, 0.0, 300.0, 720.0)
    );
    let flex_abs = layout
        .get(slot_by_id(&dom, "flex-abs"))
        .expect("abs child of flex body");
    assert!((flex_abs.bounds.width - 50.0).abs() <= 0.5);
    let grid_abs = layout
        .get(slot_by_id(&dom, "grid-abs"))
        .expect("abs child of grid container");
    assert!((grid_abs.bounds.width - 40.0).abs() <= 0.5);
    let item_abs = layout
        .get(slot_by_id(&dom, "item-abs"))
        .expect("abs descendant inside grid item");
    assert!(
        (item_abs.bounds.width - 18.0).abs() <= 0.5 && (item_abs.bounds.height - 18.0).abs() <= 0.5
    );
    let nested_fixed = layout
        .get(slot_by_id(&dom, "nested-fixed"))
        .expect("fixed inside abs inside grid item");
    assert!(
        (nested_fixed.bounds.y - 695.0).abs() <= 0.5
            && (nested_fixed.bounds.width - 80.0).abs() <= 0.5
    );
    let inline_abs = layout
        .get(slot_by_id(&dom, "inline-abs"))
        .expect("abs span inside inline FC");
    assert!(
        (inline_abs.bounds.width - 1.0).abs() <= 0.5
            && (inline_abs.bounds.height - 1.0).abs() <= 0.5
    );
}

#[test]
fn float_space_translates_across_non_bfc_block_boundaries() {
    let html = r#"<!doctype html><html><head><style>
      body { margin: 0; }
      .banner { width: 800px; height: 100px; }
      .banner-btn { float: left; width: 120px; height: 40px; }
      .row { width: 800px; }
      .col { float: left; width: 200px; height: 50px; }
    </style></head><body>
      <div class="banner">
        <div id="b1" class="banner-btn"></div>
      </div>
      <main>
        <div class="row">
          <div id="c1" class="col"></div>
          <div id="c2" class="col"></div>
        </div>
      </main>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let layout = crate::layout::compute_layout(&dom, &styles, default_vp());
    let c1 = layout.get(slot_by_id(&dom, "c1")).expect("c1");
    let c2 = layout.get(slot_by_id(&dom, "c2")).expect("c2");
    assert!(
        (c1.bounds.y - 100.0).abs() <= 1.0,
        "float in second non-BFC block should sit at y=100, got {}",
        c1.bounds.y
    );
    assert!(
        (c1.bounds.x - 0.0).abs() <= 1.0,
        "earlier banner float must not shift later row float horizontally, got {}",
        c1.bounds.x
    );
    assert!(
        (c2.bounds.x - 200.0).abs() <= 1.0 && (c2.bounds.y - 100.0).abs() <= 1.0,
        "second column float should sit beside c1 at (200, 100), got ({}, {})",
        c2.bounds.x,
        c2.bounds.y
    );
}

#[test]
fn empty_sized_inline_block_and_abs_spans_inside_flex_are_laid_out() {
    let html = r#"<!doctype html><html><head><style>
      body { margin: 0; }
      .row { display: flex; }
      #ib { display: inline-block; width: 18px; height: 18px; }
      #sr { position: absolute; width: 1px; height: 1px; }
    </style></head><body>
      <div class="row">
        <span id="ib"></span>
        <span id="sr"></span>
      </div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let layout = crate::layout::compute_layout(&dom, &styles, default_vp());
    let ib = layout
        .get(slot_by_id(&dom, "ib"))
        .expect("empty 18x18 inline-block span");
    assert!((ib.bounds.width - 18.0).abs() <= 0.5 && (ib.bounds.height - 18.0).abs() <= 0.5);
    let sr = layout
        .get(slot_by_id(&dom, "sr"))
        .expect("empty 1x1 absolute span");
    assert!((sr.bounds.width - 1.0).abs() <= 0.5 && (sr.bounds.height - 1.0).abs() <= 0.5);
}

#[test]
fn flex_1_overrides_width_50_percent_under_wrap() {
    let html = r#"<!doctype html><html><head><style>
      body { margin: 0; }
      .row { display: flex; flex-wrap: wrap; width: 1280px; }
      .column { flex: 1; padding: 20px; border: 1px solid #fff; width: 50%; }
    </style></head><body>
      <div class="row">
        <div id="c1" class="column">Left</div>
        <div id="c2" class="column">Right</div>
      </div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let layout = crate::layout::compute_layout(&dom, &styles, default_vp());
    let c1 = layout.get(slot_by_id(&dom, "c1")).expect("c1");
    let c2 = layout.get(slot_by_id(&dom, "c2")).expect("c2");
    assert!(
        (c1.bounds.y - c2.bounds.y).abs() <= 1.0,
        "flex:1 items must stay on one row: c1.y={} c2.y={}",
        c1.bounds.y,
        c2.bounds.y
    );
    assert!(
        (c1.bounds.width - 640.0).abs() <= 1.0 && (c2.bounds.width - 640.0).abs() <= 1.0,
        "flex:1 items must each be 640px wide: c1.w={} c2.w={}",
        c1.bounds.width,
        c2.bounds.width
    );
}

#[test]
fn float_calc_100_pct_minus_18em_and_18em_stay_side_by_side() {
    let html = r#"<!doctype html><html><head><style>
      body { margin: 0; font-size: 14.4px; }
      .wrap { width: 1280px; }
      #left { float: left; width: calc(100% - 18em); height: 200px; }
      #right { float: right; width: 18em; height: 200px; }
    </style></head><body>
      <div class="wrap">
        <div id="left"></div>
        <div id="right"></div>
      </div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let layout = crate::layout::compute_layout(&dom, &styles, default_vp());
    let left = layout.get(slot_by_id(&dom, "left")).expect("left");
    let right = layout.get(slot_by_id(&dom, "right")).expect("right");
    assert!(
        (left.bounds.y - right.bounds.y).abs() <= 1.0,
        "sub-pixel float pair must stay on same y line: left.y={} right.y={} (left.w={} right.w={})",
        left.bounds.y,
        right.bounds.y,
        left.bounds.width,
        right.bounds.width
    );
}

#[test]
fn table_tr_explicit_height_and_empty_cell_height() {
    let html = r#"<!doctype html><html><head><style>
      body { margin: 0; }
      table { border-collapse: collapse; width: 200px; }
    </style></head><body>
      <table>
        <tr id="spacer" style="height:10px"></tr>
        <tr id="row2" height="10"><td id="empty_td"></td></tr>
      </table>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let layout = crate::layout::compute_layout(&dom, &styles, default_vp());
    let spacer = layout.get(slot_by_id(&dom, "spacer")).expect("spacer tr");
    assert!(
        (spacer.bounds.height - 10.0).abs() <= 0.5,
        "empty <tr style='height:10px'> must have height 10, got {}",
        spacer.bounds.height
    );
    let empty_td = layout.get(slot_by_id(&dom, "empty_td")).expect("empty td");
    assert!(
        (empty_td.bounds.height - 10.0).abs() <= 0.5,
        "empty <td> in 10px row must inherit height 10, got {}",
        empty_td.bounds.height
    );
}

#[test]
fn block_child_inside_inline_anchor_emits_box() {
    let html = r##"<!doctype html><html><head><style>
      body { margin: 0; }
    </style></head><body>
      <a href="#"><div id="card" style="width:200px;height:100px">Card</div></a>
    </body></html>"##;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let layout = crate::layout::compute_layout(&dom, &styles, default_vp());
    let card = layout
        .get(slot_by_id(&dom, "card"))
        .expect("block div inside inline anchor must emit a layout box");
    assert!(
        (card.bounds.width - 200.0).abs() <= 0.5 && (card.bounds.height - 100.0).abs() <= 0.5,
        "expected 200x100 card, got {}x{}",
        card.bounds.width,
        card.bounds.height
    );
}
