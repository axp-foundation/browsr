//! Box model and containing block regressions. Expected values match Chrome.

use crate::css::compute_styles;
use crate::dom::{SlabDom, parse_html_chunked};

use super::{LayoutTree, Rect, Viewport, compute_layout};

/// A flex child forces the full layout path. Without it the block fast path runs.
const FULL_LAYOUT: &str = r#"<div style="display:flex"></div>"#;

fn lay_out(body: &str) -> (SlabDom, LayoutTree) {
    let html = format!(r#"<!doctype html><html><body style="margin:0">{body}</body></html>"#);
    let dom = parse_html_chunked(&html);
    let styles = compute_styles(&dom);
    let layout = compute_layout(&dom, &styles, Viewport::default());
    (dom, layout)
}

fn slot(dom: &SlabDom, id: &str) -> u32 {
    (0..dom.len() as u32)
        .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some(id))
        .expect("slot with id")
}

fn bounds(dom: &SlabDom, layout: &LayoutTree, id: &str) -> Rect {
    layout.get(slot(dom, id)).expect("layout box").bounds
}

fn size(dom: &SlabDom, layout: &LayoutTree, id: &str) -> (f32, f32) {
    let b = bounds(dom, layout, id);
    (b.width, b.height)
}

#[test]
fn box_sizing_decides_whether_padding_adds_to_the_size() {
    for suffix in ["", FULL_LAYOUT] {
        let (dom, layout) = lay_out(&format!(
            r#"<div id="content" style="width:200px;height:28px;padding:13px 15px;border:1px solid"></div>
               <div id="border" style="box-sizing:border-box;width:200px;height:28px;padding:3px 15px"></div>
               <input id="field" style="display:block;width:200px;height:28px;padding:13px 15px">
               <button id="button" style="width:80px;height:40px;padding:5px">Go</button>{suffix}"#
        ));
        assert_eq!(size(&dom, &layout, "content"), (232.0, 56.0));
        assert_eq!(size(&dom, &layout, "border"), (200.0, 28.0));
        assert_eq!(size(&dom, &layout, "field"), (232.0, 56.0));
        assert_eq!(size(&dom, &layout, "button"), (80.0, 40.0));
    }
}

#[test]
fn empty_box_keeps_its_padding_and_border() {
    for suffix in ["", FULL_LAYOUT] {
        let (dom, layout) = lay_out(&format!(
            r#"<div id="line" style="border:1px solid"></div>
               <div id="pad" style="padding:8px 0;background:#eee"></div>
               <div id="none" style="background:#eee"></div>{suffix}"#
        ));
        assert_eq!(bounds(&dom, &layout, "line").height, 2.0);
        assert_eq!(bounds(&dom, &layout, "pad").height, 16.0);
        assert_eq!(bounds(&dom, &layout, "none").height, 0.0);
    }
}

#[test]
fn calc_resolves_against_the_containing_block() {
    let (dom, layout) = lay_out(
        r#"<div style="position:relative;width:400px;height:100px">
             <div id="width" style="width:calc(100% - 50px);height:calc(50% + 5px)"></div>
             <div id="limit" style="max-width:calc(100% - 16px);height:1px"></div>
             <div id="inset" style="position:absolute;left:calc(50% - 10px);top:calc(100% - 30px);width:20px;height:20px"></div>
           </div>"#,
    );
    assert_eq!(size(&dom, &layout, "width"), (350.0, 55.0));
    assert_eq!(bounds(&dom, &layout, "limit").width, 384.0);
    let inset = bounds(&dom, &layout, "inset");
    assert_eq!((inset.x, inset.y), (190.0, 70.0));
}

#[test]
fn floating_field_label_keeps_its_text_width() {
    let (dom, layout) = lay_out(
        r#"<div style="position:relative;width:432px;height:56px">
             <div id="label" style="position:absolute;left:8px;bottom:17px;width:auto;
               max-width:calc(100% - 16px);overflow:hidden;padding:0 8px;box-sizing:border-box;
               white-space:nowrap;text-overflow:ellipsis">Email or phone</div>
           </div>"#,
    );
    let label = bounds(&dom, &layout, "label");
    assert_eq!(label.x, 8.0);
    assert_eq!(label.y + label.height, 39.0);
    assert!(
        (60.0..200.0).contains(&label.width),
        "label width {}",
        label.width
    );
}

#[test]
fn absolute_box_uses_the_nearest_positioned_ancestor() {
    let (dom, layout) = lay_out(
        r#"<div style="height:10px"></div>
           <div style="position:relative;width:300px;height:56px">
             <div style="height:20px;padding:4px;overflow:hidden">
               <div id="outline" style="position:absolute;top:0;left:0;width:100%;height:100%"></div>
             </div>
           </div>"#,
    );
    let outline = layout.get(slot(&dom, "outline")).expect("outline box");
    let b = outline.bounds;
    assert_eq!((b.x, b.y, b.width, b.height), (0.0, 10.0, 300.0, 56.0));
    // The clipping element is not positioned, so it does not clip this box.
    assert!(outline.clip_rect.is_none());
}

#[test]
fn fixed_box_honors_right_and_bottom_after_scroll() {
    let html = r#"<!doctype html><html><body style="margin:0"><div style="padding:50px;overflow:hidden">
        <div id="fab" style="position:fixed;right:20px;bottom:10px;width:40px;height:30px"></div>
      </div></body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let viewport = Viewport {
        width: 800.0,
        height: 600.0,
        scroll_x: 0.0,
        scroll_y: 100.0,
    };
    let layout = compute_layout(&dom, &styles, viewport);
    let fab = bounds(&dom, &layout, "fab");
    assert_eq!((fab.x, fab.y), (740.0, 660.0));
}

#[test]
fn hidden_input_creates_no_box() {
    for suffix in ["", FULL_LAYOUT] {
        let (dom, layout) = lay_out(&format!(
            r#"<input id="secret" type="hidden" value="x"><div id="next" style="height:5px"></div>{suffix}"#
        ));
        assert!(layout.get(slot(&dom, "secret")).is_none());
        assert_eq!(bounds(&dom, &layout, "next").y, 0.0);
    }
}

#[test]
fn nowrap_label_width_matches_its_shaped_text() {
    let bytes = crate::fonts::resolve_bundled_orlo_font(None, 400, false);
    let font = skrifa::FontRef::new(bytes).expect("bundled font");
    let axes = crate::shaping_metrics::VariableAxisConfig::from_css(400, 100.0);
    for text in ["L1 full", "L2 nomax", "Email or phone"] {
        let (dom, layout) = lay_out(&format!(
            r#"<div style="position:relative"><div id="label" style="position:absolute;white-space:nowrap">{text}</div></div>"#
        ));
        let width = bounds(&dom, &layout, "label").width;
        let shaped = super::measure_line_width(Some(&font), text, 16.0, axes);
        assert!(
            width >= shaped && width <= shaped + 2.0,
            "{text}: laid out {width}, shaped {shaped}"
        );
    }
}

#[test]
fn every_bundled_face_resolves_to_a_parsed_font() {
    use crate::css::ComputedStyle;
    for face in crate::fonts::BUNDLED_ORLO_FONTS {
        let style = ComputedStyle {
            font_family: Some(face.family.to_owned()),
            font_weight: face.weight,
            font_italic: face.italic,
            ..ComputedStyle::default()
        };
        assert!(
            super::taffy_style::cached_bundled_font(&style).is_some(),
            "{} {} italic={}",
            face.family,
            face.weight,
            face.italic
        );
    }
}

#[test]
fn translation_moves_the_whole_subtree() {
    let (dom, layout) = lay_out(
        r#"<div style="position:relative;width:400px;height:300px">
             <div id="mid" style="position:absolute;left:50%;top:50%;width:100px;height:40px;
                                  transform:translate(-50%,-50%)">
               <div id="inner" style="width:10px;height:10px"></div></div></div>"#,
    );
    let mid = bounds(&dom, &layout, "mid");
    assert_eq!((mid.x, mid.y), (150.0, 130.0));
    let inner = bounds(&dom, &layout, "inner");
    assert_eq!((inner.x, inner.y), (150.0, 130.0));
}

#[test]
fn svg_with_only_a_view_box_takes_its_ratio_not_its_size() {
    for suffix in ["", FULL_LAYOUT] {
        let (dom, layout) = lay_out(&format!(
            r#"<svg id="tall" viewBox="0 0 1200 200" style="display:block;height:32px"></svg>
               <div style="width:600px"><svg id="fill" viewBox="0 0 1200 200" style="display:block"></svg></div>
               <svg id="plain" style="display:block"></svg>{suffix}"#
        ));
        assert_eq!(size(&dom, &layout, "tall"), (192.0, 32.0));
        assert_eq!(size(&dom, &layout, "fill"), (600.0, 100.0));
        assert_eq!(size(&dom, &layout, "plain"), (300.0, 150.0));
    }
}

#[test]
fn grid_placement_alignment_and_order_shorthands_apply() {
    let (dom, layout) = lay_out(
        r#"<div style="display:grid;width:300px;height:200px;place-items:center">
             <div id="a" style="grid-area:1/1;width:100px;height:40px"></div>
             <div id="b" style="grid-area:1/1;place-self:start end;width:50px;height:20px"></div>
           </div>
           <div style="display:flex">
             <div id="late" style="order:2;width:10px;height:10px"></div>
             <div id="early" style="width:10px;height:10px"></div>
             <div id="ratio" style="order:-1;width:80px;aspect-ratio:16/8"></div></div>
           <div style="position:relative;width:100px;height:100px">
             <div id="inset" style="position:absolute;inset:10px 20px"></div></div>"#,
    );
    let at = |id: &str| {
        let b = bounds(&dom, &layout, id);
        (b.x, b.y)
    };
    assert_eq!(at("a"), (100.0, 80.0));
    assert_eq!(at("b"), (250.0, 0.0));
    assert_eq!(at("early").0, 80.0);
    assert_eq!(at("late").0, 90.0);
    assert_eq!(size(&dom, &layout, "ratio"), (80.0, 40.0));
    assert_eq!(size(&dom, &layout, "inset"), (60.0, 80.0));
}
