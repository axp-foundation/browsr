//! Helper functions for emitting `LayoutBox` entries and computing overflow clips.

use crate::css::{ComputedStyle, Overflow, Position, StyleMap, Visibility};
use crate::dom::SlabDom;
use crate::layout::tree::{BoxPaintEffects, HitLayer, InlineRun, LayoutBox, Rect};

use super::fc::{Fragment, PlacedChild};
use super::tree::{BoxId, BoxKind, BoxTree, LayoutBoxNode};

pub(super) fn has_dom_ancestor_inert_or_disabled(dom: &SlabDom, mut slot_idx: u32) -> bool {
    let mut guard = 0usize;
    while guard < 256 {
        let Some(slot) = dom.get(slot_idx) else {
            return false;
        };
        if slot.attr("inert").is_some() || slot.attr("disabled").is_some() {
            return true;
        }
        if slot.parent == crate::dom::NO_NODE {
            return false;
        }
        slot_idx = slot.parent;
        guard += 1;
    }
    false
}

pub(super) fn has_dom_ancestor_top_layer(dom: &SlabDom, mut slot_idx: u32) -> bool {
    let mut guard = 0usize;
    while guard < 256 {
        let Some(slot) = dom.get(slot_idx) else {
            return false;
        };
        if crate::layout::taffy_style::is_open_dialog_slot(slot) || slot.attr("popover").is_some() {
            return true;
        }
        if slot.parent == crate::dom::NO_NODE {
            return false;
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
    let is_top_layer = dom_slot_ref.is_some_and(|slot| {
        crate::layout::taffy_style::is_open_dialog_slot(slot) || slot.attr("popover").is_some()
    }) || dom_slot.is_some_and(|s| has_dom_ancestor_top_layer(dom, s));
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

/// Give the text of a box without an element, which stands at `at`, to the box `owner` around it.
pub(super) fn add_text(owner: &mut LayoutBox, fragment: &Fragment, at: (f32, f32)) {
    if fragment.inline_runs.is_empty() && fragment.inline_fragments.is_empty() {
        return;
    }
    let (dx, dy) = (at.0 - owner.bounds.x, at.1 - owner.bounds.y);
    let effects = owner.effects.get_or_insert_with(Box::default);
    let runs = fragment.inline_runs.iter().cloned().map(|mut run| {
        run.x += dx;
        run.y += dy;
        run
    });
    effects.inline_runs.extend(runs);
    let parts = fragment.inline_fragments.iter().cloned().map(|mut part| {
        part.rect.x += dx;
        part.rect.y += dy;
        part
    });
    effects.inline_fragments.extend(parts);
}

pub(super) struct BlockChildrenSetup {
    pub(super) content_x0: f32,
    pub(super) content_y0: f32,
    pub(super) saved_origin: Option<(f32, f32)>,
    pub(super) can_collapse_top: bool,
    pub(super) can_collapse_bottom: bool,
    pub(super) child_space: super::fc::ConstraintSpace,
    pub(super) is_center_tag: bool,
    pub(super) is_fieldset: bool,
    pub(super) is_closed_details: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn setup_block_children(
    tree: &BoxTree,
    box_id: BoxId,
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
    let can_collapse_bottom =
        !parent_is_bfc && border[2] == 0.0 && padding[2] == 0.0 && explicit_h.is_none();
    let child_pct_h =
        explicit_h.or_else(|| (Some(box_id) == tree.root()).then_some(space.viewport.height));
    let child_space = space.for_child(content_w, child_pct_h);
    let hint = tree.html_hint(box_id);
    BlockChildrenSetup {
        content_x0,
        content_y0,
        saved_origin,
        can_collapse_top,
        can_collapse_bottom,
        child_space,
        is_center_tag: hint == Some(super::tree::HtmlLayoutHint::Center),
        is_fieldset: hint == Some(super::tree::HtmlLayoutHint::Fieldset),
        is_closed_details: hint == Some(super::tree::HtmlLayoutHint::ClosedDetails),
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
    cedges: super::block_fc::BoxEdgesResolved,
    side: super::fc::FloatSide,
    content_w: f32,
    explicit_h: Option<f32>,
    s: &BlockChildrenSetup,
    is_rtl: bool,
    styles: &StyleMap,
    space: super::fc::ConstraintSpace,
    floats: &mut super::fc::FloatSpace,
    fonts: super::block_fc::FontContext<'_>,
    deferred_oof: &mut Vec<super::positioned_fc::OutOfFlowEntry>,
    memo: &mut super::memo::LayoutMemo,
    target_flow: &mut super::block_fc::BlockFlowState,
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

pub(super) fn select_target_flow<'a>(
    is_hidden: bool,
    flow: &'a mut super::block_fc::BlockFlowState,
    hidden_flow: &'a mut Option<super::block_fc::BlockFlowState>,
) -> &'a mut super::block_fc::BlockFlowState {
    if is_hidden {
        hidden_flow.get_or_insert_with(super::block_fc::BlockFlowState::default)
    } else {
        flow
    }
}

pub(super) fn finish_block_children(
    mut flow: super::block_fc::BlockFlowState,
    hidden_flow: Option<super::block_fc::BlockFlowState>,
    can_collapse_bottom: bool,
    is_fieldset: bool,
    first_legend_h: f32,
    border_top: f32,
) -> super::block_fc::BlockChildrenOutput {
    if let Some(hidden) = hidden_flow {
        let offset_y = flow.y + flow.pending_margin.resolve();
        for mut pc in hidden.placed {
            pc.y += offset_y;
            flow.placed.push(pc);
        }
    }
    let trailing_collapsed = if can_collapse_bottom && flow.seen_in_flow {
        flow.pending_margin.resolve()
    } else {
        flow.y += flow.pending_margin.resolve();
        0.0
    };
    if is_fieldset && first_legend_h > 0.0 && border_top > 0.0 {
        let overlap = first_legend_h.min(border_top);
        for pc in &mut flow.placed {
            pc.y -= overlap;
        }
        flow.y = (flow.y - overlap).max(0.0);
    }
    super::block_fc::BlockChildrenOutput {
        content_h: flow.y.max(0.0),
        children: flow.placed,
        inline_runs: Vec::new(),
        inline_fragments: Vec::new(),
        collapsed_top: flow.first_collapsed_top,
        collapsed_bottom: trailing_collapsed,
        baseline: flow.baseline,
    }
}

/// Resolve a walked frame's absolute coordinates, overflow clips, and next offset parent.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_frame_position(
    placed_x: f32,
    placed_y: f32,
    parent_x: f32,
    parent_y: f32,
    parent_h: f32,
    parent_slot: Option<u32>,
    offset_parent: Option<u32>,
    clip: Option<Rect>,
    dom: &SlabDom,
    dom_slot: Option<u32>,
    node_style: &ComputedStyle,
    fragment: &Fragment,
    styles: &StyleMap,
    viewport: crate::layout::Viewport,
    port: (f32, f32),
    page_source: Option<u32>,
) -> (f32, f32, Option<Rect>, Option<Rect>, Option<u32>) {
    let (tx, ty) = super::positioned_fc::resolve_transform_translation(
        node_style,
        fragment.width,
        fragment.height,
    );
    let is_fixed = node_style.position == Position::Fixed;
    let (abs_x, mut abs_y) = if is_fixed {
        (placed_x + tx, placed_y + ty)
    } else {
        (parent_x + placed_x + tx, parent_y + placed_y + ty)
    };
    if node_style.position == Position::Sticky {
        abs_y += super::positioned_fc::resolve_sticky_offset_in_parent(
            dom,
            styles,
            node_style,
            abs_y,
            fragment.height,
            parent_slot,
            parent_y,
            parent_h,
            viewport,
            port,
        );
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
    let child_clip = if dom_slot.is_some() && dom_slot == page_source {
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
    emit_inline_run_boxes(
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

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_inline_run_boxes(
    runs: &[InlineRun],
    inline_owned: &std::collections::HashSet<u32>,
    dom: &SlabDom,
    styles: &StyleMap,
    default_style: &ComputedStyle,
    abs_x: f32,
    abs_y: f32,
    my_slot: Option<u32>,
    next_offset_parent: Option<u32>,
    child_clip: Option<Rect>,
    node_layer: HitLayer,
    node_z: i32,
    node_inert: bool,
    node_sensitive: bool,
    paint_order: &mut u32,
    boxes: &mut Vec<LayoutBox>,
) {
    for run in runs {
        let Some(tslot) = dom.get(run.slot_index) else {
            continue;
        };
        if !matches!(tslot.kind, crate::dom::NodeKind::Text(_)) {
            continue;
        }
        let tstyle = styles
            .get(&run.slot_index)
            .or_else(|| {
                (tslot.parent != crate::dom::NO_NODE)
                    .then(|| styles.get(&tslot.parent))
                    .flatten()
            })
            .unwrap_or(default_style);
        let run_bounds = Rect {
            x: abs_x + run.x,
            y: abs_y + run.y,
            width: run.width,
            height: run.height,
        };
        let run_inert = node_inert || has_dom_ancestor_inert_or_disabled(dom, run.slot_index);
        let run_sensitive = node_sensitive || tstyle.webkit_text_security;
        let mut text_parent_slot = my_slot;
        if tslot.parent != crate::dom::NO_NODE
            && Some(tslot.parent) != my_slot
            && let Some(pslot) = dom.get(tslot.parent)
            && matches!(pslot.kind, crate::dom::NodeKind::Element { .. })
        {
            if !inline_owned.contains(&tslot.parent) {
                let pstyle = styles.get(&tslot.parent).unwrap_or(default_style);
                boxes.push(LayoutBox {
                    slot_index: tslot.parent,
                    slot_generation: pslot.generation,
                    parent_slot: my_slot,
                    offset_parent_slot: next_offset_parent,
                    bounds: run_bounds,
                    clip_rect: child_clip,
                    layer: node_layer,
                    z_index: node_z,
                    paint_order: *paint_order,
                    visible: pstyle.visibility == Visibility::Visible,
                    pointer_events_none: pstyle.pointer_events_none,
                    is_text: false,
                    is_pseudo: false,
                    inert_or_disabled: run_inert,
                    is_sensitive: run_sensitive,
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
            text_parent_slot = Some(tslot.parent);
        }
        boxes.push(LayoutBox {
            slot_index: run.slot_index,
            slot_generation: tslot.generation,
            parent_slot: text_parent_slot,
            offset_parent_slot: next_offset_parent,
            bounds: run_bounds,
            clip_rect: child_clip,
            layer: node_layer,
            z_index: node_z,
            paint_order: *paint_order,
            visible: tstyle.visibility == Visibility::Visible,
            pointer_events_none: tstyle.pointer_events_none,
            is_text: true,
            is_pseudo: false,
            inert_or_disabled: run_inert,
            is_sensitive: run_sensitive,
            is_sticky: false,
            is_fixed: false,
            background: None,
            color: run.color.or(tstyle.color),
            border_color: None,
            border_width: 0.0,
            border_radius: 0.0,
            font_size: run.font_size,
            opacity: run.opacity,
            effects: None,
        });
        *paint_order = paint_order.saturating_add(1);
    }
}
