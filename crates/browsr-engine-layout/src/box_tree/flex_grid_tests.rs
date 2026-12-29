//! Unit tests for Flex and Grid formatting contexts directly on [`super::BoxTree`].

use crate::css::compute_styles;
use crate::dom::{SlabDom, parse_html_chunked};
use crate::layout::Viewport;

use super::{BoxKind, ConstraintSpace, build_box_tree, fragment_to_layout_tree, layout_box_tree};

fn slot_by_id(dom: &SlabDom, id: &str) -> u32 {
    (0..dom.len() as u32)
        .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some(id))
        .unwrap_or_else(|| panic!("missing element #{id}"))
}

fn layout_html(html: &str) -> (SlabDom, crate::layout::LayoutTree) {
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let tree = build_box_tree(&dom, &styles);
    let vp = Viewport {
        width: 800.0,
        height: 600.0,
        scroll_x: 0.0,
        scroll_y: 0.0,
    };
    let space = ConstraintSpace::from_viewport(vp);
    let placed = layout_box_tree(&tree, &styles, space).expect("root fragment");
    let layout = fragment_to_layout_tree(&tree, &placed, &dom, &styles, vp);
    (dom, layout)
}

#[test]
fn flex_row_justify_content_and_gap() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div id="sb" style="display:flex;width:400px;justify-content:space-between">
        <div id="a" style="width:50px;height:20px"></div>
        <div id="b" style="width:50px;height:20px"></div>
        <div id="c" style="width:50px;height:20px"></div>
      </div>
      <div id="ctr" style="display:flex;width:400px;justify-content:center;gap:20px">
        <div id="d" style="width:50px;height:20px"></div>
        <div id="e" style="width:50px;height:20px"></div>
      </div>
      <div id="end" style="display:flex;width:400px;justify-content:flex-end">
        <div id="f" style="width:80px;height:20px"></div>
      </div>
    </body></html>"#;
    let (dom, layout) = layout_html(html);

    let a = layout.get(slot_by_id(&dom, "a")).expect("a");
    let b = layout.get(slot_by_id(&dom, "b")).expect("b");
    let c = layout.get(slot_by_id(&dom, "c")).expect("c");
    assert!((a.bounds.x - 0.0).abs() <= 1.0);
    assert!((b.bounds.x - 175.0).abs() <= 1.0, "b.x = {}", b.bounds.x);
    assert!((c.bounds.x - 350.0).abs() <= 1.0, "c.x = {}", c.bounds.x);

    let d = layout.get(slot_by_id(&dom, "d")).expect("d");
    let e = layout.get(slot_by_id(&dom, "e")).expect("e");
    assert!((d.bounds.x - 140.0).abs() <= 1.0, "d.x = {}", d.bounds.x);
    assert!((e.bounds.x - 210.0).abs() <= 1.0, "e.x = {}", e.bounds.x);

    let f = layout.get(slot_by_id(&dom, "f")).expect("f");
    assert!((f.bounds.x - 320.0).abs() <= 1.0, "f.x = {}", f.bounds.x);
}

#[test]
fn flex_column_align_items_align_self_and_stretch() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div id="row" style="display:flex;width:300px;height:100px;align-items:center">
        <div id="c1" style="width:50px;height:20px"></div>
        <div id="c2" style="width:50px;align-self:stretch"></div>
        <div id="c3" style="width:50px;height:20px;align-self:flex-end"></div>
      </div>
      <div id="col" style="display:flex;flex-direction:column;width:200px;row-gap:10px;align-items:stretch">
        <div id="k1" style="height:25px"></div>
        <div id="k2" style="height:35px"></div>
      </div>
    </body></html>"#;
    let (dom, layout) = layout_html(html);

    let c1 = layout.get(slot_by_id(&dom, "c1")).expect("c1");
    let c2 = layout.get(slot_by_id(&dom, "c2")).expect("c2");
    let c3 = layout.get(slot_by_id(&dom, "c3")).expect("c3");
    assert!((c1.bounds.y - 40.0).abs() <= 1.0, "c1.y = {}", c1.bounds.y);
    assert!((c2.bounds.y - 0.0).abs() <= 1.0, "c2.y = {}", c2.bounds.y);
    assert!(
        (c2.bounds.height - 100.0).abs() <= 1.0,
        "c2.h = {}",
        c2.bounds.height
    );
    assert!((c3.bounds.y - 80.0).abs() <= 1.0, "c3.y = {}", c3.bounds.y);

    let k1 = layout.get(slot_by_id(&dom, "k1")).expect("k1");
    let k2 = layout.get(slot_by_id(&dom, "k2")).expect("k2");
    assert!((k1.bounds.width - 200.0).abs() <= 1.0);
    assert!((k2.bounds.width - 200.0).abs() <= 1.0);
    assert!((k2.bounds.y - (k1.bounds.y + 35.0)).abs() <= 1.0);
}

#[test]
fn flex_grow_order_and_wrap() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div style="display:flex;width:300px">
        <div id="g1" style="flex-grow:1;height:20px"></div>
        <div id="g2" style="flex-grow:2;height:20px"></div>
      </div>
      <div style="display:flex;width:300px">
        <div id="o1" style="order:2;width:50px;height:20px"></div>
        <div id="o2" style="order:1;width:50px;height:20px"></div>
        <div id="o3" style="order:0;width:50px;height:20px"></div>
      </div>
      <div style="display:flex;flex-wrap:wrap;width:200px;gap:10px">
        <div id="w1" style="width:90px;height:20px"></div>
        <div id="w2" style="width:90px;height:20px"></div>
        <div id="w3" style="width:90px;height:20px"></div>
      </div>
    </body></html>"#;
    let (dom, layout) = layout_html(html);

    let g1 = layout.get(slot_by_id(&dom, "g1")).expect("g1");
    let g2 = layout.get(slot_by_id(&dom, "g2")).expect("g2");
    assert!(
        (g1.bounds.width - 100.0).abs() <= 1.0,
        "g1.w = {}",
        g1.bounds.width
    );
    assert!(
        (g2.bounds.width - 200.0).abs() <= 1.0,
        "g2.w = {}",
        g2.bounds.width
    );

    let o1 = layout.get(slot_by_id(&dom, "o1")).expect("o1");
    let o2 = layout.get(slot_by_id(&dom, "o2")).expect("o2");
    let o3 = layout.get(slot_by_id(&dom, "o3")).expect("o3");
    assert!(o3.bounds.x < o2.bounds.x);
    assert!(o2.bounds.x < o1.bounds.x);

    let w1 = layout.get(slot_by_id(&dom, "w1")).expect("w1");
    let w2 = layout.get(slot_by_id(&dom, "w2")).expect("w2");
    let w3 = layout.get(slot_by_id(&dom, "w3")).expect("w3");
    assert!((w2.bounds.x - 100.0).abs() <= 1.0, "w2.x = {}", w2.bounds.x);
    assert!((w2.bounds.y - w1.bounds.y).abs() <= 1.0);
    assert!((w3.bounds.x - 0.0).abs() <= 1.0);
    assert!(
        (w3.bounds.y - (w1.bounds.y + 30.0)).abs() <= 1.0,
        "w3.y = {}",
        w3.bounds.y
    );
}

#[test]
fn grid_template_areas_and_named_items() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div id="g" style="display:grid;width:400px;grid-template-columns:100px 1fr;grid-template-rows:40px 80px;grid-template-areas:'hdr hdr' 'nav main';gap:10px">
        <div id="hdr" style="grid-area:hdr"></div>
        <div id="nav" style="grid-area:nav"></div>
        <div id="main" style="grid-area:main"></div>
      </div>
    </body></html>"#;
    let (dom, layout) = layout_html(html);

    let hdr = layout.get(slot_by_id(&dom, "hdr")).expect("hdr");
    let nav = layout.get(slot_by_id(&dom, "nav")).expect("nav");
    let main = layout.get(slot_by_id(&dom, "main")).expect("main");

    assert!((hdr.bounds.x - 0.0).abs() <= 1.0);
    assert!((hdr.bounds.y - 0.0).abs() <= 1.0);
    assert!(
        (hdr.bounds.width - 400.0).abs() <= 1.0,
        "hdr.w = {}",
        hdr.bounds.width
    );
    assert!((hdr.bounds.height - 40.0).abs() <= 1.0);

    assert!((nav.bounds.x - 0.0).abs() <= 1.0);
    assert!(
        (nav.bounds.y - 50.0).abs() <= 1.0,
        "nav.y = {}",
        nav.bounds.y
    );
    assert!((nav.bounds.width - 100.0).abs() <= 1.0);

    assert!(
        (main.bounds.x - 110.0).abs() <= 1.0,
        "main.x = {}",
        main.bounds.x
    );
    assert!((main.bounds.y - 50.0).abs() <= 1.0);
    assert!(
        (main.bounds.width - 290.0).abs() <= 1.0,
        "main.w = {}",
        main.bounds.width
    );
    assert!((main.bounds.height - 80.0).abs() <= 1.0);
}

#[test]
fn grid_auto_fill_and_auto_fit_with_minmax() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div id="af" style="display:grid;width:440px;grid-template-columns:repeat(auto-fill, minmax(100px, 1fr));column-gap:10px">
        <div id="af1" style="height:20px"></div>
        <div id="af2" style="height:20px"></div>
      </div>
      <div id="fit" style="display:grid;width:440px;grid-template-columns:repeat(auto-fit, minmax(100px, 1fr));column-gap:10px">
        <div id="fit1" style="height:20px"></div>
        <div id="fit2" style="height:20px"></div>
      </div>
    </body></html>"#;
    let (dom, layout) = layout_html(html);

    let af1 = layout.get(slot_by_id(&dom, "af1")).expect("af1");
    let af2 = layout.get(slot_by_id(&dom, "af2")).expect("af2");
    assert!(
        (af1.bounds.width - 102.5).abs() <= 1.5,
        "af1.w = {}",
        af1.bounds.width
    );
    assert!(
        (af2.bounds.x - (af1.bounds.width + 10.0)).abs() <= 1.5,
        "af2.x = {}",
        af2.bounds.x
    );

    let fit1 = layout.get(slot_by_id(&dom, "fit1")).expect("fit1");
    let fit2 = layout.get(slot_by_id(&dom, "fit2")).expect("fit2");
    assert!(
        (fit1.bounds.width - 215.0).abs() <= 1.5,
        "fit1.w = {}",
        fit1.bounds.width
    );
    assert!(
        (fit2.bounds.x - 225.0).abs() <= 1.5,
        "fit2.x = {}",
        fit2.bounds.x
    );
}

#[test]
fn grid_align_items_and_justify_items() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div style="display:grid;width:200px;grid-template-columns:100px 100px;grid-template-rows:80px;align-items:center;justify-items:center">
        <div id="gi1" style="width:40px;height:20px"></div>
        <div id="gi2" style="width:40px;height:20px;justify-self:end;align-self:end"></div>
      </div>
    </body></html>"#;
    let (dom, layout) = layout_html(html);

    let gi1 = layout.get(slot_by_id(&dom, "gi1")).expect("gi1");
    let gi2 = layout.get(slot_by_id(&dom, "gi2")).expect("gi2");
    assert!(
        (gi1.bounds.x - 30.0).abs() <= 1.0,
        "gi1.x = {}",
        gi1.bounds.x
    );
    assert!(
        (gi1.bounds.y - 30.0).abs() <= 1.0,
        "gi1.y = {}",
        gi1.bounds.y
    );
    assert!(
        (gi2.bounds.x - 160.0).abs() <= 1.0,
        "gi2.x = {}",
        gi2.bounds.x
    );
    assert!(
        (gi2.bounds.y - 60.0).abs() <= 1.0,
        "gi2.y = {}",
        gi2.bounds.y
    );
}

#[test]
fn nesting_flex_item_with_block_float_margin_auto_and_grid_with_inline_flex() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div id="flex-outer" style="display:flex;width:400px">
        <div id="flex-item" style="width:300px">
          <div id="centered" style="width:100px;height:20px;margin:0 auto"></div>
          <div id="fl-wrap" style="display:flow-root">
            <div id="fl" style="float:left;width:60px;height:40px"></div>
          </div>
        </div>
      </div>
      <div id="blk" style="width:400px">
        <div id="grid" style="display:grid;grid-template-columns:1fr;width:400px">
          <div id="line" style="font-size:0">
            <span id="ifl1" style="display:inline-flex;width:80px;height:30px">
              <span id="ifl-a" style="width:30px;height:10px"></span>
              <span id="ifl-b" style="width:30px;height:10px"></span>
            </span><span id="ig1" style="display:inline-grid;width:80px;height:30px;grid-template-columns:40px 40px">
              <span id="ig-a" style="height:10px"></span>
              <span id="ig-b" style="height:10px"></span>
            </span>
          </div>
        </div>
      </div>
    </body></html>"#;
    let (dom, layout) = layout_html(html);

    let centered = layout.get(slot_by_id(&dom, "centered")).expect("centered");
    let flex_item = layout
        .get(slot_by_id(&dom, "flex-item"))
        .expect("flex-item");
    let fl_wrap = layout.get(slot_by_id(&dom, "fl-wrap")).expect("fl-wrap");
    assert!(
        (centered.bounds.x - 100.0).abs() <= 1.0,
        "centered.x = {}",
        centered.bounds.x
    );
    assert!(
        (fl_wrap.bounds.height - 40.0).abs() <= 1.0,
        "fl_wrap.h = {}",
        fl_wrap.bounds.height
    );
    assert!(
        (flex_item.bounds.height - 60.0).abs() <= 1.0,
        "flex_item.h = {}",
        flex_item.bounds.height
    );

    let ifl1 = layout.get(slot_by_id(&dom, "ifl1")).expect("ifl1");
    let ifl_b = layout.get(slot_by_id(&dom, "ifl-b")).expect("ifl-b");
    let ig1 = layout.get(slot_by_id(&dom, "ig1")).expect("ig1");
    let ig_b = layout.get(slot_by_id(&dom, "ig-b")).expect("ig-b");

    assert!((ifl1.bounds.x - 0.0).abs() <= 1.0);
    assert!(
        (ifl_b.bounds.x - 30.0).abs() <= 1.0,
        "ifl_b.x = {}",
        ifl_b.bounds.x
    );
    assert!(
        (ig1.bounds.x - 80.0).abs() <= 1.0,
        "ig1.x = {}",
        ig1.bounds.x
    );
    assert!((ig1.bounds.y - ifl1.bounds.y).abs() <= 1.0);
    assert!(
        (ig_b.bounds.x - 120.0).abs() <= 1.0,
        "ig_b.x = {}",
        ig_b.bounds.x
    );

    let styles = compute_styles(&dom);
    let tree = build_box_tree(&dom, &styles);
    let ifl_box = tree
        .box_for_slot(slot_by_id(&dom, "ifl1"))
        .expect("ifl box");
    let ig_box = tree.box_for_slot(slot_by_id(&dom, "ig1")).expect("ig box");
    assert_eq!(tree.get(ifl_box).map(|n| n.kind), Some(BoxKind::InlineFlex));
    assert_eq!(tree.get(ig_box).map(|n| n.kind), Some(BoxKind::InlineGrid));
}

#[test]
fn flex_item_propagates_baseline() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div style="display:flex;width:300px;align-items:baseline">
        <div id="f1" style="font:10px/12px monospace">a</div>
        <div id="f2" style="font:20px/30px monospace">b</div>
      </div>
    </body></html>"#;
    let (dom, layout) = layout_html(html);
    let f1 = layout.get(slot_by_id(&dom, "f1")).expect("f1");
    let f2 = layout.get(slot_by_id(&dom, "f2")).expect("f2");
    assert!(
        f1.bounds.y > f2.bounds.y,
        "smaller text box should shift down to match larger baseline: f1={:?} f2={:?}",
        f1.bounds,
        f2.bounds
    );
}

#[test]
fn nested_flex_and_grid_12_levels_avoids_exponential_blowup() {
    let mut html = String::from(r#"<!doctype html><html><body style="margin:0">"#);
    for depth in 0..12 {
        if depth % 2 == 0 {
            html.push_str(
                r#"<div style="display:flex;flex-direction:row;align-items:stretch;gap:2px"><div style="flex:1">"#,
            );
        } else {
            html.push_str(
                r#"<div style="display:grid;grid-template-columns:1fr auto;gap:2px"><div>"#,
            );
        }
    }
    html.push_str(r#"<span id="leaf" style="display:block;width:40px;height:16px">ok</span>"#);
    for _ in 0..12 {
        html.push_str(r#"</div><div style="width:10px;height:10px"></div></div>"#);
    }
    html.push_str("</body></html>");

    let dom = parse_html_chunked(&html);
    let styles = compute_styles(&dom);
    let tree = build_box_tree(&dom, &styles);
    let vp = Viewport {
        width: 800.0,
        height: 600.0,
        scroll_x: 0.0,
        scroll_y: 0.0,
    };
    let space = ConstraintSpace::from_viewport(vp);

    // Other programs slow down single runs, so the fastest one counts.
    let elapsed = (0..5)
        .map(|_| {
            let start = std::time::Instant::now();
            let placed = layout_box_tree(&tree, &styles, space);
            assert!(placed.is_some());
            start.elapsed()
        })
        .min()
        .expect("runs");
    let placed = layout_box_tree(&tree, &styles, space).expect("root fragment");
    let layout = fragment_to_layout_tree(&tree, &placed, &dom, &styles, vp);
    let leaf = layout.get(slot_by_id(&dom, "leaf")).expect("leaf");
    assert!((leaf.bounds.width - 40.0).abs() <= 1.0);
    assert!((leaf.bounds.height - 16.0).abs() <= 1.0);
    assert!(
        elapsed.as_millis() < 20,
        "12-level nested flex+grid layout took {} ms (expected < 20 ms)",
        elapsed.as_millis()
    );
}

#[test]
fn inline_flex_button_centers_overflowing_nowrap_max_content_child() {
    let html = r#"<!doctype html><html><body style="margin:0;font-family:sans-serif">
      <div style="display:flex;justify-content:center;width:800px">
        <button id="btn" type="button" style="display:inline-flex;align-items:center;justify-content:center;white-space:nowrap;box-sizing:border-box;width:max-content;max-width:300px;height:60px;padding:20px 36px;border:1px solid #fff">
          <span id="txt" style="display:inline-block;line-height:1;width:max-content;font-size:22px"> Create with Google Flow </span>
        </button>
      </div>
    </body></html>"#;
    let (dom, layout) = layout_html(html);
    let btn = layout.get(slot_by_id(&dom, "btn")).expect("btn");
    let txt = layout.get(slot_by_id(&dom, "txt")).expect("txt");
    let btn_center = btn.bounds.x + btn.bounds.width * 0.5;
    let txt_center = txt.bounds.x + txt.bounds.width * 0.5;
    assert!(
        (btn.bounds.width - 300.0).abs() <= 1.0,
        "btn={:?} txt={:?}",
        btn.bounds,
        txt.bounds
    );
    assert!(
        txt.bounds.width > 235.0,
        "txt must not shrink below nowrap max-content width: btn={:?} txt={:?}",
        btn.bounds,
        txt.bounds
    );
    assert!(
        (txt_center - btn_center).abs() <= 1.5,
        "txt must be centered inside btn: btn={:?} txt={:?}",
        btn.bounds,
        txt.bounds
    );
}

#[test]
fn flex_button_wrappers_and_icon_buttons_keep_child_max_content_width() {
    let html = r#"<!doctype html><html><body style="margin:0;font-family:sans-serif">
      <div style="display:flex;flex-direction:column;align-items:center;width:1000px">
        <flow-button id="host" style="display:inline-block;width:max-content;max-width:100%">
          <button id="btn" type="button" style="display:inline-flex;align-items:center;justify-content:center;white-space:nowrap;box-sizing:border-box;width:max-content;max-width:300px;height:60px;padding:20px 36px;border:1px solid #fff">
            <span id="txt" style="display:inline-block;line-height:1;width:max-content;font-size:22px"> Create with Google Flow </span>
          </button>
        </flow-button>
      </div>
      <div style="display:flex;align-items:center;width:200px">
        <button id="more" type="button" style="display:flex;align-items:center;justify-content:center;padding:2px;border:none;box-sizing:border-box">
          <span style="display:inline-block;width:24px;height:24px"></span>
        </button>
      </div>
    </body></html>"#;
    let (dom, layout) = layout_html(html);
    let host = layout.get(slot_by_id(&dom, "host")).expect("host");
    let btn = layout.get(slot_by_id(&dom, "btn")).expect("btn");
    let more = layout.get(slot_by_id(&dom, "more")).expect("more");
    assert!(
        (host.bounds.width - 300.0).abs() <= 1.0,
        "host={:?} btn={:?}",
        host.bounds,
        btn.bounds
    );
    assert!(
        (host.bounds.x + host.bounds.width * 0.5 - 500.0).abs() <= 1.5,
        "host must be centered at x=500: host={:?}",
        host.bounds
    );
    assert!(
        (more.bounds.width - 28.0).abs() <= 1.0,
        "more-menu-button must wrap 24px icon + 2px*2 padding: more={:?}",
        more.bounds
    );
}

#[test]
fn repro_s15_usa_gov_banner_flex_item_width() {
    let html = r#"<!doctype html><html><head><style>
      .usa-banner__inner {
        margin-left: auto;
        margin-right: auto;
        max-width: 64rem;
        padding-left: 1rem;
        padding-right: 1rem;
        display: flex;
        flex-wrap: wrap;
        align-items: flex-start;
      }
      @media all and (min-width: 40em) {
        .usa-banner__inner { align-items: center; }
      }
      .grid-col-auto, .grid-col-fill {
        flex: 0 1 auto;
        width: auto;
        max-width: 100%;
      }
      .grid-col-fill {
        flex: 1 1 0%;
        min-width: 1px;
      }
      @media all and (min-width: 40em) {
        .tablet\:grid-col-auto {
          flex: 0 1 auto;
          width: auto;
          max-width: 100%;
        }
      }
      .usa-banner__header-text {
        margin: 0;
        font-size: 0.75rem;
        line-height: 1.1;
      }
      .usa-banner__button {
        padding: 0;
        font-size: 0.75rem;
      }
    </style></head><body style="margin:0">
      <div id="inner" class="usa-banner__inner">
        <div id="flag" class="grid-col-auto" style="width:16px;height:11px"></div>
        <div id="text-col" class="grid-col-fill tablet:grid-col-auto">
          <p id="p" class="usa-banner__header-text">An official website of the United States government</p>
        </div>
        <button id="btn" type="button" class="usa-banner__button">Here's how you know</button>
      </div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let tree = build_box_tree(&dom, &styles);
    let vp = Viewport {
        width: 1280.0,
        height: 800.0,
        scroll_x: 0.0,
        scroll_y: 0.0,
    };
    let space = ConstraintSpace::from_viewport(vp);
    let placed = layout_box_tree(&tree, &styles, space).expect("root fragment");
    let layout = fragment_to_layout_tree(&tree, &placed, &dom, &styles, vp);

    let text_col_slot = slot_by_id(&dom, "text-col");
    let text_col_style = styles.get(&text_col_slot).expect("text-col style");
    let text_col = layout.get(text_col_slot).expect("text-col layout");
    assert_eq!(text_col_style.flex_grow, 0.0);
    assert_eq!(text_col_style.flex_shrink, 1.0);
    assert!(
        text_col.bounds.width > 100.0,
        "S15 text-col collapsed to {}px (expected > 100px)",
        text_col.bounds.width
    );
}

#[test]
fn repro_s32_implicit_grid_column_does_not_expand_past_container() {
    let html = r#"<!doctype html><html><head><style>
      :root { --spacing: 0.25rem; --breakpoint-2xl: 96rem; }
      .outer { display: grid; grid-template-columns: 1fr; justify-content: center; --gutter-width: 2.5rem; }
      @media (width >= 48rem) { .outer { grid-template-columns: var(--gutter-width) minmax(0, var(--breakpoint-2xl)) var(--gutter-width); } }
      .inner-grid { display: grid; gap: 96px; padding-bottom: 96px; }
      .demo-grid { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); }
      .demo-span { grid-column: span 2 / span 2; padding: 8px; }
      .pre-wrap { display: flex; }
      pre { margin: 0; overflow: auto; white-space: pre; flex: 1 0 auto; max-width: none; }
      h1 { margin: 0; font-size: 96px; line-height: 1; padding-inline: 8px; }
    </style></head><body style="margin:0">
      <div id="outer" class="outer">
        <div></div>
        <div id="inner" class="inner-grid">
          <div id="wrap">
            <h1 id="title">Rapidly build modern websites without ever leaving your HTML.</h1>
            <div class="demo-grid">
              <div class="demo-span">
                <div class="pre-wrap">
                  <pre><code>&lt;div class="flex flex-col items-center p-7 rounded-2xl shadow-xl gap-6 md:flex-row md:gap-8 rounded-2xl text-2xl font-medium"&gt;very very very long unbreakable code line that exceeds 2000 pixels easily in monospace font rendering&lt;/div&gt;</code></pre>
                </div>
              </div>
              <div>side</div>
            </div>
          </div>
        </div>
        <div></div>
      </div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let tree = build_box_tree(&dom, &styles);
    let vp = Viewport {
        width: 1280.0,
        height: 800.0,
        scroll_x: 0.0,
        scroll_y: 0.0,
    };
    let space = ConstraintSpace::from_viewport(vp);
    let placed = layout_box_tree(&tree, &styles, space).expect("root fragment");
    let layout = fragment_to_layout_tree(&tree, &placed, &dom, &styles, vp);

    let wrap = layout.get(slot_by_id(&dom, "wrap")).expect("wrap");
    let title = layout.get(slot_by_id(&dom, "title")).expect("title");
    assert!(
        (wrap.bounds.width - 1200.0).abs() <= 2.0,
        "S32 wrap.w = {} (expected 1200px)",
        wrap.bounds.width
    );
    assert!(
        (title.bounds.width - 1200.0).abs() <= 2.0,
        "S32 title.w = {} (expected 1200px)",
        title.bounds.width
    );
    assert!(
        title.bounds.height > 150.0,
        "S32 title.h = {} (expected multi-line > 150px)",
        title.bounds.height
    );
}

#[test]
fn probe_flex_basis_013_canvas_cross_size() {
    let html = r#"<!doctype html><style>
        .c { display: inline-flex; width: 50px; height: 50px; }
        .col { flex-direction: column; }
        .i { min-width: 0; min-height: 0; }
        .c.row canvas { display: block; height: 100%; }
        .c.col canvas { display: block; width: 100%; }
    </style>
    <div class="c row"><div id="ri" class="i"><canvas id="rc" width="5" height="5"></canvas></div></div>
    <div class="c col"><div id="ci" class="i"><canvas id="cc" width="5" height="5"></canvas></div></div>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let tree = build_box_tree(&dom, &styles);
    let vp = Viewport {
        width: 800.0,
        height: 600.0,
        scroll_x: 0.0,
        scroll_y: 0.0,
    };
    let placed = layout_box_tree(&tree, &styles, ConstraintSpace::from_viewport(vp)).unwrap();
    let layout = fragment_to_layout_tree(&tree, &placed, &dom, &styles, vp);
    let ri = layout.get(slot_by_id(&dom, "ri")).unwrap().bounds;
    let ci = layout.get(slot_by_id(&dom, "ci")).unwrap().bounds;
    assert_eq!(ri.width.round(), 50.0);
    assert_eq!(ci.height.round(), 50.0);
}

#[test]
fn s24_flex_row_wrap_two_columns_stay_side_by_side() {
    let html = r#"<!doctype html><html><head><style>
      * { box-sizing: border-box; }
      body { margin: 0; }
      .row { display: flex; flex-direction: row; flex-wrap: wrap; width: 100%; }
      .column { display: flex; flex-direction: column; flex: 1; padding: 20px; border: 1px solid #fff; width: 50%; }
      .carousel { overflow: hidden; width: 100%; }
      .wide { max-width: 900px; width: 900px; height: 100px; }
    </style></head><body>
      <div class="row">
        <div id="col1" class="column">
          <div class="carousel"><div class="wide">left</div></div>
        </div>
        <div id="col2" class="column">
          <div class="carousel"><div class="wide">right</div></div>
        </div>
      </div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let tree = build_box_tree(&dom, &styles);
    let vp = Viewport {
        width: 1280.0,
        height: 800.0,
        scroll_x: 0.0,
        scroll_y: 0.0,
    };
    let space = ConstraintSpace::from_viewport(vp);
    let placed = layout_box_tree(&tree, &styles, space).expect("root fragment");
    let layout = fragment_to_layout_tree(&tree, &placed, &dom, &styles, vp);

    let col1 = layout.get(slot_by_id(&dom, "col1")).expect("col1");
    let col2 = layout.get(slot_by_id(&dom, "col2")).expect("col2");
    assert!(
        (col1.bounds.width - 640.0).abs() <= 2.0,
        "S24 col1.w = {} (expected 640px)",
        col1.bounds.width
    );
    assert!(
        (col2.bounds.width - 640.0).abs() <= 2.0,
        "S24 col2.w = {} (expected 640px)",
        col2.bounds.width
    );
    assert!(
        (col1.bounds.y - col2.bounds.y).abs() <= 1.0,
        "S24 columns stacked: col1.y={}, col2.y={}",
        col1.bounds.y,
        col2.bounds.y
    );
}

#[test]
fn s25_flex_basis_zero_pct_width_beside_fixed_sibling() {
    let html = r#"<!doctype html><html><head><style>
      * { box-sizing: border-box; }
      body { margin: 0; }
      .row { display: flex; flex-direction: row; width: 1280px; }
      .main { flex: 1 1 0; width: 100%; min-width: 1px; }
      .side { width: 328px; flex: 0 0 328px; }
      .wide { width: 1000px; height: 50px; }
    </style></head><body>
      <div class="row">
        <div id="main" class="main"><div class="wide">main</div></div>
        <div id="side" class="side">side</div>
      </div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let tree = build_box_tree(&dom, &styles);
    let vp = Viewport {
        width: 1280.0,
        height: 800.0,
        scroll_x: 0.0,
        scroll_y: 0.0,
    };
    let space = ConstraintSpace::from_viewport(vp);
    let placed = layout_box_tree(&tree, &styles, space).expect("root fragment");
    let layout = fragment_to_layout_tree(&tree, &placed, &dom, &styles, vp);

    let main = layout.get(slot_by_id(&dom, "main")).expect("main");
    let side = layout.get(slot_by_id(&dom, "side")).expect("side");
    assert!(
        (main.bounds.width - 952.0).abs() <= 2.0,
        "S25 main.w = {} (expected 952px)",
        main.bounds.width
    );
    assert!(
        (side.bounds.width - 328.0).abs() <= 2.0,
        "S25 side.w = {} (expected 328px)",
        side.bounds.width
    );
    assert!(
        (side.bounds.x - 952.0).abs() <= 2.0,
        "S25 side.x = {} (expected 952px)",
        side.bounds.x
    );
}
