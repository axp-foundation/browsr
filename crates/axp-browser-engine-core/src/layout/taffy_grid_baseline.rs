//! CSS Grid baseline synthesis (§10.6) and self-baseline alignment (§10.5),
//! including orthogonal writing-mode items and intrinsic track sizing adjustments.

use std::cell::RefCell;

use skrifa::MetadataProvider;
use skrifa::instance::{LocationRef, Size};

use crate::css::{
    AlignKeyword, ComputedStyle, Display, GridBoundKeyword, GridLine, GridTrack, GridTrackBound,
    GridTrackKind, Position, StyleMap, TextTransform, apply_text_transform, kind_at,
};
use crate::dom::{NodeKind, SlabDom};
use crate::shaping_metrics::VariableAxisConfig;

use super::float_layout::FloatChildRecord;
use super::taffy_bridge::{LayoutFontResolver, finite_or};
use super::taffy_style::{FontRefCache, cached_bundled_font};
use super::text_measure::{
    TextLayoutProps, ceil_inline_px, line_height_px, measure_line_width_with_props,
    measure_text_block_with_props, measure_vertical_text_block_with_props, resolve_line_height_px,
};
use super::tree::{LayoutBox, Rect};

/// Font baseline metrics resolved for one grid item's text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct BaselineMetrics {
    ascent: f32,
    descent: f32,
    line_height: f32,
}

impl BaselineMetrics {
    /// Distance from line-box top to alphabetic baseline including half-leading.
    pub(super) fn offset_from_top(self) -> f32 {
        (self.line_height - (self.ascent + self.descent)) * 0.5 + self.ascent
    }

    /// Distance from line-box left to sideways baseline in `vertical-lr` writing mode.
    pub(super) fn offset_from_left_sideways(self) -> f32 {
        (self.line_height - (self.ascent + self.descent)) * 0.5 + self.descent
    }
}

/// Run `f` with the resolved custom or bundled font ref and variable axes for `style`.
fn with_resolved_font<'f, R>(
    style: &ComputedStyle,
    sample: &str,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
    f: impl FnOnce(Option<&skrifa::FontRef<'_>>, f32, VariableAxisConfig) -> R,
) -> R {
    let px = finite_or(style.font_size, 16.0).max(0.0);
    let axes = VariableAxisConfig::from_css(style.font_weight, style.font_stretch)
        .with_italic(style.font_italic)
        .with_optical_size(px);
    let custom = resolve_font
        .and_then(|r| r(style, sample))
        .and_then(|bytes| font_cache.borrow_mut().get_or_parse(bytes));
    let font_ref = custom.as_ref().or_else(|| cached_bundled_font(style));
    f(font_ref, px, axes)
}

pub(super) fn resolve_baseline_metrics<'f>(
    style: &ComputedStyle,
    sample: &str,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
) -> BaselineMetrics {
    with_resolved_font(style, sample, resolve_font, font_cache, |font, px, axes| {
        let (fb_asc, fb_desc) = (px * 0.8, px * 0.2);
        let Some(f) = font else {
            return BaselineMetrics {
                ascent: fb_asc,
                descent: fb_desc,
                line_height: resolve_line_height_px(None, px, axes, style.line_height),
            };
        };
        let loc = axes.skrifa_location(f);
        let m = f.metrics(Size::new(px), LocationRef::from(&loc));
        let lh = resolve_line_height_px(Some(f), px, axes, style.line_height);
        BaselineMetrics {
            ascent: finite_or(m.ascent.abs(), fb_asc),
            descent: finite_or(m.descent.abs(), fb_desc),
            line_height: if lh > 0.0 {
                lh
            } else {
                line_height_px(Some(f), px, axes)
            },
        }
    })
}

pub(super) fn measure_text_extents<'f>(
    style: &ComputedStyle,
    text: &str,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
) -> (f32, f32) {
    let features: Vec<([u8; 4], u32)> = style
        .font_feature_settings
        .iter()
        .map(|f| (f.tag, f.value))
        .collect();
    let transformed = apply_text_transform(text, style.text_transform);
    let props = TextLayoutProps {
        line_height: style.line_height,
        text_transform: TextTransform::None,
        letter_spacing: style.letter_spacing,
        word_spacing: style.word_spacing,
        text_indent: 0.0,
        features: &features,
    };
    with_resolved_font(style, text, resolve_font, font_cache, |font, px, axes| {
        let min_w = transformed
            .split_whitespace()
            .map(|w| measure_line_width_with_props(font, w, px, axes, props))
            .fold(0.0_f32, f32::max);
        let max_w = measure_line_width_with_props(font, &transformed, px, axes, props).max(min_w);
        (min_w.max(0.0), max_w.max(0.0))
    })
}

/// Measure a styled text node for Taffy layout, swapping axes for vertical writing modes.
pub(super) fn measure_styled_text<'f>(
    node_style: &ComputedStyle,
    text: &str,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
    inputs: taffy::LayoutInput,
) -> Option<taffy::LayoutOutput> {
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
    let is_vertical = node_style.writing_mode.is_vertical();
    let (inline_known, inline_avail) = if is_vertical {
        (
            inputs.known_dimensions.height,
            inputs.available_space.height,
        )
    } else {
        (inputs.known_dimensions.width, inputs.available_space.width)
    };
    let (raw_inline, raw_block) =
        with_resolved_font(node_style, text, resolve_font, font_cache, |f, px, axes| {
            if inline_known.is_none() && matches!(inline_avail, taffy::AvailableSpace::MinContent) {
                let transformed = apply_text_transform(text, node_style.text_transform);
                let min_props = TextLayoutProps {
                    text_transform: TextTransform::None,
                    ..props
                };
                let min_w = transformed
                    .split_whitespace()
                    .map(|w| measure_line_width_with_props(f, w, px, axes, min_props))
                    .fold(0.0_f32, f32::max);
                let (_, h) = measure_text_block_with_props(
                    f,
                    text,
                    px,
                    Some(min_w.max(1.0)),
                    axes,
                    node_style.white_space,
                    props,
                );
                (ceil_inline_px(min_w), h)
            } else {
                let max_inline = inline_known.or(match inline_avail {
                    taffy::AvailableSpace::Definite(v) => Some(v),
                    taffy::AvailableSpace::MinContent | taffy::AvailableSpace::MaxContent => None,
                });
                if is_vertical {
                    measure_vertical_text_block_with_props(
                        f,
                        text,
                        px,
                        max_inline,
                        axes,
                        node_style.white_space,
                        props,
                    )
                } else {
                    measure_text_block_with_props(
                        f,
                        text,
                        px,
                        max_inline,
                        axes,
                        node_style.white_space,
                        props,
                    )
                }
            }
        });
    let (measured_w, measured_h) = if is_vertical {
        (raw_block, raw_inline)
    } else {
        (raw_inline, raw_block)
    };
    Some(taffy::LayoutOutput::from_outer_size(taffy::Size {
        width: inputs.known_dimensions.width.unwrap_or(measured_w),
        height: inputs.known_dimensions.height.unwrap_or(measured_h),
    }))
}

/// Measure the collapsed space advance width for `style` using `resolve_font` when available.
pub(super) fn collapsed_space_width_with_fonts<'f>(
    style: &ComputedStyle,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
) -> f32 {
    with_resolved_font(style, " ", resolve_font, font_cache, |font, px, axes| {
        measure_line_width_with_props(font, " ", px, axes, TextLayoutProps::default()).max(0.0)
    })
}

/// Return the effective self-alignment keyword along the column (`true`) or row (`false`) axis.
pub(super) fn effective_item_align(
    grid_style: &ComputedStyle,
    item_style: &ComputedStyle,
    is_column_axis: bool,
) -> AlignKeyword {
    let (self_kw, items_kw) = if is_column_axis {
        (
            item_style.align_self.keyword,
            grid_style.align_items.keyword,
        )
    } else {
        (
            item_style.justify_self.keyword,
            grid_style.justify_items.keyword,
        )
    };
    if self_kw == AlignKeyword::Auto {
        items_kw
    } else {
        self_kw
    }
}

pub(super) fn is_any_baseline(kw: AlignKeyword) -> bool {
    matches!(kw, AlignKeyword::Baseline | AlignKeyword::LastBaseline)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TrackIntrinsicKind {
    Fixed,
    MinContent,
    MaxContent,
    FitContent,
    Flex,
    Auto,
}

pub(super) fn classify_axis_track_kind(
    grid_style: &ComputedStyle,
    is_col_prop: bool,
) -> TrackIntrinsicKind {
    let tpl = grid_style.grid_tracks.as_deref().and_then(|g| {
        if is_col_prop {
            g.col_template.as_ref()
        } else {
            g.row_template.as_ref()
        }
    });
    if let Some(t) = tpl {
        return t
            .tracks
            .iter()
            .enumerate()
            .map(|(i, tr)| classify_single_track(*tr, kind_at(&t.kinds, i)))
            .find(|&c| c != TrackIntrinsicKind::Fixed)
            .unwrap_or(TrackIntrinsicKind::Fixed);
    }
    let tracks = if is_col_prop {
        grid_style.grid_template_columns()
    } else {
        grid_style.grid_template_rows()
    };
    tracks
        .iter()
        .map(|tr| classify_single_track(*tr, GridTrackKind::Standard))
        .find(|&c| c != TrackIntrinsicKind::Fixed)
        .unwrap_or(TrackIntrinsicKind::Auto)
}

fn classify_single_track(track: GridTrack, kind: GridTrackKind) -> TrackIntrinsicKind {
    match kind {
        GridTrackKind::MinContent => TrackIntrinsicKind::MinContent,
        GridTrackKind::MaxContent => TrackIntrinsicKind::MaxContent,
        GridTrackKind::FitContentPx(_) | GridTrackKind::FitContentPercent(_) => {
            TrackIntrinsicKind::FitContent
        }
        GridTrackKind::MinMaxIntrinsic { min, max } => {
            if matches!(max, Some(GridBoundKeyword::MinContent)) {
                TrackIntrinsicKind::MinContent
            } else if matches!(max, Some(GridBoundKeyword::MaxContent))
                || matches!(min, Some(GridBoundKeyword::MaxContent))
            {
                TrackIntrinsicKind::MaxContent
            } else {
                TrackIntrinsicKind::Auto
            }
        }
        GridTrackKind::Standard => match track {
            GridTrack::Px(_) => TrackIntrinsicKind::Fixed,
            GridTrack::Fr(_) => TrackIntrinsicKind::Flex,
            GridTrack::Auto => TrackIntrinsicKind::Auto,
            GridTrack::MinMax { max, .. } => match max {
                GridTrackBound::Fr(_) => TrackIntrinsicKind::Flex,
                GridTrackBound::Auto => TrackIntrinsicKind::Auto,
                GridTrackBound::Px(_) | GridTrackBound::Percent(_) => TrackIntrinsicKind::Fixed,
            },
        },
    }
}

/// Return `true` when `grid_style` has at least one intrinsic or auto track on the requested axis.
#[allow(dead_code)]
pub(super) fn has_intrinsic_track(grid_style: &ComputedStyle, is_column_axis: bool) -> bool {
    classify_axis_track_kind(grid_style, !is_column_axis) != TrackIntrinsicKind::Fixed
}

/// Return `true` when a grid container needs post-extract self-baseline alignment.
pub(super) fn needs_grid_baseline_alignment(
    grid_style: &ComputedStyle,
    styles: &StyleMap,
    child_slots: &[Option<u32>],
) -> bool {
    if grid_style.display != Display::Grid {
        return false;
    }
    let (mut count, mut has_bl) = (0usize, false);
    for slot_idx in child_slots.iter().copied().flatten() {
        let Some(cs) = styles.get(&slot_idx) else {
            continue;
        };
        if matches!(cs.position, Position::Absolute | Position::Fixed) {
            continue;
        }
        count += 1;
        has_bl |= is_any_baseline(effective_item_align(grid_style, cs, true))
            || is_any_baseline(effective_item_align(grid_style, cs, false));
    }
    count >= 2 && has_bl
}

pub(super) fn find_item_text(
    dom: &SlabDom,
    styles: &StyleMap,
    slot_idx: u32,
    last: bool,
) -> Option<String> {
    let slot = dom.get(slot_idx)?;
    let children: Vec<u32> = if last {
        slot.children.iter().rev().copied().collect()
    } else {
        slot.children.clone()
    };
    for cid in children {
        let Some(child) = dom.get(cid) else { continue };
        match &child.kind {
            NodeKind::Text(t) if !t.trim().is_empty() => return Some(t.trim().to_owned()),
            NodeKind::Element { .. } => {
                let oof = styles
                    .get(&cid)
                    .is_some_and(|s| matches!(s.position, Position::Absolute | Position::Fixed));
                if !oof && let Some(found) = find_item_text(dom, styles, cid, last) {
                    return Some(found);
                }
            }
            _ => {}
        }
    }
    None
}

pub(super) fn infer_track_index(explicit: GridLine, pos: f32, clusters: &mut Vec<f32>) -> i16 {
    if !clusters.iter().any(|&c| (c - pos).abs() < 0.5) {
        clusters.push(pos);
        clusters.sort_by(f32::total_cmp);
    }
    if let GridLine::Line(n) = explicit
        && n >= 1
    {
        return n;
    }
    clusters
        .iter()
        .position(|&c| (c - pos).abs() < 0.5)
        .map_or(1, |i| (i + 1) as i16)
}

struct GridBaselineCandidate {
    dom_idx: usize,
    row_start: i16,
    col_start: i16,
    order: i32,
    participates: bool,
    slot_idx: u32,
    bounds: Rect,
}

fn collect_grid_baseline_candidates(
    grid_slot: u32,
    grid_style: &ComputedStyle,
    rec: &FloatChildRecord,
    styles: &StyleMap,
    boxes: &[LayoutBox],
    vertical: bool,
    last: bool,
) -> Vec<GridBaselineCandidate> {
    let (mut row_clusters, mut col_clusters, mut items) = (Vec::new(), Vec::new(), Vec::new());
    for b in boxes
        .get(rec.start_idx + 1..rec.end_idx)
        .into_iter()
        .flatten()
    {
        if b.parent_slot != Some(grid_slot) {
            continue;
        }
        let Some(cs) = styles.get(&b.slot_index) else {
            continue;
        };
        if matches!(cs.position, Position::Absolute | Position::Fixed) {
            continue;
        }
        let (rp, cp) = if vertical {
            (b.bounds.x, b.bounds.y)
        } else {
            (b.bounds.y, b.bounds.x)
        };
        let row_start = infer_track_index(cs.grid_row.start, rp, &mut row_clusters);
        let col_start = infer_track_index(cs.grid_column.start, cp, &mut col_clusters);
        let kw = effective_item_align(grid_style, cs, true);
        let participates = if last {
            kw == AlignKeyword::LastBaseline
        } else {
            kw == AlignKeyword::Baseline
        };
        items.push(GridBaselineCandidate {
            dom_idx: items.len(),
            row_start,
            col_start,
            order: cs.order,
            participates,
            slot_idx: b.slot_index,
            bounds: b.bounds,
        });
    }
    items
}

/// Compute a grid container's first or last baseline offset from its margin-start edge per CSS Grid §10.6.
///
/// Horizontal grids measure from `margin-top`; `vertical-lr` from `margin-left`; `vertical-rl` from `margin-right`.
#[allow(clippy::too_many_arguments)]
pub(super) fn grid_baseline_from_margin_start<'f>(
    grid_slot: u32,
    grid_style: &ComputedStyle,
    grid_box: Rect,
    rec: &FloatChildRecord,
    styles: &StyleMap,
    boxes: &[LayoutBox],
    last: bool,
    dom: &SlabDom,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
) -> f32 {
    let vertical = grid_style.writing_mode.is_vertical();
    let is_vrl = grid_style.writing_mode.is_block_rtl();
    let (m_start, m_end, grid_size, grid_origin) = match (vertical, is_vrl) {
        (true, true) => (
            finite_or(grid_style.margin.right, 0.0),
            finite_or(grid_style.margin.left, 0.0),
            grid_box.width,
            grid_box.x,
        ),
        (true, false) => (
            finite_or(grid_style.margin.left, 0.0),
            finite_or(grid_style.margin.right, 0.0),
            grid_box.width,
            grid_box.x,
        ),
        (false, _) => (
            finite_or(grid_style.margin.top, 0.0),
            finite_or(grid_style.margin.bottom, 0.0),
            grid_box.height,
            grid_box.y,
        ),
    };
    let items =
        collect_grid_baseline_candidates(grid_slot, grid_style, rec, styles, boxes, vertical, last);
    let fallback = m_start + grid_size + m_end;
    let target_row = if last {
        items.iter().map(|it| it.row_start).max()
    } else {
        items.iter().map(|it| it.row_start).min()
    };
    let Some(row) = target_row else {
        return fallback;
    };
    let row_items: Vec<_> = items.into_iter().filter(|it| it.row_start == row).collect();
    let has_part = row_items.iter().any(|it| it.participates);
    let filtered = row_items
        .into_iter()
        .filter(|it| !has_part || it.participates);
    let chosen = if last {
        filtered.max_by_key(|it| (it.col_start, it.order, it.dom_idx))
    } else {
        filtered.min_by_key(|it| (it.col_start, it.order, it.dom_idx))
    };
    let (Some(it), true) = (chosen, true) else {
        return fallback;
    };
    let Some(cs) = styles.get(&it.slot_idx) else {
        return fallback;
    };
    let item_bl = compute_item_baseline_offset(
        dom,
        styles,
        it.slot_idx,
        cs,
        it.bounds,
        vertical,
        last,
        resolve_font,
        font_cache,
    );
    let rel_start = match (vertical, is_vrl) {
        (true, true) => (grid_origin + grid_size) - (it.bounds.x + it.bounds.width),
        (true, false) => it.bounds.x - grid_origin,
        (false, _) => it.bounds.y - grid_origin,
    };
    m_start + rel_start + item_bl
}

#[allow(clippy::too_many_arguments)]
fn compute_item_baseline_offset<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    slot_idx: u32,
    item_style: &ComputedStyle,
    bounds: Rect,
    grid_vertical: bool,
    last: bool,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
) -> f32 {
    let borders = item_style.border_sides.used_widths();
    let pad = item_style.padding;
    let text = find_item_text(dom, styles, slot_idx, last);
    if grid_vertical {
        if let Some(txt) = text
            && item_style.writing_mode.is_vertical()
        {
            let m = resolve_baseline_metrics(item_style, &txt, resolve_font, font_cache);
            let inset = if item_style.writing_mode.is_block_rtl() {
                borders[1] + finite_or(pad.right, 0.0).max(0.0)
            } else {
                borders[3] + finite_or(pad.left, 0.0).max(0.0)
            };
            return inset + m.offset_from_left_sideways();
        }
        return bounds.width;
    }
    if let Some(txt) = text
        && !item_style.writing_mode.is_vertical()
    {
        let m = resolve_baseline_metrics(item_style, &txt, resolve_font, font_cache);
        if last {
            let inset_b = borders[2] + finite_or(pad.bottom, 0.0).max(0.0);
            return (bounds.height - inset_b - (m.line_height - m.offset_from_top()).max(0.0))
                .max(0.0);
        }
        return borders[0] + finite_or(pad.top, 0.0).max(0.0) + m.offset_from_top();
    }
    bounds.height
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::{Viewport, compute_layout};

    fn find_box(html: &str, id: &str) -> Rect {
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        let slot = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some(id))
            .expect("slot");
        tree.get(slot).expect("box").bounds
    }

    #[test]
    fn grid_baseline_004_last_baseline_excluded_and_empty_grid_synthesized() {
        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; }
            .container { border: 5px solid; width: 470px; font: 10px/1 sans-serif; }
            .grid { display: inline-grid; grid-template-columns: 50px 50px; width: 150px; position: relative; }
            .twoRows { grid-template-rows: 50px 50px; }
            .empty { border-style: solid; margin: 15px 0 30px; border-width: 5px 0 10px; padding: 10px 0 20px; }
            .firstRowFirstColumn { grid-column: 1; grid-row: 1; }
            .bothRowFirstColumn { grid-row: 1 / -1; grid-column: 1; margin-top: 10px; margin-bottom: 10px; }
            .firstRowBothColumn { grid-row: 1; grid-column: 1 / -1; margin-top: 15px; margin-bottom: 15px; }
            .style2 { border-width: 10px 0 5px; padding: 20px 0 10px; margin-top: 10px; }
        </style></head><body>
            <div id="ct" class="container">
                <div id="g1" class="grid twoRows">
                    <div class="firstRowFirstColumn"></div>
                    <div class="firstRowBothColumn"></div>
                    <div class="bothRowFirstColumn style2" style="align-self: last baseline"></div>
                </div>
                <div id="g2" class="grid twoRows">
                    <div class="bothRowFirstColumn"></div>
                    <div class="firstRowFirstColumn"></div>
                    <div class="firstRowBothColumn"></div>
                </div>
                <div id="g3" class="grid empty twoRows"></div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        let get = |id: &str| {
            let slot = (0..dom.len() as u32)
                .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some(id))
                .expect("slot");
            tree.get(slot).expect("box").bounds
        };
        assert_eq!(get("ct").height, 250.0);
        assert!((get("g1").y - 145.0).abs() < 0.5);
        assert!((get("g2").y - 105.0).abs() < 0.5);
        assert!((get("g3").y - 20.0).abs() < 0.5);
    }

    #[test]
    fn grid_baseline_004_empty_first_row_falls_back_to_second_row() {
        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; }
            .container { border: 5px solid; width: 470px; font: 10px/1 sans-serif; }
            .grid { display: inline-grid; grid-template-columns: 50px 50px; width: 150px; position: relative; }
            .twoRows { grid-template-rows: 50px 50px; }
            .threeRows { grid-template-rows: 50px 50px 50px; }
            .empty { border-style: solid; margin: 15px 0 30px; border-width: 5px 0 10px; padding: 10px 0 20px; }
            .style3 { border-width: 10px 0 20px; padding: 5px 0 10px; margin-top: 20px; }
            .firstRowFirstColumn { grid-column: 1; grid-row: 1; }
            .secondRowFirstColumn { grid-column: 1; grid-row: 2; }
            .secondRowSecondColumn { grid-column: 2; grid-row: 2; margin-top: 10px; margin-bottom: 10px; }
            .secondRowBothColumn { grid-row: 2; grid-column: 1 / -1; margin-top: 15px; margin-bottom: 15px; }
            .thirdRowFirstColumn { grid-column: 1; grid-row: 3; }
            .thirdRowSecondColumn { grid-column: 2; grid-row: 3; }
        </style></head><body>
            <div id="ct" class="container">
                <div id="g1" class="grid twoRows"><div class="firstRowFirstColumn"></div></div>
                <div id="g2" class="grid threeRows">
                    <div class="thirdRowFirstColumn"></div>
                    <div class="secondRowBothColumn"></div>
                    <div class="secondRowSecondColumn style3" style="align-self: baseline"></div>
                </div>
                <div id="g3" class="grid empty threeRows">
                    <div class="thirdRowSecondColumn"></div>
                    <div class="secondRowFirstColumn"></div>
                    <div class="secondRowBothColumn"></div>
                </div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        let get = |id: &str| {
            let slot = (0..dom.len() as u32)
                .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some(id))
                .expect("slot");
            tree.get(slot).expect("box").bounds
        };
        assert_eq!(get("ct").height, 250.0);
        assert!((get("g1").y - 85.0).abs() < 0.5);
        assert!((get("g2").y - 60.0).abs() < 0.5);
        assert!((get("g3").y - 20.0).abs() < 0.5);
    }

    #[test]
    fn grid_baseline_004_spanning_and_align_self_baseline_override() {
        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; }
            .container { border: 5px solid; width: 470px; font: 10px/1 sans-serif; }
            .grid { display: inline-grid; grid-template-columns: 50px 50px; width: 150px; position: relative; }
            .twoRows { grid-template-rows: 50px 50px; }
            .firstRowFirstColumn { grid-column: 1; grid-row: 1; }
            .bothRowFirstColumn { grid-row: 1 / -1; grid-column: 1; margin-top: 10px; margin-bottom: 10px; }
            .firstRowBothColumn { grid-row: 1; grid-column: 1 / -1; margin-top: 15px; margin-bottom: 15px; }
        </style></head><body>
            <div id="ct" class="container">
                <div id="g1" class="grid twoRows">
                    <div class="firstRowFirstColumn"></div>
                    <div class="firstRowBothColumn" style="align-self: baseline; width: 100px; height: 20px;"></div>
                    <div class="bothRowFirstColumn"></div>
                </div>
                <div id="g2" class="grid twoRows">
                    <div class="bothRowFirstColumn" style="align-self: last baseline"></div>
                    <div class="firstRowFirstColumn" style="align-self: baseline; width: 50px; height: 50px;"></div>
                    <div class="firstRowBothColumn"></div>
                </div>
                <div id="g3" class="grid twoRows">
                    <div class="firstRowBothColumn"></div>
                    <div class="firstRowFirstColumn"></div>
                    <div class="bothRowFirstColumn" style="align-self: baseline; width: 40px; height: 80px;"></div>
                </div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        let get = |id: &str| {
            let slot = (0..dom.len() as u32)
                .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some(id))
                .expect("slot");
            tree.get(slot).expect("box").bounds
        };
        assert_eq!(get("ct").height, 165.0);
        assert!((get("g1").y - 60.0).abs() < 0.5);
        assert!((get("g2").y - 45.0).abs() < 0.5);
        assert!((get("g3").y - 5.0).abs() < 0.5);
    }

    #[test]
    fn vertical_grid_empty_baseline_synthesizes_margin_box_size() {
        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; }
            #g { display: inline-grid; writing-mode: vertical-lr; width: 60px; height: 80px; margin: 10px 20px; }
        </style></head><body><div id="g"></div></body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, Viewport::default());
        let slot = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("g"))
            .expect("slot");
        let gs = styles.get(&slot).expect("style");
        let gb = tree.get(slot).expect("box").bounds;
        let rec = FloatChildRecord {
            start_idx: 0,
            end_idx: 1,
            slot_idx: slot,
            is_out_of_flow: false,
        };
        let cache = RefCell::new(FontRefCache::new());
        let bl = grid_baseline_from_margin_start(
            slot,
            gs,
            gb,
            &rec,
            &styles,
            &[],
            false,
            &dom,
            None,
            &cache,
        );
        assert!((bl - 100.0).abs() < 0.5);
    }

    #[test]
    fn has_intrinsic_track_classifies_all_grid_track_kinds() {
        let style_for = |css: &str| {
            let html = format!(
                r#"<!doctype html><html><head><style>#g {{ display: grid; {css} }}</style></head><body><div id="g"></div></body></html>"#
            );
            let dom = parse_html_chunked(&html);
            let styles = compute_styles(&dom);
            let slot = (0..dom.len() as u32)
                .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("g"))
                .expect("slot");
            styles.get(&slot).expect("style").clone()
        };
        assert!(!has_intrinsic_track(
            &style_for("grid-template-rows: 100px 100px;"),
            true
        ));
        assert!(has_intrinsic_track(
            &style_for("grid-template-rows: min-content;"),
            true
        ));
        assert!(has_intrinsic_track(
            &style_for("grid-template-rows: max-content;"),
            true
        ));
        assert!(has_intrinsic_track(
            &style_for("grid-template-rows: fit-content(100px);"),
            true
        ));
        assert!(has_intrinsic_track(
            &style_for("grid-template-rows: 1fr;"),
            true
        ));
        assert!(has_intrinsic_track(
            &style_for("grid-template-columns: min-content;"),
            false
        ));
    }

    #[test]
    fn cyclic_baseline_horizontal_grid_with_vertical_lr_item_aligns() {
        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; }
            .g { display: inline-grid; align-items: baseline; grid-template-columns: 100px 100px; grid-template-rows: min-content; font: 15px/1 sans-serif; }
            .a { grid-column: 1; grid-row: 1; font-size: 50px; padding-bottom: 25px; }
            .b { grid-column: 2; grid-row: 1; writing-mode: vertical-lr; }
            .c { grid-column: span 2; height: 25px; }
        </style></head><body>
            <div class="g">
                <div id="a" class="a">É</div>
                <div id="b" class="b">ÉÉ É ÉÉ ÉÉÉÉ É ÉÉ ÉÉÉ ÉÉ É</div>
                <div id="c" class="c"></div>
            </div>
        </body></html>"#;
        let a = find_box(html, "a");
        let b = find_box(html, "b");
        let c = find_box(html, "c");
        assert!(a.y > b.y, "a.y={} should shift down to align with b", a.y);
        assert!(c.y >= b.height - 1.0, "b.height={} c.y={}", b.height, c.y);
    }

    #[test]
    fn cyclic_baseline_row_axis_and_vertical_grid_do_not_collapse() {
        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; }
            .g { display: inline-grid; justify-items: baseline; grid-template-rows: 100px 100px; grid-template-columns: min-content; font: 15px/1 sans-serif; }
            .a { grid-column: 1; grid-row: 1; font-size: 50px; writing-mode: vertical-lr; padding-left: 25px; }
            .b { grid-column: 1; grid-row: 2; }
            .c { grid-row: 1 / span 2; width: 25px; }
        </style></head><body>
            <div class="g">
                <div id="a" class="a">É</div>
                <div id="b" class="b">ÉÉ É ÉÉ ÉÉÉÉ É ÉÉ ÉÉÉ ÉÉ É</div>
                <div id="c" class="c"></div>
            </div>
        </body></html>"#;
        let a = find_box(html, "a");
        let b = find_box(html, "b");
        let c = find_box(html, "c");
        assert!(b.x > a.x, "b.x={} should shift right of a.x={}", b.x, a.x);
        assert!(c.x >= b.x, "c.x={} should follow column 1", c.x);
    }

    /// Build a minimal `1000`-upem SFNT matching Ahem metrics for `'X'` (advance `1000`).
    fn synthetic_ahem_sfnt() -> Vec<u8> {
        fn push_u16(b: &mut Vec<u8>, v: u16) {
            b.extend_from_slice(&v.to_be_bytes());
        }
        fn push_u32(b: &mut Vec<u8>, v: u32) {
            b.extend_from_slice(&v.to_be_bytes());
        }
        let mut head = vec![0u8; 54];
        head[18..20].copy_from_slice(&1000u16.to_be_bytes());
        let mut hhea = vec![0u8; 36];
        hhea[34..36].copy_from_slice(&2u16.to_be_bytes());
        let mut maxp = Vec::new();
        push_u32(&mut maxp, 0x0001_0000);
        push_u16(&mut maxp, 2);
        let mut hmtx = Vec::new();
        for adv in [1000u16, 1000u16] {
            push_u16(&mut hmtx, adv);
            push_u16(&mut hmtx, 0);
        }
        let mut sub = Vec::new();
        push_u16(&mut sub, 4);
        push_u16(&mut sub, 32);
        push_u16(&mut sub, 0);
        push_u16(&mut sub, 4);
        push_u16(&mut sub, 4);
        push_u16(&mut sub, 1);
        push_u16(&mut sub, 0);
        push_u16(&mut sub, b'X' as u16);
        push_u16(&mut sub, 0xFFFF);
        push_u16(&mut sub, 0);
        push_u16(&mut sub, b'X' as u16);
        push_u16(&mut sub, 0xFFFF);
        push_u16(&mut sub, 1u16.wrapping_sub(b'X' as u16));
        push_u16(&mut sub, 1);
        push_u16(&mut sub, 0);
        push_u16(&mut sub, 0);
        let mut cmap = Vec::new();
        push_u16(&mut cmap, 0);
        push_u16(&mut cmap, 1);
        push_u16(&mut cmap, 3);
        push_u16(&mut cmap, 1);
        push_u32(&mut cmap, 12);
        cmap.extend_from_slice(&sub);
        let mut tables = vec![
            (*b"cmap", cmap),
            (*b"head", head),
            (*b"hhea", hhea),
            (*b"hmtx", hmtx),
            (*b"maxp", maxp),
        ];
        tables.sort_by_key(|(t, _)| *t);
        let mut sfnt = Vec::new();
        push_u32(&mut sfnt, 0x0001_0000);
        push_u16(&mut sfnt, tables.len() as u16);
        push_u16(&mut sfnt, 64);
        push_u16(&mut sfnt, 2);
        push_u16(&mut sfnt, (tables.len() as u16) * 16 - 64);
        let mut off = 12 + tables.len() * 16;
        for (tag, data) in &tables {
            sfnt.extend_from_slice(tag);
            push_u32(&mut sfnt, 0);
            push_u32(&mut sfnt, off as u32);
            push_u32(&mut sfnt, data.len() as u32);
            off += (data.len() + 3) & !3;
        }
        for (_, data) in tables {
            sfnt.extend_from_slice(&data);
            while sfnt.len() % 4 != 0 {
                sfnt.push(0);
            }
        }
        sfnt
    }

    #[test]
    fn abspos_orthogonal_ahem_25px_height_rounds_to_50() {
        let sfnt = synthetic_ahem_sfnt();
        let html = r#"<!doctype html><html><head><style>
            .grid {
                display: grid;
                grid: 150px 100px / 200px 300px;
                margin: 1px 2px 3px 4px;
                padding: 20px 15px 10px 5px;
                border-width: 9px 3px 12px 6px;
                border-style: solid;
                width: 550px;
                height: 400px;
                position: relative;
                font: 25px/1 Ahem;
            }
            .item { grid-area: 1 / 1; }
            .abspos { position: absolute; display: inline; left: 25px; bottom: 40px; }
            .orthogonal { writing-mode: vertical-lr; }
        </style></head><body>
            <div class="grid">
                <div class="item">X<br>XX<div id="abs" class="abspos orthogonal">XX</div></div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let resolver = |_: &ComputedStyle, _: &str| -> Option<&[u8]> { Some(sfnt.as_slice()) };
        let tree = super::super::compute_layout_with_resources(
            &dom,
            &styles,
            Viewport::default(),
            None,
            None,
            Some(&resolver),
        );
        let slot = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("abs"))
            .expect("slot");
        let b = tree.get(slot).expect("box").bounds;
        assert!(
            (b.height - 50.0).abs() < 0.01,
            "expected height 50, got {}",
            b.height
        );
        assert!(
            (b.width - 25.0).abs() < 0.01,
            "expected width 25, got {}",
            b.width
        );
    }
}
