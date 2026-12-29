//! Float box placement helper shared by positioned formatting context.

use std::sync::Arc;

use crate::css::{ComputedStyle, StyleMap};

use super::block_fc::{BoxEdgesResolved, FontContext, layout_block_box_with_memo};
use super::fc::{
    AvailableSize, ConstraintSpace, FloatRect, FloatSide, FloatSpace, PlacedChild, SizingMode,
};
use super::memo::LayoutMemo;
use super::positioned_fc::OutOfFlowEntry;
use super::tree::{BoxId, BoxTree};

#[allow(clippy::too_many_arguments)]
pub(super) fn place_float_child(
    tree: &BoxTree,
    cid: BoxId,
    cstyle: &ComputedStyle,
    cedges: BoxEdgesResolved,
    side: FloatSide,
    content_w: f32,
    explicit_h: Option<f32>,
    content_x0: f32,
    content_y0: f32,
    flow_y: f32,
    is_rtl: bool,
    styles: &StyleMap,
    space: ConstraintSpace,
    floats: &mut FloatSpace,
    fonts: FontContext<'_>,
    float_oof: &mut Vec<OutOfFlowEntry>,
    memo: &mut LayoutMemo,
) -> PlacedChild {
    let fspace = ConstraintSpace {
        available_width: AvailableSize::Definite(content_w),
        available_height: explicit_h.map_or(AvailableSize::Indefinite, AvailableSize::Definite),
        pct_base_width: Some(content_w),
        pct_base_height: explicit_h,
        sizing_mode: SizingMode::FitContent,
        viewport: space.viewport,
    };
    let mut empty_floats = FloatSpace::new();
    let frag = layout_block_box_with_memo(
        tree,
        cid,
        styles,
        fspace,
        &mut empty_floats,
        fonts,
        float_oof,
        memo,
    );
    let fw = frag.width + cedges.h_margin();
    let fh = frag.height + cedges.v_margin();
    let start_y = floats
        .clear_y(cstyle.clear, flow_y, is_rtl)
        .max(floats.last_float_top());
    let (fx, fy) = floats.place_float(side, start_y, fw, fh, content_w);
    floats.push(FloatRect {
        x: fx,
        y: fy,
        width: fw,
        height: fh,
        side,
    });
    PlacedChild {
        box_id: cid,
        x: content_x0 + fx + cedges.margin[3],
        y: content_y0 + fy + cedges.margin[0],
        fragment: Arc::new(frag),
    }
}

pub(super) fn block_child_pct_height(
    box_id: BoxId,
    tree: &BoxTree,
    parent_style: &ComputedStyle,
    border: [f32; 4],
    padding: [f32; 4],
    explicit_h: Option<f32>,
    space: ConstraintSpace,
) -> Option<f32> {
    let v_bp = border[0] + border[2] + padding[0] + padding[2];
    let in_flow_definite = parent_style.float == crate::css::Float::None
        && !matches!(
            parent_style.position,
            crate::css::Position::Absolute | crate::css::Position::Fixed
        )
        && matches!(space.available_height, AvailableSize::Definite(_));
    explicit_h
        .or_else(|| (Some(box_id) == tree.root()).then_some(space.viewport.height))
        .or_else(|| {
            in_flow_definite
                .then_some(space.pct_base_height?)
                .map(|bh| (bh - v_bp).max(0.0))
        })
}
