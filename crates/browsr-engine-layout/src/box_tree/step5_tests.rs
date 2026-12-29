//! Unit tests for Step 5 formatting contexts on [`super::BoxTree`]:
//! Positioned, Table, Multi-column, and Replaced.

use crate::css::{ObjectFit, compute_styles};
use crate::dom::{SlabDom, parse_html_chunked};
use crate::layout::{Rect, Viewport};

use super::{
    ConstraintSpace, build_box_tree, compute_object_fit_rect, fragment_to_layout_tree,
    layout_box_tree, resolve_sticky_offset_y, transformed_visual_bounds,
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

fn rect_of(dom: &SlabDom, layout: &crate::layout::LayoutTree, id: &str) -> Rect {
    let slot = slot_by_id(dom, id);
    layout
        .get(slot)
        .unwrap_or_else(|| panic!("missing layout box for #{id}"))
        .bounds
}

fn approx(a: f32, b: f32, label: &str) {
    assert!((a - b).abs() <= 1.0, "{label}: got {a}, want {b}");
}

#[test]
fn abs_right_bottom_stretch_and_margin_auto_center() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div id="cb" style="position:relative;width:400px;height:100px">
        <div id="rb" style="position:absolute;right:10px;bottom:5px;width:100px;height:20px"></div>
        <div id="st" style="position:absolute;left:20px;right:30px;top:10px;bottom:15px"></div>
        <div id="ctr" style="position:absolute;inset:0;width:100px;height:20px;margin:auto"></div>
      </div>
    </body></html>"#;
    let (dom, layout) = layout_html(html);

    let rb = rect_of(&dom, &layout, "rb");
    approx(rb.x, 290.0, "rb.x");
    approx(rb.y, 75.0, "rb.y");

    let st = rect_of(&dom, &layout, "st");
    approx(st.x, 20.0, "st.x");
    approx(st.y, 10.0, "st.y");
    approx(st.width, 350.0, "st.w");
    approx(st.height, 75.0, "st.h");

    let ctr = rect_of(&dom, &layout, "ctr");
    approx(ctr.x, 150.0, "ctr.x");
    approx(ctr.y, 40.0, "ctr.y");
}

#[test]
fn abs_static_position_fixed_relative_and_transform_translate() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div id="cb" style="position:relative;width:400px;height:100px">
        <div id="before" style="height:25px"></div>
        <div id="stat" style="position:absolute;width:40px;height:10px"></div>
        <div id="rel" style="position:relative;left:12px;top:8px;width:50px;height:20px"></div>
        <div id="sib" style="width:50px;height:10px"></div>
        <div id="t" style="position:absolute;left:50%;top:50%;width:100px;height:20px;transform:translate(-50%,-50%)"></div>
      </div>
      <div id="fix" style="position:fixed;left:7px;top:9px;width:100px;height:20px"></div>
    </body></html>"#;
    let (dom, layout) = layout_html(html);

    let stat = rect_of(&dom, &layout, "stat");
    approx(stat.x, 0.0, "stat.x");
    approx(stat.y, 25.0, "stat.y");

    let rel = rect_of(&dom, &layout, "rel");
    approx(rel.x, 12.0, "rel.x");
    approx(rel.y, 33.0, "rel.y");

    let sib = rect_of(&dom, &layout, "sib");
    approx(sib.x, 0.0, "sib.x");
    approx(sib.y, 45.0, "sib.y");

    let t = rect_of(&dom, &layout, "t");
    approx(t.x, 150.0, "t.x");
    approx(t.y, 40.0, "t.y");

    let fix = rect_of(&dom, &layout, "fix");
    approx(fix.x, 7.0, "fix.x");
    approx(fix.y, 9.0, "fix.y");
}

#[test]
fn sticky_clamping_and_transformed_visual_bounds() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div id="st" style="position:sticky;top:20px;height:30px;width:50px"></div>
      <div id="sc" style="width:100px;height:40px;transform:scale(2,1.5)"></div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let st_style = styles.get(&slot_by_id(&dom, "st")).expect("sticky style");
    approx(
        resolve_sticky_offset_y(st_style, 100.0, 30.0, 0.0, 300.0, 0.0, 800.0, 600.0),
        0.0,
        "sticky before scroll",
    );
    approx(
        resolve_sticky_offset_y(st_style, 100.0, 30.0, 0.0, 300.0, 120.0, 800.0, 600.0),
        40.0,
        "sticky active",
    );
    approx(
        resolve_sticky_offset_y(st_style, 100.0, 30.0, 0.0, 300.0, 500.0, 800.0, 600.0),
        170.0,
        "sticky clamped",
    );

    let sc_style = styles.get(&slot_by_id(&dom, "sc")).expect("scale style");
    let vis = transformed_visual_bounds(
        Rect {
            x: 100.0,
            y: 50.0,
            width: 100.0,
            height: 40.0,
        },
        sc_style,
    );
    approx(vis.width, 200.0, "scaled width");
    approx(vis.height, 60.0, "scaled height");
}

#[test]
fn table_auto_fixed_colspan_rowspan_collapse_and_caption() {
    let auto_html = r#"<!doctype html><html><body style="margin:0">
      <table id="t1" style="width:400px;border-collapse:collapse;border-spacing:0">
        <tr>
          <td id="a" style="padding:0"><div style="width:50px;height:10px"></div></td>
          <td id="m" style="padding:0;width:100%"></td>
        </tr>
      </table>
    </body></html>"#;
    let (dom, layout) = layout_html(auto_html);
    let m = rect_of(&dom, &layout, "m");
    approx(m.x, 50.0, "auto table m.x");
    approx(m.width, 350.0, "auto table m.w");

    let fixed_html = r#"<!doctype html><html><body style="margin:0">
      <table id="t2" style="width:400px;table-layout:fixed;border-collapse:separate;border-spacing:10px">
        <colgroup><col style="width:100px"><col><col></colgroup>
        <tr>
          <td id="c0" style="padding:0;height:20px"></td>
          <td id="c1" colspan="2" style="padding:0;height:20px"></td>
        </tr>
      </table>
    </body></html>"#;
    let (dom, layout) = layout_html(fixed_html);
    let c0 = rect_of(&dom, &layout, "c0");
    let c1 = rect_of(&dom, &layout, "c1");
    approx(c0.x, 10.0, "fixed c0.x");
    approx(c0.width, 100.0, "fixed c0.w");
    approx(c1.x, 120.0, "fixed c1.x");
    // Remaining 400 - 4*10 (gaps) - 100 = 260 split across cols 1..=2 plus 10px inner gap = 270.
    approx(c1.width, 270.0, "fixed colspan c1.w");

    let span_html = r#"<!doctype html><html><body style="margin:0">
      <table id="t3" style="width:200px;border-collapse:collapse;border-spacing:0">
        <caption id="cap" style="height:20px">Title</caption>
        <tr>
          <td id="rs" rowspan="2" style="padding:0;width:80px;height:60px"></td>
          <td id="r0c1" style="padding:0;height:20px"></td>
        </tr>
        <tr>
          <td id="r1c1" style="padding:0;height:20px"></td>
        </tr>
      </table>
    </body></html>"#;
    let (dom, layout) = layout_html(span_html);
    let cap = rect_of(&dom, &layout, "cap");
    let rs = rect_of(&dom, &layout, "rs");
    let r1c1 = rect_of(&dom, &layout, "r1c1");
    approx(cap.y, 0.0, "cap.y");
    approx(rs.y, 20.0, "rs.y below caption");
    approx(rs.height, 60.0, "rowspan height");
    assert!(r1c1.x >= rs.x + rs.width - 0.5, "r1c1 must not overlap rs");
}

#[test]
fn multicol_balances_three_columns_with_gap() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div id="mc" style="width:340px;column-count:3;column-gap:20px">
        <div id="i1" style="height:40px"></div>
        <div id="i2" style="height:40px"></div>
        <div id="i3" style="height:40px"></div>
      </div>
    </body></html>"#;
    let (dom, layout) = layout_html(html);
    let i1 = rect_of(&dom, &layout, "i1");
    let i2 = rect_of(&dom, &layout, "i2");
    let i3 = rect_of(&dom, &layout, "i3");
    // (340 - 2*20) / 3 = 100px per column.
    approx(i1.x, 0.0, "i1.x");
    approx(i1.width, 100.0, "i1.w");
    approx(i2.x, 120.0, "i2.x");
    approx(i2.y, 0.0, "i2.y");
    approx(i3.x, 240.0, "i3.x");
    approx(i3.y, 0.0, "i3.y");
}

#[test]
fn replaced_svg_img_aspect_ratio_forms_and_object_fit() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <img id="im" width="100" height="50" style="max-width:100%;height:auto">
      <svg id="sv" viewBox="0 0 1200 200" style="width:24px;height:24px"></svg>
      <div id="ar" style="width:160px;aspect-ratio:16/9"></div>
      <input id="inp" style="box-sizing:border-box;width:150px;height:30px">
      <input id="chk" type="checkbox">
      <button id="btn" style="padding:0;border:0"><i style="display:inline-block;width:80px;height:10px"></i></button>
    </body></html>"#;
    let (dom, layout) = layout_html(html);

    let im = rect_of(&dom, &layout, "im");
    approx(im.width, 100.0, "img.w");
    approx(im.height, 50.0, "img.h");

    let sv = rect_of(&dom, &layout, "sv");
    approx(sv.width, 24.0, "svg css override w");
    approx(sv.height, 24.0, "svg css override h");

    let ar = rect_of(&dom, &layout, "ar");
    approx(ar.height, 90.0, "aspect-ratio 16/9 height");

    let inp = rect_of(&dom, &layout, "inp");
    approx(inp.width, 150.0, "input.w");
    approx(inp.height, 30.0, "input.h");

    let chk = rect_of(&dom, &layout, "chk");
    approx(chk.width, 13.0, "checkbox.w");
    approx(chk.height, 13.0, "checkbox.h");

    let btn = rect_of(&dom, &layout, "btn");
    approx(btn.width, 80.0, "button shrink-to-fit w");

    // Verify object-fit helper modes.
    assert_eq!(
        compute_object_fit_rect(ObjectFit::Fill, 100.0, 100.0, 200.0, 100.0),
        (0.0, 0.0, 100.0, 100.0)
    );
    assert_eq!(
        compute_object_fit_rect(ObjectFit::Contain, 100.0, 100.0, 200.0, 100.0),
        (0.0, 25.0, 100.0, 50.0)
    );
    assert_eq!(
        compute_object_fit_rect(ObjectFit::Cover, 100.0, 100.0, 200.0, 100.0),
        (-50.0, 0.0, 200.0, 100.0)
    );
    assert_eq!(
        compute_object_fit_rect(ObjectFit::None, 100.0, 100.0, 200.0, 100.0),
        (-50.0, 0.0, 200.0, 100.0)
    );
    assert_eq!(
        compute_object_fit_rect(ObjectFit::ScaleDown, 100.0, 100.0, 50.0, 25.0),
        (25.0, 37.5, 50.0, 25.0)
    );
}

#[test]
fn button_in_flex_keeps_intrinsic_width() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <div style="display:flex;width:600px">
        <button id="b1" style="padding:0 16px;border:0"><span>Explore</span></button>
        <button id="b2" style="display:inline-flex;padding:0 15px;border:0"><span>Product</span></button>
      </div>
    </body></html>"#;
    let (dom, layout) = layout_html(html);
    let b1 = rect_of(&dom, &layout, "b1");
    let b2 = rect_of(&dom, &layout, "b2");
    assert!(
        b1.width > 50.0,
        "button #b1 collapsed instead of sizing to content: {b1:?}"
    );
    assert!(
        b2.width > 50.0,
        "inline-flex button #b2 collapsed instead of sizing to content: {b2:?}"
    );
}

#[test]
fn select_intrinsic_width_tracks_widest_option() {
    let html = r#"<!doctype html><html><body style="margin:0">
      <select id="narrow" style="border:1px solid #000">
        <option>Auto</option>
        <option>Dark</option>
      </select>
      <select id="wide" style="border:1px solid #000">
        <option>English</option>
        <option>Traditional Chinese | Long Option Label</option>
      </select>
    </body></html>"#;
    let (dom, layout) = layout_html(html);
    let narrow = rect_of(&dom, &layout, "narrow");
    let wide = rect_of(&dom, &layout, "wide");
    assert!(
        narrow.width < 100.0,
        "narrow select should shrink below 122px, got {narrow:?}"
    );
    assert!(
        wide.width > 180.0,
        "wide select should grow for widest option, got {wide:?}"
    );
}

#[test]
fn float_inside_inline_does_not_inflate_line_height() {
    let html = r##"<!doctype html><html><body style="margin:0">
      <div id="wrap" style="width:400px">
        <a href="#"><img id="logo" width="200" height="101" style="float:left;margin:1px"></a>
        <div id="after" style="float:right;width:100px;height:20px;margin-top:58px"></div>
      </div>
    </body></html>"##;
    let (dom, layout) = layout_html(html);
    let after = rect_of(&dom, &layout, "after");
    approx(after.y, 58.0, "tagline float y not pushed by inline logo");
}

#[test]
fn flex_column_min_height_grows_past_parent_height() {
    let html = r#"<!doctype html><html><body style="margin:0;height:100%">
      <div id="page" style="display:flex;flex-direction:column;min-height:100%">
        <div style="height:1200px"></div>
      </div>
    </body></html>"#;
    let (dom, layout) = layout_html(html);
    let page = rect_of(&dom, &layout, "page");
    assert!(
        page.height >= 1200.0,
        "flex-column min-height:100% clamped to viewport instead of content: {page:?}"
    );
}
