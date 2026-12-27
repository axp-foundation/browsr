//! Taffy leaf text and inline-group measurement callbacks.

use std::cell::RefCell;

use taffy::{AvailableSpace, Size};

use crate::css::{ComputedStyle, StyleMap, TextTransform, apply_text_transform};
use crate::dom::{NodeKind, SlabDom};
use crate::images::DecodedImageCache;
use crate::shaping_metrics::VariableAxisConfig;

use super::inline_flow::measure_inline_group_node_with_resources;
use super::layout_arena::LayoutNodeCtx;
use super::taffy_bridge::{LayoutFontResolver, finite_or};
use super::taffy_style::{FontRefCache, cached_bundled_font};
use super::text_measure::{
    TextLayoutProps, measure_line_width_with_props, measure_text_block_with_props,
};

/// Measure text content or an inline group. Return `None` for nodes sized by their own style.
#[allow(clippy::too_many_arguments)]
pub(super) fn measure_node<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
    inline_groups: &[Vec<u32>],
    inputs: taffy::LayoutInput,
    node_ctx: LayoutNodeCtx,
) -> Option<taffy::LayoutOutput> {
    match node_ctx {
        LayoutNodeCtx::InlineGroup(group_idx) => {
            let children = inline_groups.get(group_idx)?;
            let (w, h) = measure_inline_group_node_with_resources(
                dom,
                styles,
                images,
                base_url,
                resolve_font,
                font_cache,
                children,
                inputs,
            );
            Some(taffy::LayoutOutput::from_outer_size(Size {
                width: inputs.known_dimensions.width.unwrap_or(w),
                height: inputs.known_dimensions.height.unwrap_or(h),
            }))
        }
        LayoutNodeCtx::Slot(slot_idx) => {
            measure_text_slot(dom, styles, resolve_font, font_cache, inputs, slot_idx)
        }
    }
}

fn measure_text_slot<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
    inputs: taffy::LayoutInput,
    slot_idx: u32,
) -> Option<taffy::LayoutOutput> {
    let slot = dom.get(slot_idx)?;
    let NodeKind::Text(ref text) = slot.kind else {
        return None;
    };
    if text.trim().is_empty() {
        return None;
    }
    let default_style = ComputedStyle::default();
    let node_style = styles.get(&slot_idx).unwrap_or(&default_style);
    let font_px = finite_or(node_style.font_size, 16.0).max(0.0);
    let axes = VariableAxisConfig::from_css(node_style.font_weight, node_style.font_stretch)
        .with_italic(node_style.font_italic)
        .with_optical_size(font_px);
    let custom_font = resolve_font
        .and_then(|resolver| resolver(node_style, text))
        .and_then(|(id, bytes)| font_cache.borrow_mut().get_or_parse(id, bytes));
    let font_ref = custom_font
        .as_ref()
        .or_else(|| cached_bundled_font(node_style));
    let features: Vec<([u8; 4], u32)> = node_style
        .font_feature_settings
        .iter()
        .map(|f| (f.tag, f.value))
        .collect();
    let props = TextLayoutProps {
        line_height: node_style.line_height,
        text_transform: node_style.text_transform,
        letter_spacing: node_style.letter_spacing,
        word_spacing: node_style.word_spacing,
        text_indent: 0.0,
        features: &features,
    };
    let (measured_w, measured_h) = if inputs.known_dimensions.width.is_none()
        && matches!(inputs.available_space.width, AvailableSpace::MinContent)
    {
        let transformed = apply_text_transform(text, node_style.text_transform);
        let min_props = TextLayoutProps {
            text_transform: TextTransform::None,
            ..props
        };
        let min_w = transformed
            .split_whitespace()
            .map(|w| measure_line_width_with_props(font_ref, w, font_px, axes, min_props))
            .fold(0.0_f32, f32::max);
        let (_, h) = measure_text_block_with_props(
            font_ref,
            text,
            font_px,
            Some(min_w.max(1.0)),
            axes,
            node_style.white_space,
            props,
        );
        (
            if min_w > 0.0 {
                (min_w + 0.5).ceil()
            } else {
                0.0
            },
            h,
        )
    } else {
        let max_w = inputs
            .known_dimensions
            .width
            .or(match inputs.available_space.width {
                AvailableSpace::Definite(w) => Some(w),
                AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
            });
        measure_text_block_with_props(
            font_ref,
            text,
            font_px,
            max_w,
            axes,
            node_style.white_space,
            props,
        )
    };
    Some(taffy::LayoutOutput::from_outer_size(Size {
        width: inputs.known_dimensions.width.unwrap_or(measured_w),
        height: inputs.known_dimensions.height.unwrap_or(measured_h),
    }))
}
