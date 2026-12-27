//! CSS Box Alignment Level 3 (`align-content` and `justify-self`) for block containers.

use crate::css::{AlignKeyword, ComputedStyle, Display, Length, Position, StyleMap};
use crate::text_shaping::TextDirection;

use super::float_layout::{FloatChildRecord, translate_boxes};
use super::taffy_bridge::finite_or;
use super::taffy_extract::resolve_length_px;
use super::tree::LayoutBox;

/// Return `true` when `style` uses block-level `align-content` or `justify-self`
/// requiring full `taffy_bridge` layout.
pub(super) fn needs_block_alignment_taffy(style: &ComputedStyle) -> bool {
    let block_align_content = matches!(style.display, Display::Block | Display::FlowRoot)
        && !matches!(
            style.align_content.keyword,
            AlignKeyword::Normal | AlignKeyword::Auto
        );
    block_align_content || style.justify_self.keyword != AlignKeyword::Auto
}

/// Apply `justify-self` on direct in-flow block children and `align-content` on
/// a block container's contents after float/normal layout has placed children.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_block_alignment(
    pstyle: &ComputedStyle,
    pbox_idx: usize,
    px: f32,
    py: f32,
    styles: &StyleMap,
    recs: &[FloatChildRecord],
    boxes: &mut [LayoutBox],
    align_c: bool,
    has_js: bool,
) {
    let Some(pb) = boxes.get(pbox_idx).map(|b| b.bounds) else {
        return;
    };
    let [bt, br, bb, bl] = pstyle.border_sides.used_widths();
    let (pt, pl) = (pstyle.padding.top.max(0.0), pstyle.padding.left.max(0.0));
    let (pr, pb_pad) = (
        pstyle.padding.right.max(0.0),
        pstyle.padding.bottom.max(0.0),
    );
    let content_x = px + bl + pl;
    let content_y = py + bt + pt;
    let content_w = (pb.width - bl - br - pl - pr).max(0.0);
    let content_h = (pb.height - bt - bb - pt - pb_pad).max(0.0);

    if has_js {
        apply_block_justify_self(
            pstyle, content_x, content_y, content_w, content_h, styles, recs, boxes,
        );
    }
    if align_c {
        apply_block_align_content(pstyle, content_y, content_h, styles, recs, boxes);
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_block_justify_self(
    pstyle: &ComputedStyle,
    content_x: f32,
    content_y: f32,
    content_w: f32,
    content_h: f32,
    styles: &StyleMap,
    recs: &[FloatChildRecord],
    boxes: &mut [LayoutBox],
) {
    let def = ComputedStyle::default();
    let vert = pstyle.writing_mode.is_vertical();
    for rec in recs.iter().filter(|r| !r.is_out_of_flow) {
        let cs = styles.get(&rec.slot_idx).unwrap_or(&def);
        let kw = cs.justify_self.keyword;
        if matches!(kw, AlignKeyword::Auto | AlignKeyword::Normal) {
            continue;
        }
        let Some(fb) = boxes.get(rec.start_idx).map(|b| b.bounds) else {
            continue;
        };
        let (m0, m1, avail, size, origin, is_auto) = if vert {
            (
                finite_or(cs.margin.top, 0.0),
                finite_or(cs.margin.bottom, 0.0),
                content_h,
                fb.height,
                content_y,
                cs.height == Length::Auto,
            )
        } else {
            (
                finite_or(cs.margin.left, 0.0),
                finite_or(cs.margin.right, 0.0),
                content_w,
                fb.width,
                content_x,
                cs.width == Length::Auto,
            )
        };
        if kw == AlignKeyword::Stretch && is_auto {
            let stretched = (avail - m0 - m1).max(0.0);
            if let Some(b) = boxes.get_mut(rec.start_idx) {
                if vert {
                    b.bounds.height = stretched;
                } else {
                    b.bounds.width = stretched;
                }
            }
            continue;
        }
        let mut free = avail - (size + m0 + m1);
        if cs.justify_self.safe == Some(true) {
            free = free.max(0.0);
        }
        let offset = inline_justify_offset(kw, pstyle.direction, cs.direction, free);
        let target = origin + m0 + offset;
        let (dx, dy) = if vert {
            (0.0, target - fb.y)
        } else {
            (target - fb.x, 0.0)
        };
        if let Some(slice) = boxes.get_mut(rec.start_idx..rec.end_idx) {
            translate_boxes(slice, dx, dy);
        }
    }
}

fn inline_justify_offset(
    kw: AlignKeyword,
    container_dir: Option<TextDirection>,
    child_dir: Option<TextDirection>,
    free: f32,
) -> f32 {
    let start_is_low = match kw {
        AlignKeyword::Left => true,
        AlignKeyword::Right => false,
        AlignKeyword::SelfStart => child_dir != Some(TextDirection::Rtl),
        AlignKeyword::SelfEnd => child_dir == Some(TextDirection::Rtl),
        _ => container_dir != Some(TextDirection::Rtl),
    };
    match kw {
        AlignKeyword::Center => free * 0.5,
        AlignKeyword::Left => 0.0,
        AlignKeyword::Right => free,
        AlignKeyword::End
        | AlignKeyword::FlexEnd
        | AlignKeyword::SelfEnd
        | AlignKeyword::LastBaseline
            if start_is_low =>
        {
            free
        }
        AlignKeyword::Start
        | AlignKeyword::FlexStart
        | AlignKeyword::SelfStart
        | AlignKeyword::Baseline
            if !start_is_low =>
        {
            free
        }
        _ => 0.0,
    }
}

fn apply_block_align_content(
    pstyle: &ComputedStyle,
    content_y: f32,
    content_h: f32,
    styles: &StyleMap,
    recs: &[FloatChildRecord],
    boxes: &mut [LayoutBox],
) {
    let def = ComputedStyle::default();
    let (mut min_y, mut max_y) = (f32::INFINITY, f32::NEG_INFINITY);
    for rec in recs.iter().filter(|r| !r.is_out_of_flow) {
        let Some(fb) = boxes.get(rec.start_idx).map(|b| b.bounds) else {
            continue;
        };
        let cs = styles.get(&rec.slot_idx).unwrap_or(&def);
        let rel_dy = if cs.position == Position::Relative {
            resolve_length_px(cs.top, content_h)
                .or_else(|| resolve_length_px(cs.bottom, content_h).map(|v| -v))
                .unwrap_or(0.0)
        } else {
            0.0
        };
        let y0 = fb.y - rel_dy;
        min_y = min_y.min(y0 - finite_or(cs.margin.top, 0.0).max(0.0));
        max_y = max_y.max(y0 + fb.height + finite_or(cs.margin.bottom, 0.0).max(0.0));
    }
    if !min_y.is_finite() || !max_y.is_finite() {
        return;
    }
    let mut free = content_h - (max_y - min_y).max(0.0);
    if pstyle.align_content.safe == Some(true) {
        free = free.max(0.0);
    }
    let desired_offset = match pstyle.align_content.keyword {
        AlignKeyword::Center | AlignKeyword::SpaceAround | AlignKeyword::SpaceEvenly => free * 0.5,
        AlignKeyword::End
        | AlignKeyword::FlexEnd
        | AlignKeyword::SelfEnd
        | AlignKeyword::Right
        | AlignKeyword::LastBaseline => free,
        _ => 0.0,
    };
    let dy = (content_y + desired_offset) - min_y;
    if dy.abs() <= 1e-4 {
        return;
    }
    for rec in recs {
        if let Some(slice) = boxes.get_mut(rec.start_idx..rec.end_idx) {
            translate_boxes(slice, 0.0, dy);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::{Viewport, compute_layout};

    fn slot_by_id(dom: &crate::dom::SlabDom, id: &str) -> u32 {
        (0..dom.len() as u32)
            .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some(id))
            .expect("slot with id")
    }

    #[test]
    fn block_align_content_shifts_children_along_block_axis() {
        let html = r#"<!doctype html><html><body style="margin:0;">
            <div id="p-center" style="height:100px; align-content:center;">
                <div id="c-center" style="height:40px;"></div>
            </div>
            <div id="p-end" style="height:100px; align-content:end;">
                <div id="c-end" style="height:40px;"></div>
            </div>
            <div id="p-start" style="height:100px; align-content:start;">
                <div id="c-start" style="height:40px;"></div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());

        let pc = tree
            .get(slot_by_id(&dom, "p-center"))
            .expect("p-center")
            .bounds;
        let cc = tree
            .get(slot_by_id(&dom, "c-center"))
            .expect("c-center")
            .bounds;
        assert!(
            (cc.y - (pc.y + 30.0)).abs() < 0.5,
            "center: {} vs {}",
            cc.y,
            pc.y + 30.0
        );

        let pe = tree.get(slot_by_id(&dom, "p-end")).expect("p-end").bounds;
        let ce = tree.get(slot_by_id(&dom, "c-end")).expect("c-end").bounds;
        assert!(
            (ce.y - (pe.y + 60.0)).abs() < 0.5,
            "end: {} vs {}",
            ce.y,
            pe.y + 60.0
        );

        let ps = tree
            .get(slot_by_id(&dom, "p-start"))
            .expect("p-start")
            .bounds;
        let cs = tree
            .get(slot_by_id(&dom, "c-start"))
            .expect("c-start")
            .bounds;
        assert!((cs.y - ps.y).abs() < 0.5, "start: {} vs {}", cs.y, ps.y);
    }

    #[test]
    fn block_justify_self_aligns_horizontal_and_vertical_children() {
        let html = r#"<!doctype html><html><body style="margin:0;">
            <div id="h" style="width:100px;">
                <div id="h-center" style="width:40px; height:10px; justify-self:center;"></div>
                <div id="h-end" style="width:40px; height:10px; justify-self:end;"></div>
            </div>
            <div id="v" style="writing-mode:vertical-rl; direction:rtl; width:40px; height:40px;">
                <div id="v-start" style="width:20px; height:20px; justify-self:start;"></div>
                <div id="v-center" style="width:20px; height:20px; justify-self:center;"></div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());

        let h = tree.get(slot_by_id(&dom, "h")).expect("h").bounds;
        let hc = tree
            .get(slot_by_id(&dom, "h-center"))
            .expect("h-center")
            .bounds;
        let he = tree.get(slot_by_id(&dom, "h-end")).expect("h-end").bounds;
        assert!(
            (hc.x - (h.x + 30.0)).abs() < 0.5,
            "hc.x={} h.x={}",
            hc.x,
            h.x
        );
        assert!(
            (he.x - (h.x + 60.0)).abs() < 0.5,
            "he.x={} h.x={}",
            he.x,
            h.x
        );

        let v = tree.get(slot_by_id(&dom, "v")).expect("v").bounds;
        let vs = tree
            .get(slot_by_id(&dom, "v-start"))
            .expect("v-start")
            .bounds;
        let vc = tree
            .get(slot_by_id(&dom, "v-center"))
            .expect("v-center")
            .bounds;
        assert!(
            (vs.y - (v.y + 20.0)).abs() < 0.5,
            "vs.y={} v.y={}",
            vs.y,
            v.y
        );
        assert!(
            (vc.y - (v.y + 10.0)).abs() < 0.5,
            "vc.y={} v.y={}",
            vc.y,
            v.y
        );
    }

    #[test]
    fn pseudo_before_drives_vertical_justify_self_and_max_content() {
        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; }
            .vrl { writing-mode: vertical-rl; direction: rtl; width: 40px; height: 40px; }
            .item { writing-mode: vertical-rl; direction: ltr; }
            .item::before { width: 20px; height: 20px; content: ''; display: block; }
            .target { width: max-content; height: max-content; }
            .target::before { display: block; content: ""; width: 125px; height: 75px; }
        </style></head><body>
            <div id="vrl" class="vrl">
                <div id="j-start" class="item" style="justify-self: start;"></div>
                <div id="j-right" class="item" style="justify-self: right;"></div>
                <div id="j-left" class="item" style="justify-self: left;"></div>
                <div id="j-stretch" class="item" style="justify-self: stretch;"></div>
            </div>
            <div id="target" class="target"></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());

        let vrl = tree.get(slot_by_id(&dom, "vrl")).expect("vrl").bounds;
        let js = tree.get(slot_by_id(&dom, "j-start")).expect("start").bounds;
        let jr = tree.get(slot_by_id(&dom, "j-right")).expect("right").bounds;
        let jl = tree.get(slot_by_id(&dom, "j-left")).expect("left").bounds;
        let jst = tree
            .get(slot_by_id(&dom, "j-stretch"))
            .expect("stretch")
            .bounds;
        assert!((js.height - 20.0).abs() < 0.5, "js.height={}", js.height);
        assert!((js.y - (vrl.y + 20.0)).abs() < 0.5, "js.y={}", js.y);
        assert!((jr.y - (vrl.y + 20.0)).abs() < 0.5, "jr.y={}", jr.y);
        assert!((jl.y - vrl.y).abs() < 0.5, "jl.y={}", jl.y);
        assert!((jst.height - 40.0).abs() < 0.5, "jst.height={}", jst.height);

        let target = tree.get(slot_by_id(&dom, "target")).expect("target").bounds;
        assert!((target.width - 125.0).abs() < 0.5, "w={}", target.width);
        assert!((target.height - 75.0).abs() < 0.5, "h={}", target.height);
    }
}
