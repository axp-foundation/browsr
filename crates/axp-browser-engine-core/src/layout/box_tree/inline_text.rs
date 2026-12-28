//! Text of boxes: the line of an empty editor, and the layout boxes of placed text runs.

use crate::css::{ComputedStyle, StyleMap, Visibility};
use crate::dom::SlabDom;
use crate::layout::text_measure::resolve_line_height_px;
use crate::layout::tree::{HitLayer, InlineRun, LayoutBox, Rect};
use crate::shaping_metrics::VariableAxisConfig;

use super::fc::Fragment;
use super::fc_emit::has_dom_ancestor_inert_or_disabled;
use super::sizing::FontContext;
use super::tree::{BoxId, BoxTree, HtmlLayoutHint};

/// Return the height of one line for an editor without content, else zero.
pub(super) fn editor_line_height(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    fonts: FontContext<'_>,
) -> f32 {
    if tree.html_hint(box_id) != Some(HtmlLayoutHint::EmptyEditor) {
        return 0.0;
    }
    let axes = VariableAxisConfig::from_css(style.font_weight, style.font_stretch);
    fonts.with_font(style, " ", |font, _| {
        resolve_line_height_px(font, style.font_size, axes, style.line_height)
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
