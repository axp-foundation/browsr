//! Unit tests for per-formatting-context min-content and max-content intrinsic width sizing.

use crate::css::compute_styles;
use crate::dom::{SlabDom, parse_html_chunked};
use crate::layout::Viewport;

use super::{
    ConstraintSpace, FontContext, SizingMode, build_box_tree, fragment_to_layout_tree,
    intrinsic_sizing::measure_intrinsic_width, layout_box_tree, memo::LayoutMemo,
};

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

fn intrinsic_pair(html: &str, id: &str) -> (f32, f32) {
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let tree = build_box_tree(&dom, &styles);
    let box_id = tree.box_for_slot(slot_by_id(&dom, id)).expect("box id");
    let vp = Viewport {
        width: 800.0,
        height: 600.0,
        scroll_x: 0.0,
        scroll_y: 0.0,
    };
    let mut memo = LayoutMemo::new();
    let min_space = ConstraintSpace {
        sizing_mode: SizingMode::MinContent,
        ..ConstraintSpace::from_viewport(vp)
    };
    let max_space = ConstraintSpace {
        sizing_mode: SizingMode::MaxContent,
        ..ConstraintSpace::from_viewport(vp)
    };
    let min_w = measure_intrinsic_width(
        &tree,
        box_id,
        &styles,
        min_space,
        FontContext::default(),
        &mut memo,
    );
    let max_w = measure_intrinsic_width(
        &tree,
        box_id,
        &styles,
        max_space,
        FontContext::default(),
        &mut memo,
    );
    (min_w, max_w)
}

#[test]
fn centered_inline_text_never_inflates_intrinsic_width() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div id="fit-left" style="width:fit-content;text-align:left;font-size:16px">Centered label</div>
      <div id="fit-ctr" style="width:fit-content;text-align:center;font-size:16px">Centered label</div>
      <span id="ib-ctr" style="display:inline-block;text-align:center;font-size:16px">Centered label</span>
      <table style="border-spacing:0"><tr>
        <td id="td-ctr" style="padding:0;text-align:center;font-size:16px">Centered label</td>
      </tr></table>
    </body></html>"#;
    let (dom, layout) = layout_html(html);

    let fit_left = layout.get(slot_by_id(&dom, "fit-left")).expect("fit-left");
    let fit_ctr = layout.get(slot_by_id(&dom, "fit-ctr")).expect("fit-ctr");
    let ib_ctr = layout.get(slot_by_id(&dom, "ib-ctr")).expect("ib-ctr");
    let td_ctr = layout.get(slot_by_id(&dom, "td-ctr")).expect("td-ctr");

    assert!(fit_ctr.bounds.width > 0.0 && fit_ctr.bounds.width < 1000.0);
    assert!(
        (fit_ctr.bounds.width - fit_left.bounds.width).abs() <= 0.5,
        "center={} vs left={}",
        fit_ctr.bounds.width,
        fit_left.bounds.width
    );
    assert!((ib_ctr.bounds.width - fit_left.bounds.width).abs() <= 0.5);
    assert!((td_ctr.bounds.width - fit_left.bounds.width).abs() <= 0.5);
}

#[test]
fn min_content_uses_widest_word_and_max_content_uses_full_line() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div id="wrap" style="font-size:16px">hi supercalifragilistic ok</div>
      <div id="nowrap" style="font-size:16px;white-space:nowrap">hi supercalifragilistic ok</div>
      <div id="word" style="font-size:16px">supercalifragilistic</div>
    </body></html>"#;
    let (min_w, max_w) = intrinsic_pair(html, "wrap");
    let (_, word_w) = intrinsic_pair(html, "word");
    let (nw_min, nw_max) = intrinsic_pair(html, "nowrap");

    assert!(
        (min_w - word_w).abs() <= 0.5,
        "min_w={min_w} vs word_w={word_w}"
    );
    assert!(
        max_w > min_w + 10.0,
        "expected max_w={max_w} > min_w={min_w}"
    );
    assert!(
        (nw_min - nw_max).abs() <= 0.5,
        "nowrap min={nw_min} vs max={nw_max}"
    );
}

#[test]
fn inline_element_horizontal_edges_are_included() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div id="plain" style="font-size:16px">Hello</div>
      <div id="padded" style="font-size:16px"><span style="padding:0 12px;border:2px solid black;margin:0 5px">Hello</span></div>
    </body></html>"#;
    let (_, plain_w) = intrinsic_pair(html, "plain");
    let (_, padded_w) = intrinsic_pair(html, "padded");
    let expected = plain_w + (12.0 + 2.0 + 5.0) * 2.0;
    assert!(
        (padded_w - expected).abs() <= 0.5,
        "padded_w={padded_w} vs expected={expected}"
    );
}

#[test]
fn flex_row_sums_children_and_gap_while_wrap_and_column_take_max() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div id="row" style="display:flex;gap:10px">
        <div style="width:40px;height:10px"></div>
        <div style="width:60px;height:10px"></div>
        <div style="width:30px;height:10px"></div>
      </div>
      <div id="row-wrap" style="display:flex;flex-wrap:wrap;gap:10px">
        <div style="width:40px;height:10px"></div>
        <div style="width:60px;height:10px"></div>
        <div style="width:30px;height:10px"></div>
      </div>
      <div id="col" style="display:flex;flex-direction:column;gap:10px">
        <div style="width:40px;height:10px"></div>
        <div style="width:60px;height:10px"></div>
      </div>
    </body></html>"#;
    let (row_min, row_max) = intrinsic_pair(html, "row");
    assert!((row_max - 150.0).abs() <= 0.5, "row_max={row_max}");
    assert!((row_min - 150.0).abs() <= 0.5, "row_min={row_min}");

    let (wrap_min, wrap_max) = intrinsic_pair(html, "row-wrap");
    assert!((wrap_min - 60.0).abs() <= 0.5, "wrap_min={wrap_min}");
    assert!((wrap_max - 150.0).abs() <= 0.5, "wrap_max={wrap_max}");

    let (col_min, col_max) = intrinsic_pair(html, "col");
    assert!((col_min - 60.0).abs() <= 0.5, "col_min={col_min}");
    assert!((col_max - 60.0).abs() <= 0.5, "col_max={col_max}");
}

#[test]
fn grid_table_and_floats_sum_side_by_side_widths() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div id="grid" style="display:grid;grid-template-columns:50px auto;column-gap:12px">
        <div></div>
        <div style="width:80px;height:10px"></div>
      </div>
      <table id="tbl" style="border-spacing:6px 0">
        <tr>
          <td style="padding:0;width:40px"></td>
          <td style="padding:0;width:70px"></td>
        </tr>
      </table>
      <div id="floats">
        <div style="float:left;width:45px;height:10px"></div>
        <div style="float:left;width:55px;height:10px"></div>
        <div style="float:left;clear:left;width:80px;height:10px"></div>
      </div>
    </body></html>"#;
    let (_, grid_max) = intrinsic_pair(html, "grid");
    assert!((grid_max - 142.0).abs() <= 0.5, "grid_max={grid_max}");

    let (_, tbl_max) = intrinsic_pair(html, "tbl");
    // 40 + 70 + 6 * (2 + 1) = 128
    assert!((tbl_max - 128.0).abs() <= 0.5, "tbl_max={tbl_max}");

    let (fl_min, fl_max) = intrinsic_pair(html, "floats");
    assert!((fl_min - 80.0).abs() <= 0.5, "fl_min={fl_min}");
    assert!((fl_max - 100.0).abs() <= 0.5, "fl_max={fl_max}");
}

#[test]
fn respects_min_width_max_width_and_box_sizing() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div id="bb" style="box-sizing:border-box;width:100px;padding:0 10px;border:5px solid black"></div>
      <div id="cb" style="box-sizing:content-box;width:100px;padding:0 10px;border:5px solid black"></div>
      <div id="parent-bb" style="display:flex">
        <div style="box-sizing:border-box;width:100px;padding:0 10px;border:5px solid black"></div>
      </div>
      <div id="parent-cb" style="display:flex">
        <div style="box-sizing:content-box;width:100px;padding:0 10px;border:5px solid black"></div>
      </div>
      <div id="clamped-min" style="min-width:120px;font-size:16px">a</div>
      <div id="clamped-max" style="max-width:40px;font-size:16px">very long text inside container</div>
    </body></html>"#;
    let (_, bb) = intrinsic_pair(html, "bb");
    let (_, cb) = intrinsic_pair(html, "cb");
    assert!((bb - 70.0).abs() <= 0.5, "bb content={bb}");
    assert!((cb - 100.0).abs() <= 0.5, "cb content={cb}");

    let (_, pbb) = intrinsic_pair(html, "parent-bb");
    let (_, pcb) = intrinsic_pair(html, "parent-cb");
    assert!((pbb - 100.0).abs() <= 0.5, "parent-bb={pbb}");
    assert!((pcb - 130.0).abs() <= 0.5, "parent-cb={pcb}");

    let (_, cmin) = intrinsic_pair(html, "clamped-min");
    let (_, cmax) = intrinsic_pair(html, "clamped-max");
    assert!((cmin - 120.0).abs() <= 0.5, "cmin={cmin}");
    assert!((cmax - 40.0).abs() <= 0.5, "cmax={cmax}");
}

#[test]
fn pre_wrap_min_content_breaks_at_spaces() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div id="pw" style="white-space:pre-wrap;font-size:16px">alpha beta gamma delta epsilon</div>
      <div id="pr" style="white-space:pre;font-size:16px">alpha beta gamma delta epsilon</div>
    </body></html>"#;
    let (pw_min, pw_max) = intrinsic_pair(html, "pw");
    let (pr_min, pr_max) = intrinsic_pair(html, "pr");
    assert!(
        pw_min < pw_max * 0.5,
        "pre-wrap min-content ({pw_min}) must break at spaces (< max-content {pw_max})"
    );
    assert!(
        (pr_min - pr_max).abs() <= 0.5,
        "pre min-content ({pr_min}) must equal max-content ({pr_max})"
    );
}

#[test]
fn marker_intrinsic_contribution_respects_list_style_position_and_string() {
    let html = r#"<!doctype html><html><head><style>
        li { font-size: 10px; }
        .outside { list-style-position: outside; }
        .inside { list-style-position: inside; }
        .sym { list-style-type: disc; }
        .str { list-style-type: "string"; }
        .cnt::marker { content: "content"; }
    </style></head><body style="margin:0">
        <ol class="outside">
            <li id="o_sym" class="sym"></li>
            <li id="o_str" class="str"></li>
            <li id="o_cnt" class="cnt"></li>
        </ol>
        <ol class="inside">
            <li id="i_sym" class="sym"></li>
            <li id="i_str" class="str"></li>
            <li id="i_cnt" class="cnt"></li>
        </ol>
    </body></html>"#;
    for id in ["o_sym", "o_str", "o_cnt"] {
        let (mn, mx) = intrinsic_pair(html, id);
        assert!(
            mn == 0.0 && mx == 0.0,
            "{id}: expected (0, 0), got ({mn}, {mx})"
        );
    }
    for id in ["i_sym", "i_str", "i_cnt"] {
        let (mn, mx) = intrinsic_pair(html, id);
        assert!(mn > 0.0 && mx >= mn, "{id}: expected > 0, got ({mn}, {mx})");
    }
}

#[test]
fn quirks_table_cell_nowrap_and_adjacent_images_min_width() {
    // No DOCTYPE -> quirks mode.
    let html = r#"<html><head><style>
        table { table-layout: auto; border-spacing: 8px 8px; }
        td { padding: 20px; box-sizing: border-box; font-size: 20px; }
    </style></head><body style="margin:0">
        <table><tr><td id="nw" nowrap style="width:50px">nowrap nowrap nowrap nowrap</td></tr></table>
        <table style="width:200px"><tr><td id="imgs"><img style="width:50px;height:20px"><img style="width:50px;height:20px"><img style="width:50px;height:20px"><img style="width:50px;height:20px"><img style="width:50px;height:20px"></td></tr></table>
    </body></html>"#;
    let (dom, layout) = layout_html(html);
    let nw = layout.get(slot_by_id(&dom, "nw")).unwrap().bounds.width;
    let imgs = layout.get(slot_by_id(&dom, "imgs")).unwrap().bounds.width;
    assert!(
        nw > 50.0,
        "quirks nowrap cell must exceed explicit 50px, got {nw}"
    );
    assert!(
        (imgs - 290.0).abs() < 0.5,
        "quirks imgs cell expected 290, got {imgs}"
    );
}
