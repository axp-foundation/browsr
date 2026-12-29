//! Comprehensive tests for the unified box tree, BFC, and IFC.

use crate::css::{ComputedStyle, ContentItem, ContentValue, PseudoElementKind, compute_styles};
use crate::dom::{SlabDom, parse_html_chunked};
use crate::layout::Viewport;

use super::{
    BoxKind, ConstraintSpace, FloatSpace, PseudoKind, PseudoStyleMap, build_box_tree,
    build_box_tree_with_pseudos, fragment_to_layout_tree, layout_box_tree,
};

fn slot_by_id(dom: &SlabDom, id: &str) -> u32 {
    (0..dom.len() as u32)
        .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some(id))
        .unwrap_or_else(|| panic!("missing element #{id}"))
}

fn layout_html(
    html: &str,
) -> (
    SlabDom,
    crate::css::StyleMap,
    super::BoxTree,
    crate::layout::LayoutTree,
) {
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
    (dom, styles, tree, layout)
}

#[test]
fn skips_none_hidden_details_noscript_template_script_style_head() {
    let html = r#"<!doctype html><html><head><title>T</title><style>.x{color:red}</style></head>
    <body>
      <div id="gone" style="display:none">no</div>
      <div id="hid" hidden>no</div>
      <details id="det"><summary id="sum">S</summary><div id="det-body">hidden</div></details>
      <noscript id="ns"><div id="ns-in">no</div></noscript>
      <template id="tpl"><div id="tpl-in">no</div></template>
      <script id="sc">var x=1;</script>
      <div id="ok">yes</div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let tree = build_box_tree(&dom, &styles);

    assert!(tree.box_for_slot(slot_by_id(&dom, "gone")).is_none());
    assert!(tree.box_for_slot(slot_by_id(&dom, "hid")).is_none());
    assert!(tree.box_for_slot(slot_by_id(&dom, "det")).is_some());
    assert!(tree.box_for_slot(slot_by_id(&dom, "sum")).is_some());
    assert!(tree.box_for_slot(slot_by_id(&dom, "det-body")).is_some());
    assert!(tree.box_for_slot(slot_by_id(&dom, "ns")).is_none());
    assert!(tree.box_for_slot(slot_by_id(&dom, "tpl")).is_none());
    assert!(tree.box_for_slot(slot_by_id(&dom, "sc")).is_none());
    assert!(tree.box_for_slot(slot_by_id(&dom, "ok")).is_some());
}

#[test]
fn display_contents_flattens_children_into_parent() {
    let html = r#"<!doctype html><html><body>
      <div id="p"><div id="c" style="display:contents"><div id="a">A</div><div id="b">B</div></div></div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let tree = build_box_tree(&dom, &styles);

    let p = tree
        .box_for_slot(slot_by_id(&dom, "p"))
        .expect("parent box");
    assert!(tree.box_for_slot(slot_by_id(&dom, "c")).is_none());
    let a = tree.box_for_slot(slot_by_id(&dom, "a")).expect("a box");
    let b = tree.box_for_slot(slot_by_id(&dom, "b")).expect("b box");
    assert_eq!(tree.children(p), &[a, b]);
}

#[test]
fn anonymous_block_wraps_inline_adjacent_to_block() {
    let html = r#"<!doctype html><html><body>
      <div id="p">hello<div id="blk">world</div>tail</div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let tree = build_box_tree(&dom, &styles);

    let p = tree.box_for_slot(slot_by_id(&dom, "p")).expect("p");
    let kids = tree.children(p);
    assert_eq!(kids.len(), 3);
    assert_eq!(
        tree.get(kids[0]).map(|n| n.kind),
        Some(BoxKind::AnonymousBlock)
    );
    assert_eq!(tree.get(kids[1]).map(|n| n.kind), Some(BoxKind::Block));
    assert_eq!(
        tree.get(kids[2]).map(|n| n.kind),
        Some(BoxKind::AnonymousBlock)
    );
}

#[test]
fn anonymous_table_wraps_orphaned_table_parts() {
    use crate::dom::NodeKind;
    let mut dom = SlabDom::new();
    let doc = dom.document_slot();
    let wrap = dom.alloc_slot(
        NodeKind::Element {
            tag: "div".to_owned(),
        },
        vec![("id".to_owned(), "wrap".to_owned())],
    );
    let row = dom.alloc_slot(
        NodeKind::Element {
            tag: "tr".to_owned(),
        },
        vec![("id".to_owned(), "row".to_owned())],
    );
    let cell = dom.alloc_slot(
        NodeKind::Element {
            tag: "td".to_owned(),
        },
        vec![("id".to_owned(), "cell".to_owned())],
    );
    dom.append_child(doc, wrap);
    dom.append_child(wrap, row);
    dom.append_child(row, cell);

    let styles = compute_styles(&dom);
    let tree = build_box_tree(&dom, &styles);

    let wrap_box = tree.box_for_slot(wrap).expect("wrap");
    let kids = tree.children(wrap_box);
    assert_eq!(kids.len(), 1);
    let anon_table = tree.get(kids[0]).expect("anon table");
    assert_eq!(anon_table.kind, BoxKind::Table);
    assert!(anon_table.dom_slot.is_none());
}

#[test]
fn generates_before_after_and_marker_boxes() {
    let html = r#"<!doctype html><html><body>
      <ul style="margin:0"><li id="item">hello</li></ul>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let item_slot = slot_by_id(&dom, "item");

    let mut pseudos = PseudoStyleMap::new();
    pseudos.insert(
        (item_slot, PseudoElementKind::Before),
        ComputedStyle {
            display: crate::css::Display::Inline,
            content: ContentValue::Items(vec![ContentItem::String("[".to_owned())]),
            ..ComputedStyle::default()
        },
    );
    pseudos.insert(
        (item_slot, PseudoElementKind::After),
        ComputedStyle {
            display: crate::css::Display::Inline,
            content: ContentValue::Items(vec![ContentItem::String("]".to_owned())]),
            ..ComputedStyle::default()
        },
    );

    let tree = build_box_tree_with_pseudos(&dom, &styles, Some(&pseudos));
    let item_box = tree.box_for_slot(item_slot).expect("li box");
    let kids: Vec<_> = tree
        .children(item_box)
        .iter()
        .filter_map(|&cid| tree.get(cid))
        .collect();
    assert!(kids.iter().any(|n| n.pseudo == Some(PseudoKind::Before)));
    assert!(kids.iter().any(|n| n.pseudo == Some(PseudoKind::Marker)));
    assert!(kids.iter().any(|n| n.pseudo == Some(PseudoKind::After)));
}

#[test]
fn margin_collapse_and_bfc_containment() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div id="c" style="overflow:hidden;width:400px">
        <p id="p1" style="margin:10px 0;height:10px"></p>
        <p id="p2" style="margin:20px 0;height:10px"></p>
      </div>
    </body></html>"#;
    let (dom, _, _, layout) = layout_html(html);
    let p1 = layout.get(slot_by_id(&dom, "p1")).expect("p1");
    let p2 = layout.get(slot_by_id(&dom, "p2")).expect("p2");
    assert!(
        (p1.bounds.y - 10.0).abs() <= 1.0,
        "p1.y = {} h = {}",
        p1.bounds.y,
        p1.bounds.height
    );
    assert!(
        (p2.bounds.y - 40.0).abs() <= 1.0,
        "p2.y = {} p1={:?} p2={:?}",
        p2.bounds.y,
        p1.bounds,
        p2.bounds
    );
}

#[test]
fn margin_auto_centering_and_right_align() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div style="width:400px">
        <div id="center" style="width:100px;height:10px;margin:0 auto"></div>
        <div id="right" style="width:100px;height:10px;margin-left:auto"></div>
        <div id="max" style="max-width:100px;height:10px;margin-inline:auto"></div>
      </div>
    </body></html>"#;
    let (dom, _, _, layout) = layout_html(html);
    let center = layout.get(slot_by_id(&dom, "center")).expect("center");
    let right = layout.get(slot_by_id(&dom, "right")).expect("right");
    let max = layout.get(slot_by_id(&dom, "max")).expect("max");
    assert!(
        (center.bounds.x - 150.0).abs() <= 1.0,
        "center.x = {}",
        center.bounds.x
    );
    assert!(
        (right.bounds.x - 300.0).abs() <= 1.0,
        "right.x = {}",
        right.bounds.x
    );
    assert!(
        (max.bounds.x - 150.0).abs() <= 1.0,
        "max.x = {}",
        max.bounds.x
    );
    assert!(
        (max.bounds.width - 100.0).abs() <= 1.0,
        "max.w = {}",
        max.bounds.width
    );
}

#[test]
fn float_left_right_clear_and_flow_root_contains_floats() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div id="c" style="width:400px;display:flow-root">
        <div id="f1" style="float:left;width:100px;height:20px"></div>
        <div id="f2" style="float:right;width:50px;height:30px"></div>
        <div id="clr" style="clear:both;height:5px"></div>
      </div>
    </body></html>"#;
    let (dom, _, _, layout) = layout_html(html);
    let c = layout.get(slot_by_id(&dom, "c")).expect("c");
    let f1 = layout.get(slot_by_id(&dom, "f1")).expect("f1");
    let f2 = layout.get(slot_by_id(&dom, "f2")).expect("f2");
    let clr = layout.get(slot_by_id(&dom, "clr")).expect("clr");

    assert!((f1.bounds.x - 0.0).abs() <= 1.0);
    assert!((f2.bounds.x - 350.0).abs() <= 1.0);
    assert!((f2.bounds.y - 0.0).abs() <= 1.0);
    assert!(
        (clr.bounds.y - 30.0).abs() <= 1.0,
        "clr.y = {} f1={:?} f2={:?}",
        clr.bounds.y,
        f1.bounds,
        f2.bounds
    );
    assert!(
        (c.bounds.height - 35.0).abs() <= 1.0,
        "c.h = {}",
        c.bounds.height
    );
}

#[test]
fn overflow_hidden_contains_float_and_box_sizing_border_box() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div id="m" style="overflow:hidden"><div style="float:left;width:10px;height:30px"></div></div>
      <div id="bb" style="box-sizing:border-box;width:100px;padding:10px;border:5px solid #000"></div>
    </body></html>"#;
    let (dom, _, _, layout) = layout_html(html);
    let m = layout.get(slot_by_id(&dom, "m")).expect("m");
    let bb = layout.get(slot_by_id(&dom, "bb")).expect("bb");
    assert!(
        (m.bounds.height - 30.0).abs() <= 1.0,
        "m.h = {}",
        m.bounds.height
    );
    assert!(
        (bb.bounds.width - 100.0).abs() <= 1.0,
        "bb.w = {}",
        bb.bounds.width
    );
}

#[test]
fn math_min_clamp_and_fit_content_widths() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div style="width:400px">
        <div id="m" style="width:min(100%,250px)"></div>
        <div id="k" style="width:clamp(10px,50%,120px)"></div>
        <div id="fc" style="width:fit-content"><span style="display:inline-block;width:70px;height:10px"></span></div>
      </div>
    </body></html>"#;
    let (dom, _, _, layout) = layout_html(html);
    let m = layout.get(slot_by_id(&dom, "m")).expect("m");
    let k = layout.get(slot_by_id(&dom, "k")).expect("k");
    let fc = layout.get(slot_by_id(&dom, "fc")).expect("fc");
    assert!(
        (m.bounds.width - 250.0).abs() <= 1.0,
        "m.w = {}",
        m.bounds.width
    );
    assert!(
        (k.bounds.width - 120.0).abs() <= 1.0,
        "k.w = {}",
        k.bounds.width
    );
    assert!(
        (fc.bounds.width - 70.0).abs() <= 1.0,
        "fc.w = {}",
        fc.bounds.width
    );
}

#[test]
fn inline_text_align_center_right_and_inline_block_row_wrap() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div style="width:400px;text-align:center">
        <span id="cen" style="display:inline-block;width:100px;height:10px"></span>
      </div>
      <div style="width:400px;text-align:right">
        <span id="rgt" style="display:inline-block;width:100px;height:10px"></span>
      </div>
      <div style="width:120px;font-size:0">
        <div id="ib1" style="display:inline-block;width:50px;height:10px;vertical-align:top"></div><div id="ib2" style="display:inline-block;width:50px;height:10px;vertical-align:top"></div><div id="ib3" style="display:inline-block;width:50px;height:10px;vertical-align:top"></div>
      </div>
    </body></html>"#;
    let (dom, _, _, layout) = layout_html(html);
    let cen = layout.get(slot_by_id(&dom, "cen")).expect("cen");
    let rgt = layout.get(slot_by_id(&dom, "rgt")).expect("rgt");
    let ib1 = layout.get(slot_by_id(&dom, "ib1")).expect("ib1");
    let ib2 = layout.get(slot_by_id(&dom, "ib2")).expect("ib2");
    let ib3 = layout.get(slot_by_id(&dom, "ib3")).expect("ib3");

    assert!(
        (cen.bounds.x - 150.0).abs() <= 1.0,
        "cen.x = {}",
        cen.bounds.x
    );
    assert!(
        (rgt.bounds.x - 300.0).abs() <= 1.0,
        "rgt.x = {}",
        rgt.bounds.x
    );
    assert!((ib1.bounds.x - 0.0).abs() <= 1.0);
    assert!((ib2.bounds.x - 50.0).abs() <= 1.0);
    assert!((ib2.bounds.y - ib1.bounds.y).abs() <= 1.0);
    assert!((ib3.bounds.x - 0.0).abs() <= 1.0);
    assert!(
        ib3.bounds.y >= ib1.bounds.y + 10.0 - 0.1,
        "ib1={:?} ib2={:?} ib3={:?}",
        ib1.bounds,
        ib2.bounds,
        ib3.bounds
    );
}

#[test]
fn white_space_pre_and_nowrap_and_text_indent() {
    let html = "<!doctype html><html><body style=\"margin:0\">\
      <pre id=\"pre\" style=\"font:10px/10px monospace;margin:0;white-space:pre\">a\nb\nc</pre>\
      <div id=\"ind\" style=\"width:400px;text-indent:40px;font:10px/12px monospace\">hi</div>\
      <div id=\"nw\" style=\"width:20px;white-space:nowrap;font:10px/12px monospace\">one two three four</div>\
    </body></html>";
    let (dom, _, _, layout) = layout_html(html);
    let pre = layout.get(slot_by_id(&dom, "pre")).expect("pre");
    let ind = layout.get(slot_by_id(&dom, "ind")).expect("ind");
    let nw = layout.get(slot_by_id(&dom, "nw")).expect("nw");

    assert!(
        (pre.bounds.height - 30.0).abs() <= 1.0,
        "pre.h = {}",
        pre.bounds.height
    );
    assert!(!ind.inline_runs().is_empty());
    assert!(
        (ind.inline_runs()[0].x - 40.0).abs() <= 1.0,
        "ind.x = {}",
        ind.inline_runs()[0].x
    );
    assert!(
        (nw.bounds.height - 12.0).abs() <= 1.0,
        "nw.h = {}",
        nw.bounds.height
    );
}

#[test]
fn inline_vertical_align_and_lines_beside_float() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div style="width:400px;font:10px/40px monospace">
        <span id="va-top" style="display:inline-block;width:20px;height:10px;vertical-align:top"></span>
        <span id="va-mid" style="display:inline-block;width:20px;height:10px;vertical-align:middle"></span>
        <span id="va-bot" style="display:inline-block;width:20px;height:10px;vertical-align:bottom"></span>
      </div>
      <div id="fl-wrap" style="width:400px">
        <div id="fl" style="float:left;width:100px;height:20px"></div>
        <p id="p" style="margin:0;font:10px/12px monospace">beside</p>
      </div>
    </body></html>"#;
    let (dom, _, _, layout) = layout_html(html);
    let va_top = layout.get(slot_by_id(&dom, "va-top")).expect("top");
    let va_mid = layout.get(slot_by_id(&dom, "va-mid")).expect("mid");
    let va_bot = layout.get(slot_by_id(&dom, "va-bot")).expect("bot");
    assert!(va_top.bounds.y < va_mid.bounds.y);
    assert!(va_mid.bounds.y < va_bot.bounds.y);

    let p = layout.get(slot_by_id(&dom, "p")).expect("p");
    let fl = layout.get(slot_by_id(&dom, "fl")).expect("fl");
    assert!(!p.inline_runs().is_empty());
    assert!(
        (p.inline_runs()[0].x - 100.0).abs() <= 1.0,
        "text beside float x = {} fl={:?} p={:?}",
        p.inline_runs()[0].x,
        fl.bounds,
        p.bounds
    );
}

#[test]
fn float_space_places_and_clears_floats() {
    let mut fs = FloatSpace::new();
    let (x1, y1) = fs.place_float(super::FloatSide::Left, 0.0, 100.0, 20.0, 400.0);
    fs.push(super::FloatRect {
        x: x1,
        y: y1,
        width: 100.0,
        height: 20.0,
        side: super::FloatSide::Left,
    });
    let (x2, y2) = fs.place_float(super::FloatSide::Right, 0.0, 50.0, 30.0, 400.0);
    fs.push(super::FloatRect {
        x: x2,
        y: y2,
        width: 50.0,
        height: 30.0,
        side: super::FloatSide::Right,
    });
    assert_eq!((x1, y1), (0.0, 0.0));
    assert_eq!((x2, y2), (350.0, 0.0));
    assert_eq!(fs.band_edges(5.0, 10.0, 400.0), (100.0, 350.0));
    assert_eq!(fs.clear_y(crate::css::ClearMode::Left, 0.0, false), 20.0);
    assert_eq!(fs.clear_y(crate::css::ClearMode::Right, 0.0, false), 30.0);
    assert_eq!(fs.clear_y(crate::css::ClearMode::Both, 0.0, false), 30.0);
}

#[test]
fn deep_220_level_dom_builds_without_stack_overflow() {
    let mut html = String::from("<!doctype html><html><body style=\"margin:0\">");
    for _ in 0..220 {
        html.push_str("<div>");
    }
    html.push_str("<span id=\"leaf\">ok</span>");
    for _ in 0..220 {
        html.push_str("</div>");
    }
    html.push_str("</body></html>");

    let dom = parse_html_chunked(&html);
    let styles = crate::css::StyleMap::new();
    let tree = build_box_tree(&dom, &styles);
    assert!(tree.box_for_slot(slot_by_id(&dom, "leaf")).is_some());
    assert!(tree.len() > 220);
}

#[test]
fn layout_with_custom_font_resolver_uses_page_font_metrics() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let html = r#"<!doctype html><html><body style="margin:0;font-size:16px"><div id="t" style="float:left">Hello World</div></body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let vp = Viewport {
        width: 800.0,
        height: 600.0,
        scroll_x: 0.0,
        scroll_y: 0.0,
    };
    let calls = AtomicUsize::new(0);
    let font_bytes = crate::fonts::resolve_bundled_orlo_font(None, 700, false);
    let font_id = crate::fonts::FontId::bundled(0);
    let resolver = |_: &ComputedStyle, _: &str| {
        calls.fetch_add(1, Ordering::Relaxed);
        Some((font_id, font_bytes))
    };
    let layout = crate::layout::compute_layout_with_resources(
        &dom,
        &styles,
        vp,
        None,
        None,
        Some(&resolver),
    );
    assert!(
        calls.load(Ordering::Relaxed) > 0,
        "layout must invoke custom font resolver during text measurement"
    );
    let t_box = layout.get(slot_by_id(&dom, "t")).expect("t box");
    assert!(t_box.bounds.width > 0.0);
}

#[test]
fn pseudo_element_layout_cases_from_layout_combined() {
    let vp = Viewport {
        width: 800.0,
        height: 600.0,
        scroll_x: 0.0,
        scroll_y: 0.0,
    };
    let run = |html: &str| {
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = crate::layout::compute_layout(&dom, &styles, vp);
        (dom, layout)
    };

    // 1. ::before block takes room
    let html1 = r#"<!doctype html><html><head><style>
      body{margin:0;font:10px/12px Arial}
      #h .p::before{content:'';display:block;height:15px}
    </style></head><body><div id="h"><div id="m" class="p m">x</div></div></body></html>"#;
    let (dom1, l1) = run(html1);
    let m1 = l1.get(slot_by_id(&dom1, "m")).expect("m1");
    assert!(
        (m1.bounds.height - 27.0).abs() <= 1.0,
        "::before block h = {}, want 27",
        m1.bounds.height
    );

    // 2. ::before inline text pushes sibling right
    let html2 = r#"<!doctype html><html><head><style>
      body{margin:0;font:10px/12px Arial}
      #h .p::before{content:'abc'}
    </style></head><body><div id="h"><div style="width:400px"><span class="p"></span><b id="k" class="k">x</b></div></div></body></html>"#;
    let (dom2, l2) = run(html2);
    let k2 = l2.get(slot_by_id(&dom2, "k")).expect("k2");
    assert!(
        k2.bounds.x > 10.0,
        "::before inline text should push k right, got x = {}",
        k2.bounds.x
    );

    // 3. ::before inline-block icon takes 20x5px and pushes inline text right
    let html3 = r#"<!doctype html><html><head><style>
      body{margin:0;font:10px/12px Arial}
      #h .p::before{content:'';display:inline-block;width:20px;height:5px}
    </style></head><body><div id="h"><div style="width:400px"><span id="m" class="p m">x</span></div></div></body></html>"#;
    let (dom3, l3) = run(html3);
    let m_slot = slot_by_id(&dom3, "m");
    let pseudo3 = l3
        .boxes()
        .iter()
        .find(|b| b.is_pseudo && b.slot_index == m_slot)
        .expect("::before inline-block pseudo box");
    assert!(
        (pseudo3.bounds.width - 20.0).abs() <= 1.0 && (pseudo3.bounds.height - 5.0).abs() <= 1.0,
        "::before inline-block got {:?}, want 20x5",
        pseudo3.bounds
    );
    let m3 = l3.get(m_slot).expect("m3");
    assert!(
        m3.bounds.x.abs() <= 0.5 && m3.bounds.width >= 23.0,
        "::before inline-block + 'x' should give span x=0, w>=23, got {:?}",
        m3.bounds
    );
    let x_text = l3
        .boxes()
        .iter()
        .find(|b| b.is_text && b.parent_slot == Some(m_slot))
        .expect("'x' text box");
    assert!(
        x_text.bounds.x >= 19.5,
        "::before inline-block should push 'x' right to >=20, got x = {}",
        x_text.bounds.x
    );

    // 4. clearfix ::after expands parent past float
    let html4 = r#"<!doctype html><html><head><style>
      body{margin:0;font:10px/12px Arial}
      #h .p::after{content:'';display:table;clear:both}
    </style></head><body><div id="h"><div id="m" class="p m"><i style="float:left;width:5px;height:33px"></i></div></div></body></html>"#;
    let (dom4, l4) = run(html4);
    let m4 = l4.get(slot_by_id(&dom4, "m")).expect("m4");
    assert!(
        (m4.bounds.height - 33.0).abs() <= 1.0,
        "clearfix ::after h = {}, want 33",
        m4.bounds.height
    );

    // 5. flex: ::before is a flex item
    let html5 = r#"<!doctype html><html><head><style>
      body{margin:0;font:10px/12px Arial}
      #h .p{display:flex}
      #h .p::before{content:'';width:25px}
    </style></head><body><div id="h"><div class="p"><i id="k" class="k" style="width:5px;height:5px"></i></div></div></body></html>"#;
    let (dom5, l5) = run(html5);
    let k5 = l5.get(slot_by_id(&dom5, "k")).expect("k5");
    assert!(
        (k5.bounds.x - 25.0).abs() <= 1.0,
        "flex ::before item k.x = {}, want 25",
        k5.bounds.x
    );
}

#[test]
fn pseudo_element_content_evaluates_attr_and_counters() {
    let html = r#"<!doctype html><html><head><style>
      body{margin:0;font:10px/12px Arial;counter-reset:sec}
      .item{counter-increment:sec}
      .item::before{content:counter(sec) ". " attr(data-label)}
    </style></head><body>
      <div id="a" class="item" data-label="Alpha"></div>
      <div id="b" class="item" data-label="Beta"></div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let pseudos = crate::css::compute_pseudo_styles(
        &dom,
        &styles,
        &crate::css::MediaEnv::default(),
        &crate::css::InteractionState::default(),
    );
    let a = slot_by_id(&dom, "a");
    let b = slot_by_id(&dom, "b");
    let pa = pseudos
        .get(&(a, PseudoElementKind::Before))
        .expect("a::before");
    let pb = pseudos
        .get(&(b, PseudoElementKind::Before))
        .expect("b::before");
    assert_eq!(
        pa.content,
        ContentValue::Items(vec![ContentItem::String("1. Alpha".to_owned())])
    );
    assert_eq!(
        pb.content,
        ContentValue::Items(vec![ContentItem::String("2. Beta".to_owned())])
    );
}
