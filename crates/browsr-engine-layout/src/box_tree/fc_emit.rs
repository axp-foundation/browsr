//! Helper functions for emitting `LayoutBox` entries and computing overflow clips.

use crate::css::{ComputedStyle, Overflow, Position, StyleMap, Visibility};
use crate::dom::SlabDom;
use crate::layout::tree::{BoxPaintEffects, HitLayer, LayoutBox, Rect};

use super::block_fc::{FontContext, resolve_edges};
use super::block_fc_flow::BlockFlowState;
use super::cache::FragmentCache;
use super::fc::{ConstraintSpace, Fragment, PlacedChild};
use super::margin_collapse::advance_block_y;
use super::sizing::BoxEdgesResolved;
use super::tree::{BoxId, BoxKind, BoxTree, LayoutBoxNode};

#[allow(clippy::too_many_arguments)]
pub(super) fn reuse_tail_siblings(
    tree: &BoxTree,
    styles: &StyleMap,
    default_style: &ComputedStyle,
    child_space: ConstraintSpace,
    content_y0: f32,
    rest_prev: &[PlacedChild],
    flow: &mut BlockFlowState,
    fc: &mut FragmentCache,
) {
    for prev_pc in rest_prev {
        let Some(node) = tree.get(prev_pc.box_id) else {
            continue;
        };
        let cedges = resolve_edges(tree.node_style(node, styles, default_style), child_space);
        let (y_pos, next_flow, next_pending, _, closes_top) = advance_block_y(
            &mut flow.pending_margin,
            flow.y,
            flow.y,
            prev_pc.fragment.height,
            cedges,
            &prev_pc.fragment,
            false,
        );
        if flow.baseline.is_none() {
            flow.baseline = prev_pc.fragment.baseline.map(|b| content_y0 + y_pos + b);
        }
        flow.y = next_flow;
        flow.pending_margin = next_pending;
        flow.seen_in_flow = true;
        if closes_top {
            flow.top_collapse_closed = true;
        }
        flow.placed.push(prev_pc.clone());
    }
    fc.record_cache_hits(rest_prev.len() as u64);
}

pub(super) fn has_dom_ancestor_inert_or_disabled(dom: &SlabDom, mut slot_idx: u32) -> bool {
    let modal = dom.modal_dialog();
    let mut guard = 0usize;
    while guard < 256 {
        let Some(slot) = dom.get(slot_idx) else {
            return false;
        };
        if slot.attr("inert").is_some() || slot.attr("disabled").is_some() {
            return true;
        }
        if modal == Some(slot_idx) {
            return false;
        }
        if slot.parent == crate::dom::NO_NODE {
            return modal.is_some();
        }
        slot_idx = slot.parent;
        guard += 1;
    }
    false
}

pub(super) fn compute_overflow_clip(
    style: &ComputedStyle,
    abs_x: f32,
    abs_y: f32,
    width: f32,
    height: f32,
    parent_clip: Option<Rect>,
) -> Option<Rect> {
    // The border stays above the content, so the padding box clips.
    let [top, right, bottom, left] = style.border_sides.used_widths();
    let (abs_x, abs_y) = (abs_x + left, abs_y + top);
    let (width, height) = (width - left - right, height - top - bottom);
    let clips_x = style.overflow_x != Overflow::Visible;
    let clips_y = style.overflow_y != Overflow::Visible;
    if !clips_x && !clips_y {
        return parent_clip;
    }
    let unbound = 1.0e9_f32;
    let own = Rect {
        x: if clips_x { abs_x } else { -unbound },
        y: if clips_y { abs_y } else { -unbound },
        width: if clips_x {
            width.max(0.0)
        } else {
            2.0 * unbound
        },
        height: if clips_y {
            height.max(0.0)
        } else {
            2.0 * unbound
        },
    };
    match parent_clip {
        Some(prev) => prev.intersect(&own).or(Some(Rect {
            x: own.x,
            y: own.y,
            width: 0.0,
            height: 0.0,
        })),
        None => Some(own),
    }
}

pub(super) fn closed_details_first_summary(
    tree: &super::tree::BoxTree,
    box_id: super::tree::BoxId,
    children: &[super::fc::PlacedChild],
) -> (bool, Option<super::tree::BoxId>) {
    let is_closed = tree.html_hint(box_id) == Some(super::tree::HtmlLayoutHint::ClosedDetails);
    let first_summary = is_closed
        .then(|| {
            children
                .iter()
                .find(|c| tree.html_hint(c.box_id) == Some(super::tree::HtmlLayoutHint::Summary))
                .map(|c| c.box_id)
        })
        .flatten();
    (is_closed, first_summary)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_frame_flags(
    parent_layer: HitLayer,
    parent_z: i32,
    parent_inert: bool,
    parent_sensitive: bool,
    dom_slot: Option<u32>,
    node_style: &ComputedStyle,
    dom: &SlabDom,
) -> (HitLayer, i32, bool, bool) {
    let dom_slot_ref = dom_slot.and_then(|s| dom.get(s));
    let is_top_layer = parent_layer == HitLayer::TopLayer
        || dom_slot.is_some_and(|s| dom.top_layer_place(s).is_some());
    let node_layer = if is_top_layer {
        HitLayer::TopLayer
    } else {
        parent_layer
    };
    let creates_stacking =
        node_style.z_index.is_some() && (node_style.position != Position::Static || is_top_layer);
    let node_z = if is_top_layer {
        node_style.z_index.unwrap_or(0)
    } else if creates_stacking {
        node_style.z_index.unwrap_or(parent_z)
    } else {
        parent_z
    };
    let node_inert =
        parent_inert || dom_slot.is_some_and(|s| has_dom_ancestor_inert_or_disabled(dom, s));
    let node_sensitive = parent_sensitive
        || node_style.webkit_text_security
        || dom_slot_ref.is_some_and(crate::layout::taffy_style::is_sensitive_slot);
    (node_layer, node_z, node_inert, node_sensitive)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_layout_box(
    node: &LayoutBoxNode,
    slot_idx: u32,
    style: Option<&ComputedStyle>,
    frag: &Fragment,
    abs_x: f32,
    abs_y: f32,
    parent_slot: Option<u32>,
    offset_parent_slot: Option<u32>,
    clip_rect: Option<Rect>,
    paint_order: u32,
    layer: HitLayer,
    z_index: i32,
    inert_or_disabled: bool,
    is_sensitive: bool,
) -> Option<LayoutBox> {
    let default_style = ComputedStyle::default();
    let s = style.unwrap_or(&default_style);
    let mut effects = BoxPaintEffects::from_style(s);
    if !frag.inline_runs.is_empty() || !frag.inline_fragments.is_empty() {
        let eff = effects.get_or_insert_with(|| Box::new(BoxPaintEffects::default()));
        eff.inline_runs.clone_from(&frag.inline_runs);
        eff.inline_fragments.clone_from(&frag.inline_fragments);
    }
    Some(LayoutBox {
        slot_index: slot_idx,
        slot_generation: node.slot_generation,
        parent_slot,
        offset_parent_slot,
        bounds: Rect {
            x: abs_x,
            y: abs_y,
            width: frag.width,
            height: frag.height,
        },
        clip_rect,
        layer,
        z_index,
        paint_order,
        visible: s.visibility == Visibility::Visible,
        pointer_events_none: s.pointer_events_none,
        is_text: node.kind == BoxKind::Text,
        is_pseudo: node.pseudo.is_some(),
        inert_or_disabled,
        is_sensitive,
        is_sticky: s.position == Position::Sticky,
        is_fixed: s.position == Position::Fixed,
        background: s.background,
        color: s.color,
        border_color: s.border_color,
        border_width: s.border_width,
        border_radius: s.border_radius,
        font_size: s.font_size,
        opacity: s.opacity,
        effects,
    })
}

pub(super) struct BlockChildrenSetup {
    pub(super) content_x0: f32,
    pub(super) content_y0: f32,
    pub(super) saved_origin: Option<(f32, f32)>,
    pub(super) can_collapse_top: bool,
    pub(super) can_collapse_bottom: bool,
    pub(super) can_collapse_stretch_bottom: bool,
    pub(super) child_space: super::fc::ConstraintSpace,
    pub(super) is_center_tag: bool,
    pub(super) is_fieldset: bool,
    pub(super) is_closed_details: bool,
    pub(super) is_vertical: bool,
    pub(super) cb_inline_rev: bool,
    pub(super) align_h: Option<f32>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn setup_block_children(
    tree: &BoxTree,
    box_id: BoxId,
    parent_style: &ComputedStyle,
    parent_is_bfc: bool,
    border: [f32; 4],
    padding: [f32; 4],
    content_w: f32,
    explicit_h: Option<f32>,
    space: super::fc::ConstraintSpace,
    floats: &mut super::fc::FloatSpace,
) -> BlockChildrenSetup {
    let content_x0 = border[3] + padding[3];
    let content_y0 = border[0] + padding[0];
    let saved_origin = (!parent_is_bfc).then(|| floats.push_origin(content_x0, content_y0));
    let can_collapse_top = !parent_is_bfc && border[0] == 0.0 && padding[0] == 0.0;
    let can_collapse_stretch_bottom = !parent_is_bfc && border[2] == 0.0 && padding[2] == 0.0;
    let can_collapse_bottom = can_collapse_stretch_bottom && explicit_h.is_none();
    let child_pct_h = super::float_place::block_child_pct_height(
        box_id,
        tree,
        parent_style,
        border,
        padding,
        explicit_h,
        space,
    );
    let child_space = space.for_child(content_w, child_pct_h);
    let hint = tree.html_hint(box_id);
    let is_rtl = parent_style.direction == Some(crate::text_shaping::TextDirection::Rtl);
    BlockChildrenSetup {
        content_x0,
        content_y0,
        saved_origin,
        can_collapse_top,
        can_collapse_bottom,
        can_collapse_stretch_bottom,
        child_space,
        is_center_tag: hint == Some(super::tree::HtmlLayoutHint::Center),
        is_fieldset: hint == Some(super::tree::HtmlLayoutHint::Fieldset),
        is_closed_details: hint == Some(super::tree::HtmlLayoutHint::ClosedDetails),
        is_vertical: parent_style.writing_mode.is_vertical(),
        cb_inline_rev: parent_style.writing_mode.is_inline_reversed() != is_rtl,
        align_h: explicit_h,
    }
}

pub(super) fn has_block_align_content(style: &ComputedStyle) -> bool {
    !style.writing_mode.is_vertical()
        && !matches!(
            style.align_content.keyword,
            crate::css::AlignKeyword::Normal | crate::css::AlignKeyword::Auto
        )
}

pub(super) fn compute_block_align_content_offset(
    alignment: crate::css::Alignment,
    free: f32,
) -> f32 {
    use crate::css::AlignKeyword;
    if alignment.safe == Some(true) && free < 0.0 {
        return 0.0;
    }
    match alignment.keyword {
        AlignKeyword::Center | AlignKeyword::SpaceAround | AlignKeyword::SpaceEvenly => free * 0.5,
        AlignKeyword::End | AlignKeyword::FlexEnd | AlignKeyword::LastBaseline => free,
        _ => 0.0,
    }
}

pub(super) fn shift_block_content_y(
    out: &mut super::block_fc::BlockChildrenOutput,
    oof: &mut [super::positioned_fc::OutOfFlowEntry],
    dy: f32,
) {
    for child in &mut out.children {
        child.y += dy;
    }
    for run in &mut out.inline_runs {
        run.y += dy;
    }
    for frag in &mut out.inline_fragments {
        frag.rect.y += dy;
    }
    out.baseline = out.baseline.map(|b| b + dy);
    for entry in oof {
        entry.static_y += dy;
    }
}

pub(super) fn vertical_justify_self_stretch(
    s: &BlockChildrenSetup,
    cstyle: &ComputedStyle,
    cedges: super::block_fc::BoxEdgesResolved,
) -> Option<(Option<f32>, Option<f32>)> {
    if !s.is_vertical
        || cstyle.height != crate::css::Length::Auto
        || cstyle.justify_self.keyword != crate::css::AlignKeyword::Stretch
        || cstyle.margin_auto.top
        || cstyle.margin_auto.bottom
    {
        return None;
    }
    let h = (s.align_h? - cedges.v_margin()).max(0.0);
    Some((None, Some(h)))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finalize_block_fragment(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    edges: super::block_fc::BoxEdgesResolved,
    border_box_w: f32,
    explicit_h: Option<f32>,
    space: super::fc::ConstraintSpace,
    is_effective_bfc: bool,
    has_align_content: bool,
    local_floats: &super::fc::FloatSpace,
    local_oof: &mut [super::positioned_fc::OutOfFlowEntry],
    mut out: super::block_fc::BlockChildrenOutput,
) -> Fragment {
    let (is_closed_details, first_summary_id) =
        closed_details_first_summary(tree, box_id, &out.children);
    let float_bottom = if is_effective_bfc && !is_closed_details {
        local_floats.max_any_bottom()
    } else {
        0.0
    };
    let subject_h = out.content_h.max(float_bottom);
    let mut final_content_h = explicit_h.unwrap_or(subject_h);
    if explicit_h.is_none()
        && let Some(raw_cs) = super::sizing::style_calc_size_raw(style, false)
        && let Some(cs_h) =
            super::sizing::resolve_calc_size_height(raw_cs, final_content_h, style, edges, space)
    {
        final_content_h = cs_h;
    }
    final_content_h = super::sizing::clamp_height(final_content_h, style, edges, space);
    if has_align_content {
        let dy =
            compute_block_align_content_offset(style.align_content, final_content_h - subject_h);
        if dy != 0.0 {
            shift_block_content_y(&mut out, local_oof, dy);
        }
    }
    let border_box_h = final_content_h + edges.v_bp();
    let (mut overflow_w, mut overflow_h) =
        (border_box_w, border_box_h.max(subject_h + edges.v_bp()));
    for child in &out.children {
        if is_closed_details && Some(child.box_id) != first_summary_id {
            continue;
        }
        overflow_w =
            overflow_w.max(child.x + child.fragment.overflow_width.max(child.fragment.width));
        overflow_h =
            overflow_h.max(child.y + child.fragment.overflow_height.max(child.fragment.height));
    }
    Fragment {
        width: border_box_w,
        height: border_box_h,
        baseline: out.baseline,
        last_baseline: out.last_baseline,
        overflow_width: overflow_w,
        overflow_height: overflow_h,
        margin_collapsed_top: out.collapsed_top,
        margin_collapsed_bottom: out.collapsed_bottom,
        inline_runs: out.inline_runs,
        inline_fragments: out.inline_fragments,
        children: out.children,
    }
}

pub(super) fn vertical_justify_self_offset(
    s: &BlockChildrenSetup,
    cstyle: &ComputedStyle,
    cedges: super::block_fc::BoxEdgesResolved,
    frag_h: f32,
) -> f32 {
    use crate::css::AlignKeyword;
    use crate::text_shaping::TextDirection;
    let Some(cb_h) = s.align_h.filter(|_| s.is_vertical) else {
        return 0.0;
    };
    if cstyle.margin_auto.top || cstyle.margin_auto.bottom {
        return 0.0;
    }
    let free = cb_h - frag_h - cedges.v_margin();
    if cstyle.justify_self.safe == Some(true) && free < 0.0 {
        return 0.0;
    }
    let self_rev =
        cstyle.writing_mode.is_inline_reversed() != (cstyle.direction == Some(TextDirection::Rtl));
    match cstyle.justify_self.keyword {
        AlignKeyword::Start | AlignKeyword::FlexStart | AlignKeyword::Baseline => {
            if s.cb_inline_rev { free } else { 0.0 }
        }
        AlignKeyword::End | AlignKeyword::FlexEnd | AlignKeyword::LastBaseline => {
            if s.cb_inline_rev { 0.0 } else { free }
        }
        AlignKeyword::SelfStart => {
            if self_rev {
                free
            } else {
                0.0
            }
        }
        AlignKeyword::SelfEnd => {
            if self_rev {
                0.0
            } else {
                free
            }
        }
        AlignKeyword::Center => free * 0.5,
        AlignKeyword::Right => free,
        _ => 0.0,
    }
}

pub(super) fn push_oof_if_needed(
    cnode: &LayoutBoxNode,
    cid: BoxId,
    static_x: f32,
    static_y: f32,
    deferred_oof: &mut Vec<super::positioned_fc::OutOfFlowEntry>,
) -> bool {
    let Some(pos) = cnode.out_of_flow else {
        return false;
    };
    deferred_oof.push(super::positioned_fc::OutOfFlowEntry {
        box_id: cid,
        position: pos,
        static_x,
        static_y,
    });
    true
}

pub(super) fn claim_first_summary(tree: &BoxTree, cid: BoxId, seen_summary: &mut bool) -> bool {
    let is_summary = tree.html_hint(cid) == Some(super::tree::HtmlLayoutHint::Summary);
    if !*seen_summary && is_summary {
        *seen_summary = true;
        true
    } else {
        false
    }
}

pub(super) fn claim_first_legend(
    tree: &BoxTree,
    is_fieldset: bool,
    cid: BoxId,
    checked_legend: &mut bool,
) -> bool {
    let first = is_fieldset
        && !*checked_legend
        && tree.html_hint(cid) == Some(super::tree::HtmlLayoutHint::Legend);
    *checked_legend = true;
    first
}

#[allow(clippy::too_many_arguments)]
pub(super) fn place_block_float_child(
    tree: &BoxTree,
    cid: BoxId,
    cstyle: &ComputedStyle,
    cedges: BoxEdgesResolved,
    side: super::fc::FloatSide,
    content_w: f32,
    explicit_h: Option<f32>,
    s: &BlockChildrenSetup,
    is_rtl: bool,
    styles: &StyleMap,
    space: ConstraintSpace,
    floats: &mut super::fc::FloatSpace,
    fonts: FontContext<'_>,
    deferred_oof: &mut Vec<super::positioned_fc::OutOfFlowEntry>,
    memo: &mut super::memo::LayoutMemo,
    target_flow: &mut BlockFlowState,
) {
    let cur_y = target_flow.y;
    super::positioned_fc::place_and_record_float(
        tree,
        cid,
        cstyle,
        cedges,
        side,
        content_w,
        explicit_h,
        s.content_x0,
        s.content_y0,
        cur_y,
        is_rtl,
        styles,
        space,
        s.child_space,
        floats,
        fonts,
        deferred_oof,
        memo,
        &mut target_flow.placed,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_svg_children_if_needed(
    tree: &BoxTree,
    placed: &PlacedChild,
    dom: &crate::dom::SlabDom,
    styles: &StyleMap,
    default_style: &ComputedStyle,
    slot_idx: u32,
    abs_pos: (f32, f32),
    offset_parent: Option<u32>,
    clip_rect: Option<Rect>,
    flags: (HitLayer, i32, bool, bool),
    paint_order: &mut u32,
    boxes: &mut Vec<LayoutBox>,
) {
    if tree
        .replaced_meta(placed.box_id)
        .is_some_and(|m| m.kind == super::tree::ReplacedKind::Svg)
    {
        super::svg_shapes::emit_svg_for_frame(
            dom,
            styles,
            default_style,
            slot_idx,
            abs_pos.0,
            abs_pos.1,
            placed.fragment.width,
            placed.fragment.height,
            offset_parent,
            clip_rect,
            flags.0,
            flags.1,
            flags.2,
            flags.3,
            paint_order,
            boxes,
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_inline_run_parent_box(
    boxes: &mut Vec<LayoutBox>,
    paint_order: &mut u32,
    slot_index: u32,
    slot_generation: u32,
    parent_slot: Option<u32>,
    offset_parent_slot: Option<u32>,
    bounds: Rect,
    clip_rect: Option<Rect>,
    layer: HitLayer,
    z_index: i32,
    pstyle: &ComputedStyle,
    inert_or_disabled: bool,
    is_sensitive: bool,
) {
    boxes.push(LayoutBox {
        slot_index,
        slot_generation,
        parent_slot,
        offset_parent_slot,
        bounds,
        clip_rect,
        layer,
        z_index,
        paint_order: *paint_order,
        visible: pstyle.visibility == Visibility::Visible,
        pointer_events_none: pstyle.pointer_events_none,
        is_text: false,
        is_pseudo: false,
        inert_or_disabled,
        is_sensitive,
        is_sticky: false,
        is_fixed: false,
        background: None,
        color: pstyle.color,
        border_color: None,
        border_width: 0.0,
        border_radius: 0.0,
        font_size: pstyle.font_size,
        opacity: pstyle.opacity,
        effects: None,
    });
    *paint_order = paint_order.saturating_add(1);
}

/// Resolve a walked frame's absolute coordinates, overflow clips, and next offset parent.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_frame_position(
    placed_x: f32,
    placed_y: f32,
    parent: Rect,
    parent_slot: Option<u32>,
    offset_parent: Option<u32>,
    clip: Option<Rect>,
    dom: &SlabDom,
    dom_slot: Option<u32>,
    node_style: &ComputedStyle,
    fragment: &Fragment,
    styles: &StyleMap,
    viewport: crate::layout::Viewport,
    port: Rect,
    scrolling: &super::scroll_area::ScrollWalk,
) -> (f32, f32, Option<Rect>, Option<Rect>, Option<u32>) {
    let (tx, ty) = super::transform_shift::resolve_transform_translation(
        node_style,
        fragment.width,
        fragment.height,
    );
    let is_fixed = node_style.position == Position::Fixed
        && !super::positioned_fc::has_fixed_cb_dom_ancestor(dom, dom_slot, styles);
    let (mut abs_x, mut abs_y) = if is_fixed {
        (placed_x + tx, placed_y + ty)
    } else {
        (parent.x + placed_x + tx, parent.y + placed_y + ty)
    };
    if node_style.position == Position::Sticky {
        // Content also overflows to the left where text runs from right to left.
        let area = parent_slot.and_then(|slot| scrolling.areas.get(&slot));
        let past_left = area.map_or(0.0, |area| -area.min_x);
        let around = Rect {
            x: parent.x - past_left,
            width: parent.width + past_left,
            ..parent
        };
        let sticky_ctx = super::sticky::sticky_containing_block(
            dom,
            dom_slot,
            parent_slot,
            around,
            port,
            styles,
            viewport,
        );
        let (dx, dy) = super::positioned_fc::resolve_sticky_offset_in_parent(
            node_style,
            (abs_x, abs_y),
            (fragment.width, fragment.height),
            sticky_ctx.cb_rect,
            port,
            sticky_ctx.unbounded,
            sticky_ctx.cb_rtl,
            viewport,
        );
        abs_x += dx;
        abs_y += dy;
    }
    let next_offset_parent = if let Some(slot) = dom_slot
        && styles
            .get(&slot)
            .is_some_and(|s| s.position != Position::Static)
    {
        Some(slot)
    } else {
        offset_parent
    };
    let own_clip = if is_fixed { None } else { clip };
    let child_clip = if dom_slot.is_some() && dom_slot == scrolling.page.source {
        // The viewport clips and scrolls for this element.
        own_clip
    } else {
        compute_overflow_clip(
            node_style,
            abs_x,
            abs_y,
            fragment.width,
            fragment.height,
            own_clip,
        )
    };
    (abs_x, abs_y, own_clip, child_clip, next_offset_parent)
}

/// Emit inline element boxes and inline run boxes for a laid-out fragment.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_inline_layer(
    fragment: &Fragment,
    dom: &SlabDom,
    styles: &StyleMap,
    default_style: &ComputedStyle,
    abs_pos: (f32, f32),
    my_slot: Option<u32>,
    next_offset_parent: Option<u32>,
    child_clip: Option<Rect>,
    flags: (HitLayer, i32, bool, bool),
    paint_order: &mut u32,
    boxes: &mut Vec<LayoutBox>,
    tree_inline_frags: &mut std::collections::HashMap<u32, Vec<Rect>>,
) {
    let inline_owned = super::inline_boxes::emit_inline_element_boxes(
        &fragment.inline_fragments,
        dom,
        styles,
        default_style,
        abs_pos.0,
        abs_pos.1,
        my_slot,
        next_offset_parent,
        child_clip,
        flags.0,
        flags.1,
        flags.2,
        flags.3,
        paint_order,
        boxes,
        tree_inline_frags,
    );
    super::inline_text::emit_inline_run_boxes(
        &fragment.inline_runs,
        &inline_owned,
        dom,
        styles,
        default_style,
        abs_pos.0,
        abs_pos.1,
        my_slot,
        next_offset_parent,
        child_clip,
        flags.0,
        flags.1,
        flags.2,
        flags.3,
        paint_order,
        boxes,
    );
}

pub(super) fn resolve_box_edges(
    style: &ComputedStyle,
    viewport: crate::layout::Viewport,
    pct_base_width: f32,
) -> ([f32; 4], [f32; 4]) {
    let space = ConstraintSpace {
        available_width: super::fc::AvailableSize::Definite(pct_base_width),
        available_height: super::fc::AvailableSize::Indefinite,
        pct_base_width: Some(pct_base_width),
        pct_base_height: Some(viewport.height),
        sizing_mode: super::fc::SizingMode::Normal,
        viewport,
    };
    let edges = resolve_edges(style, space);
    (edges.border, edges.padding)
}

pub(super) fn child_pct_base_width(frag: &Fragment, border: [f32; 4], padding: [f32; 4]) -> f32 {
    (frag.width - border[1] - border[3] - padding[1] - padding[3]).max(0.0)
}
