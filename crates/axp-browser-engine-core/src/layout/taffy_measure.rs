//! Taffy leaf text, pseudo-element, and inline-group measurement callbacks and pseudo style translation.

use std::cell::RefCell;

use taffy::{AvailableSpace, Dimension, Size};

use crate::css::{
    ComputedStyle, ContentItem, ContentValue, Display, Length, Position, StyleMap, TextTransform,
    apply_text_transform,
};
use crate::dom::{NodeKind, SlabDom};
use crate::images::DecodedImageCache;
use crate::shaping_metrics::VariableAxisConfig;

use super::inline_flow::measure_inline_group_node_with_resources;
use super::layout_arena::{CalcTable, LayoutNodeCtx};
use super::taffy_bridge::{LayoutFontResolver, finite_or};
use super::taffy_extract::{map_grid_placement, to_inset, to_size_limit};
use super::taffy_style::{
    FontRefCache, apply_box_edges_with_borders, cached_bundled_font, used_ratio,
};
use super::text_measure::{
    TextLayoutProps, measure_line_width_with_props, measure_text_block_with_props,
};
use super::tree::Viewport;

/// Return `true` when any styled element requires `taffy_bridge` sizing, writing mode,
/// block alignment, or pseudo-element box generation.
pub(super) fn requires_taffy_for_sizing(styles: &StyleMap) -> bool {
    styles.has_pseudo_boxes()
        || styles.values().any(|s| {
            s.display != Display::None
                && (s.is_size_contained()
                    || s.contain_intrinsic_width != crate::css::ContainIntrinsicAxis::None
                    || s.contain_intrinsic_height != crate::css::ContainIntrinsicAxis::None
                    || s.intrinsic_size_for(0) != ComputedStyle::INTRINSIC_NONE
                    || s.intrinsic_size_for(3) != ComputedStyle::INTRINSIC_NONE
                    || s.writing_mode.is_vertical()
                    || super::taffy_block_align::needs_block_alignment_taffy(s))
        })
}

/// Translate a `::before` or `::after` pseudo-element [`ComputedStyle`] into a `taffy::Style`.
pub(super) fn translate_pseudo_style(
    style: &ComputedStyle,
    parent_display: Display,
    parent_vertical: bool,
    viewport: Viewport,
    calc: &mut CalcTable,
) -> taffy::Style {
    let display = match style.display {
        Display::None | Display::Contents => taffy::Display::None,
        Display::Flex | Display::TableRow => taffy::Display::Flex,
        Display::Grid => taffy::Display::Grid,
        Display::FlowRoot => taffy::Display::FlowRoot,
        Display::Block | Display::Inline | Display::Table | Display::TableCell => {
            taffy::Display::Block
        }
    };
    let position = match style.position {
        Position::Absolute => taffy::Position::Absolute,
        Position::Fixed => taffy::Position::Fixed,
        Position::Relative => taffy::Position::Relative,
        _ => taffy::Position::Static,
    };
    let inset = if position.is_out_of_flow() {
        taffy::Rect {
            left: to_inset(style.left, viewport, calc),
            right: to_inset(style.right, viewport, calc),
            top: to_inset(style.top, viewport, calc),
            bottom: to_inset(style.bottom, viewport, calc),
        }
    } else {
        taffy::Rect::auto()
    };
    let mut out = taffy::Style {
        display,
        position,
        inset,
        box_sizing: if style.border_box_sizing {
            taffy::BoxSizing::BorderBox
        } else {
            taffy::BoxSizing::ContentBox
        },
        size: Size {
            width: resolve_pseudo_dim(style.width, style.intrinsic_size_for(0), viewport, calc),
            height: resolve_pseudo_dim(style.height, style.intrinsic_size_for(3), viewport, calc),
        },
        min_size: Size {
            width: to_size_limit(style.min_width, viewport, calc),
            height: to_size_limit(style.min_height, viewport, calc),
        },
        max_size: Size {
            width: to_size_limit(style.max_width, viewport, calc),
            height: to_size_limit(style.max_height, viewport, calc),
        },
        aspect_ratio: used_ratio(style, None),
        flex_grow: finite_or(style.flex_grow, 0.0).max(0.0),
        flex_shrink: finite_or(style.flex_shrink, 1.0).max(0.0),
        flex_basis: match style.flex_basis {
            Length::Auto => Dimension::auto(),
            Length::Px(px) => Dimension::length(finite_or(px, 0.0).max(0.0)),
            Length::Percent(pct) => Dimension::percent((finite_or(pct, 0.0) / 100.0).max(0.0)),
            Length::Calc { px, pct } => Dimension::calc(calc.insert(px, pct, true)),
            other => other
                .resolve_viewport_px(viewport.width, viewport.height)
                .map_or_else(Dimension::auto, |vp| Dimension::length(vp.max(0.0))),
        },
        grid_column: map_grid_placement(if parent_display == Display::Grid && parent_vertical {
            style.grid_row
        } else {
            style.grid_column
        }),
        grid_row: map_grid_placement(if parent_display == Display::Grid && parent_vertical {
            style.grid_column
        } else {
            style.grid_row
        }),
        ..Default::default()
    };
    apply_box_edges_with_borders(
        &mut out,
        style.border_sides.used_widths(),
        style.margin_lengths,
        style.padding_lengths,
        viewport,
        calc,
    );
    out
}

fn resolve_pseudo_dim(
    len: Length,
    intrinsic: u32,
    viewport: Viewport,
    calc: &mut CalcTable,
) -> Dimension {
    match intrinsic {
        ComputedStyle::INTRINSIC_MIN_CONTENT => return Dimension::min_content(),
        ComputedStyle::INTRINSIC_MAX_CONTENT => return Dimension::max_content(),
        ComputedStyle::INTRINSIC_FIT_CONTENT => return Dimension::fit_content(),
        _ => {}
    }
    match len {
        Length::Px(px) => Dimension::length(finite_or(px, 0.0).max(0.0)),
        Length::Percent(pct) => Dimension::percent((finite_or(pct, 0.0) / 100.0).max(0.0)),
        Length::Calc { px, pct } => Dimension::calc(calc.insert(px, pct, true)),
        Length::Auto => Dimension::auto(),
        other => other
            .resolve_viewport_px(viewport.width, viewport.height)
            .map_or_else(Dimension::auto, |vp| Dimension::length(vp.max(0.0))),
    }
}

fn pseudo_text_content(content: &ContentValue) -> String {
    let ContentValue::Items(items) = content else {
        return String::new();
    };
    let mut out = String::new();
    for item in items {
        if let ContentItem::String(s) = item {
            out.push_str(s);
        }
    }
    out
}

/// Measure text content, pseudo-element text, or an inline group.
/// Return `None` for nodes sized by their own style.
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
        LayoutNodeCtx::Pseudo { owner, is_before } => {
            let style = if is_before {
                styles.pseudo_before(owner)?
            } else {
                styles.pseudo_after(owner)?
            };
            let text = pseudo_text_content(&style.content);
            if text.is_empty() {
                return None;
            }
            measure_styled_text(style, &text, resolve_font, font_cache, inputs)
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
    measure_styled_text(node_style, text, resolve_font, font_cache, inputs)
}

fn measure_styled_text<'f>(
    node_style: &ComputedStyle,
    text: &str,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
    inputs: taffy::LayoutInput,
) -> Option<taffy::LayoutOutput> {
    let font_px = finite_or(node_style.font_size, 16.0).max(0.0);
    let axes = VariableAxisConfig::from_css(node_style.font_weight, node_style.font_stretch)
        .with_italic(node_style.font_italic)
        .with_optical_size(font_px);
    let custom_font = resolve_font
        .and_then(|resolver| resolver(node_style, text))
        .and_then(|bytes| font_cache.borrow_mut().get_or_parse(bytes));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pseudo_text_content_extracts_strings_only() {
        assert_eq!(pseudo_text_content(&ContentValue::Normal), "");
        assert_eq!(pseudo_text_content(&ContentValue::None), "");
        let content = ContentValue::Items(vec![
            ContentItem::String("a".to_owned()),
            ContentItem::String("b".to_owned()),
        ]);
        assert_eq!(pseudo_text_content(&content), "ab");
    }

    #[test]
    fn translate_pseudo_style_maps_dimensions_and_intrinsic_keywords() {
        let style = ComputedStyle {
            display: Display::Block,
            width: Length::Px(125.0),
            height: Length::Px(75.0),
            ..ComputedStyle::default()
        };
        let mut calc = CalcTable::default();
        let translated = translate_pseudo_style(
            &style,
            Display::Block,
            false,
            Viewport::default(),
            &mut calc,
        );
        assert_eq!(translated.display, taffy::Display::Block);
        assert_eq!(translated.size.width, Dimension::length(125.0));
        assert_eq!(translated.size.height, Dimension::length(75.0));
    }
}
