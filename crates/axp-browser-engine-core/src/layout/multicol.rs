//! Multi-column container geometry (CSS Multi-column Layout Level 1 §3.4) and balancing.

/// Default `column-gap: normal` value in CSS pixels (`1em` at default `16px` font size).
pub const DEFAULT_NORMAL_COLUMN_GAP: f32 = 16.0;

/// Resolved input configuration for multi-column layout.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MulticolConfig {
    /// Explicit `column-count` (`None` = `auto`).
    pub column_count: Option<u32>,
    /// Explicit `column-width` in CSS px (`None` = `auto`).
    pub column_width: Option<f32>,
    /// Resolved `column-gap` in CSS px (`>= 0.0`).
    pub column_gap: f32,
    /// Used `column-rule` stroke width in CSS px (`>= 0.0`).
    pub rule_width: f32,
    /// Whether `column-rule` paints visibly (`style` is neither `none` nor `hidden`).
    pub rule_visible: bool,
    /// Whether to balance column heights (`column-fill: balance`).
    pub balance: bool,
    /// Definite container block-size limit, if specified.
    pub max_height: Option<f32>,
}

impl Default for MulticolConfig {
    fn default() -> Self {
        Self {
            column_count: None,
            column_width: None,
            column_gap: DEFAULT_NORMAL_COLUMN_GAP,
            rule_width: 0.0,
            rule_visible: false,
            balance: true,
            max_height: None,
        }
    }
}

/// Geometry of a single vertical `column-rule` divider centered in a column gap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColumnRuleRect {
    /// Left edge of the rule rectangle.
    pub x: f32,
    /// Top edge of the rule rectangle.
    pub y: f32,
    /// Rule width in CSS pixels.
    pub width: f32,
    /// Rule height in CSS pixels.
    pub height: f32,
}

/// Resolved column count, column width, and gap for a multi-column container.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColumnGeometry {
    /// Resolved number of columns (`>= 1`).
    pub count: u32,
    /// Used inline width of each column in CSS px (`>= 0.0`).
    pub width: f32,
    /// Used inline gap between adjacent columns in CSS px (`>= 0.0`).
    pub gap: f32,
    /// Container inline width used for resolution.
    pub available_width: f32,
}

impl ColumnGeometry {
    /// Return the left coordinate of column `col_index` relative to `origin_x`.
    #[must_use]
    pub fn column_x(&self, col_index: u32, origin_x: f32) -> f32 {
        origin_x + col_index as f32 * (self.width + self.gap)
    }

    /// Build `column-rule` rectangles for a segment starting at `(origin_x, segment_y)`.
    #[must_use]
    pub fn build_rule_rects(
        &self,
        origin_x: f32,
        segment_y: f32,
        segment_height: f32,
        used_columns: u32,
        config: MulticolConfig,
    ) -> Vec<ColumnRuleRect> {
        let rw = if config.rule_visible && config.rule_width.is_finite() {
            config.rule_width.max(0.0)
        } else {
            0.0
        };
        let cols = used_columns.min(self.count);
        if rw <= 0.0 || segment_height <= 0.0 || cols < 2 {
            return Vec::new();
        }
        let mut rects = Vec::with_capacity(cols.saturating_sub(1) as usize);
        for i in 0..cols.saturating_sub(1) {
            let gap_start = self.column_x(i, origin_x) + self.width;
            let rule_x = gap_start + (self.gap - rw) * 0.5;
            rects.push(ColumnRuleRect {
                x: rule_x,
                y: segment_y,
                width: rw,
                height: segment_height,
            });
        }
        rects
    }
}

/// Resolve `column-count` and `column-width` per CSS Multi-column Layout Level 1 §3.4.
#[must_use]
pub fn resolve_column_geometry(available_width: f32, config: MulticolConfig) -> ColumnGeometry {
    let avail = if available_width.is_finite() {
        available_width.max(0.0)
    } else {
        0.0
    };
    let gap = if config.column_gap.is_finite() {
        config.column_gap.max(0.0)
    } else {
        DEFAULT_NORMAL_COLUMN_GAP
    };
    let norm_width = config.column_width.filter(|w| w.is_finite() && *w >= 0.0);
    let norm_count = config.column_count.map(|c| c.max(1));

    let count = match (norm_width, norm_count) {
        (None, None) => 1,
        (None, Some(c)) => c,
        (Some(cw), None) => fit_column_count(avail, cw, gap),
        (Some(cw), Some(c)) => c.min(fit_column_count(avail, cw, gap)),
    };
    let total_gap = gap * count.saturating_sub(1) as f32;
    let width = ((avail - total_gap) / count as f32).max(0.0);

    ColumnGeometry {
        count,
        width,
        gap,
        available_width: avail,
    }
}

fn fit_column_count(avail: f32, col_width: f32, gap: f32) -> u32 {
    let denom = col_width + gap;
    if denom <= 0.0 {
        return 1;
    }
    let raw = ((avail + gap) / denom).floor();
    if !raw.is_finite() || raw < 1.0 {
        1
    } else {
        raw.min(1000.0) as u32
    }
}

/// Flowable child block fed into [`layout_multicol`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColumnItem {
    /// Caller-supplied identifier (such as DOM slot index).
    pub id: u32,
    /// Block height in CSS pixels (`>= 0.0`).
    pub height: f32,
    /// Top margin in CSS pixels.
    pub margin_top: f32,
    /// Bottom margin in CSS pixels.
    pub margin_bottom: f32,
    /// Whether `column-span: all` breaks the multi-column flow across all columns.
    pub column_span_all: bool,
    /// Forced column break before this item.
    pub break_before: bool,
    /// Forced column break after this item.
    pub break_after: bool,
    /// Avoid breaking inside this item when possible.
    pub break_inside_avoid: bool,
}

/// Placed position of one [`ColumnItem`] inside a multi-column container.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColumnPlacement {
    /// Caller-supplied identifier.
    pub id: u32,
    /// Zero-based column index (`0` for spanned items; may exceed `count - 1` on overflow).
    pub column_index: u32,
    /// Left edge in container coordinates.
    pub x: f32,
    /// Top edge in container coordinates.
    pub y: f32,
    /// Assigned column width (or full `available_width` when `spanned`).
    pub width: f32,
    /// Block height in CSS pixels.
    pub height: f32,
    /// Whether this item spanned all columns.
    pub spanned: bool,
}

/// Return `true` when `style` establishes a CSS multi-column container.
#[must_use]
pub(super) fn is_multicol_container(style: &crate::css::ComputedStyle) -> bool {
    style
        .multicol
        .as_deref()
        .is_some_and(crate::css::MulticolSpec::is_multicol)
}

/// Convert a CSS [`crate::css::MulticolSpec`] into a [`MulticolConfig`] for layout.
#[must_use]
pub(super) fn config_from_spec(
    spec: &crate::css::MulticolSpec,
    max_height: Option<f32>,
) -> MulticolConfig {
    MulticolConfig {
        column_count: spec.column_count,
        column_width: spec.column_width,
        column_gap: spec.column_gap.unwrap_or(DEFAULT_NORMAL_COLUMN_GAP),
        rule_width: spec.column_rule.used_width(),
        rule_visible: spec.column_rule.style.is_visible(),
        balance: spec.column_fill == crate::css::ColumnFill::Balance,
        max_height,
    }
}

/// Reflow extracted children of a multi-column container using [`layout_multicol`].
#[allow(clippy::too_many_arguments)]
pub(super) fn reflow_multicol_children(
    parent_style: &crate::css::ComputedStyle,
    parent_box_idx: usize,
    parent_x: f32,
    parent_y: f32,
    container_w: f32,
    container_h: f32,
    styles: &crate::css::StyleMap,
    records: &[super::float_layout::FloatChildRecord],
    boxes: &mut [super::tree::LayoutBox],
) {
    let Some(spec) = parent_style.multicol.as_deref() else {
        return;
    };
    let default_style = crate::css::ComputedStyle::default();
    let bw = if parent_style.border_width.is_finite() {
        parent_style.border_width.max(0.0)
    } else {
        0.0
    };
    let start_x = parent_style.padding.left.max(0.0) + bw;
    let start_y = parent_style.padding.top.max(0.0) + bw;
    let max_h = (parent_style.height != crate::css::Length::Auto).then_some(container_h);
    let cfg = config_from_spec(spec, max_h);

    let mut items = Vec::with_capacity(records.len());
    let mut rec_indices = Vec::with_capacity(records.len());
    for (idx, rec) in records.iter().enumerate() {
        if rec.is_out_of_flow || rec.start_idx >= rec.end_idx {
            continue;
        }
        let Some(first) = boxes.get(rec.start_idx) else {
            continue;
        };
        let style = styles.get(&rec.slot_idx).unwrap_or(&default_style);
        let span_all = style
            .multicol
            .as_deref()
            .is_some_and(|m| m.column_span == crate::css::ColumnSpan::All);
        items.push(ColumnItem {
            id: idx as u32,
            height: first.bounds.height.max(0.0),
            margin_top: style.margin.top.max(0.0),
            margin_bottom: style.margin.bottom.max(0.0),
            column_span_all: span_all,
            break_before: false,
            break_after: false,
            break_inside_avoid: false,
        });
        rec_indices.push(idx);
    }

    let result = layout_multicol(start_x, start_y, container_w, cfg, &items);
    for (placement, rec_idx) in result.placements.iter().zip(rec_indices) {
        let rec = &records[rec_idx];
        let Some(first) = boxes.get(rec.start_idx) else {
            continue;
        };
        let dx = (parent_x + placement.x) - first.bounds.x;
        let dy = (parent_y + placement.y) - first.bounds.y;
        if let Some(slice) = boxes.get_mut(rec.start_idx..rec.end_idx) {
            super::float_layout::translate_boxes(slice, dx, dy);
            if let Some(b) = slice.first_mut() {
                b.bounds.width = placement.width;
            }
        }
    }

    if parent_style.height == crate::css::Length::Auto {
        let pad_b = parent_style.padding.bottom.max(0.0);
        let total_h = (start_y + result.total_height + pad_b + bw).max(0.0);
        if let Some(pbox) = boxes.get_mut(parent_box_idx) {
            pbox.bounds.height = total_h;
        }
    }
}

/// Full result of placing and balancing a multi-column flow.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnFlowResult {
    /// Resolved column geometry.
    pub geometry: ColumnGeometry,
    /// Placed items in source order.
    pub placements: Vec<ColumnPlacement>,
    /// Visible `column-rule` geometry split cleanly around `column-span: all` items.
    pub rule_rects: Vec<ColumnRuleRect>,
    /// Total height consumed from `origin_y`.
    pub total_height: f32,
}

/// Lay out `items` into multi-column segments with balancing and `column-span: all` support.
#[must_use]
pub fn layout_multicol(
    origin_x: f32,
    origin_y: f32,
    available_width: f32,
    config: MulticolConfig,
    items: &[ColumnItem],
) -> ColumnFlowResult {
    let geometry = resolve_column_geometry(available_width, config);
    let mut placements = Vec::with_capacity(items.len());
    let mut rule_rects = Vec::new();
    let mut cursor_y = origin_y;
    let mut idx = 0usize;

    while idx < items.len() {
        if items[idx].column_span_all {
            let item = items[idx];
            let mt = item.margin_top.max(0.0);
            let h = item.height.max(0.0);
            let mb = item.margin_bottom.max(0.0);
            placements.push(ColumnPlacement {
                id: item.id,
                column_index: 0,
                x: origin_x,
                y: cursor_y + mt,
                width: geometry.available_width,
                height: h,
                spanned: true,
            });
            cursor_y += mt + h + mb;
            idx += 1;
            continue;
        }
        let seg_start = idx;
        while idx < items.len() && !items[idx].column_span_all {
            idx += 1;
        }
        let seg = &items[seg_start..idx];
        let remaining_h = config
            .max_height
            .map(|mh| (origin_y + mh.max(0.0) - cursor_y).max(0.0));
        let (seg_h, used_cols) = layout_segment(
            origin_x,
            cursor_y,
            geometry,
            config.balance,
            remaining_h,
            seg,
            &mut placements,
        );
        rule_rects.extend(geometry.build_rule_rects(origin_x, cursor_y, seg_h, used_cols, config));
        cursor_y += seg_h;
    }

    ColumnFlowResult {
        geometry,
        placements,
        rule_rects,
        total_height: (cursor_y - origin_y).max(0.0),
    }
}

fn item_outer_height(item: &ColumnItem) -> f32 {
    item.margin_top.max(0.0) + item.height.max(0.0) + item.margin_bottom.max(0.0)
}

fn fits_in_columns(items: &[ColumnItem], col_count: u32, max_col_h: f32) -> bool {
    let mut col = 0u32;
    let mut y = 0.0_f32;
    for (idx, item) in items.iter().enumerate() {
        let oh = item_outer_height(item);
        if (idx > 0 && item.break_before) || (y > 0.0 && y + oh > max_col_h + 0.01) {
            col += 1;
            y = 0.0;
        }
        if col >= col_count {
            return false;
        }
        y += oh;
        if y > max_col_h + 0.01 && item.break_inside_avoid && oh > max_col_h + 0.01 {
            return false;
        }
        if item.break_after && idx + 1 < items.len() {
            col += 1;
            y = 0.0;
        }
    }
    true
}

fn balanced_column_height(items: &[ColumnItem], col_count: u32) -> f32 {
    let total: f32 = items.iter().map(item_outer_height).sum();
    if total <= 0.0 || col_count <= 1 {
        return total;
    }
    let max_single = items.iter().map(item_outer_height).fold(0.0_f32, f32::max);
    let mut lo = (total / col_count as f32).max(max_single);
    let mut hi = total;
    if fits_in_columns(items, col_count, lo) {
        return lo;
    }
    for _ in 0..24 {
        let mid = 0.5 * (lo + hi);
        if fits_in_columns(items, col_count, mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi
}

fn layout_segment(
    origin_x: f32,
    segment_y: f32,
    geometry: ColumnGeometry,
    balance: bool,
    remaining_h: Option<f32>,
    items: &[ColumnItem],
    out: &mut Vec<ColumnPlacement>,
) -> (f32, u32) {
    if items.is_empty() {
        return (0.0, 0);
    }
    let target_h = if balance {
        let bal = balanced_column_height(items, geometry.count);
        remaining_h.map_or(bal, |mh| mh.max(0.0))
    } else {
        remaining_h.unwrap_or(f32::INFINITY)
    };

    let mut col = 0u32;
    let mut col_y = 0.0_f32;
    let mut max_h = 0.0_f32;
    let mut used_cols = 1u32;

    for (idx, item) in items.iter().enumerate() {
        let mt = item.margin_top.max(0.0);
        let h = item.height.max(0.0);
        let mb = item.margin_bottom.max(0.0);
        let oh = mt + h + mb;
        let forced_break = idx > 0 && item.break_before;
        let overflow_break = col_y > 0.0 && target_h.is_finite() && col_y + oh > target_h + 0.01;
        if forced_break || overflow_break {
            col += 1;
            col_y = 0.0;
        }
        out.push(ColumnPlacement {
            id: item.id,
            column_index: col,
            x: geometry.column_x(col, origin_x),
            y: segment_y + col_y + mt,
            width: geometry.width,
            height: h,
            spanned: false,
        });
        col_y += oh;
        max_h = max_h.max(col_y);
        used_cols = used_cols.max(col + 1);
        if item.break_after && idx + 1 < items.len() {
            col += 1;
            col_y = 0.0;
        }
    }
    (max_h, used_cols)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: u32, height: f32) -> ColumnItem {
        ColumnItem {
            id,
            height,
            margin_top: 0.0,
            margin_bottom: 0.0,
            column_span_all: false,
            break_before: false,
            break_after: false,
            break_inside_avoid: false,
        }
    }

    #[test]
    fn resolves_column_count_and_width_per_spec_section_3_4() {
        // count only
        let g1 = resolve_column_geometry(
            620.0,
            MulticolConfig {
                column_count: Some(3),
                column_gap: 10.0,
                ..Default::default()
            },
        );
        assert_eq!((g1.count, g1.width), (3, 200.0));

        // width only
        let g2 = resolve_column_geometry(
            500.0,
            MulticolConfig {
                column_width: Some(150.0),
                column_gap: 20.0,
                ..Default::default()
            },
        );
        // floor((500 + 20) / (150 + 20)) = 3 columns; (500 - 40) / 3 = 153.333...
        assert_eq!(g2.count, 3);
        assert!((g2.width - 460.0 / 3.0).abs() < 0.01);

        // both count and width: take min
        let g3 = resolve_column_geometry(
            350.0,
            MulticolConfig {
                column_count: Some(4),
                column_width: Some(160.0),
                column_gap: 10.0,
                ..Default::default()
            },
        );
        assert_eq!(g3.count, 2);
        assert_eq!(g3.width, 170.0);

        // neither: single column
        let g4 = resolve_column_geometry(400.0, MulticolConfig::default());
        assert_eq!((g4.count, g4.width), (1, 400.0));
    }

    #[test]
    fn balances_blocks_and_splits_rules_around_column_span_all() {
        let cfg = MulticolConfig {
            column_count: Some(2),
            column_gap: 20.0,
            rule_width: 2.0,
            rule_visible: true,
            balance: true,
            ..Default::default()
        };
        let mut span = item(99, 30.0);
        span.column_span_all = true;
        let items = [
            item(1, 50.0),
            item(2, 50.0),
            span,
            item(3, 40.0),
            item(4, 40.0),
        ];
        let res = layout_multicol(10.0, 0.0, 420.0, cfg, &items);

        assert_eq!(res.geometry.width, 200.0);
        assert_eq!(res.placements.len(), 5);
        assert_eq!(
            (
                res.placements[0].column_index,
                res.placements[0].x,
                res.placements[0].y
            ),
            (0, 10.0, 0.0)
        );
        assert_eq!(
            (
                res.placements[1].column_index,
                res.placements[1].x,
                res.placements[1].y
            ),
            (1, 230.0, 0.0)
        );
        assert!(res.placements[2].spanned);
        assert_eq!(
            (
                res.placements[2].x,
                res.placements[2].y,
                res.placements[2].width
            ),
            (10.0, 50.0, 420.0)
        );
        assert_eq!(
            (res.placements[3].column_index, res.placements[3].y),
            (0, 80.0)
        );
        assert_eq!(
            (res.placements[4].column_index, res.placements[4].y),
            (1, 80.0)
        );
        assert_eq!(res.total_height, 120.0);
        assert_eq!(res.rule_rects.len(), 2);
        // Rule centered in gap [210, 230]: x = 219, width = 2.
        assert_eq!(
            (
                res.rule_rects[0].x,
                res.rule_rects[0].y,
                res.rule_rects[0].height
            ),
            (219.0, 0.0, 50.0)
        );
        assert_eq!(
            (
                res.rule_rects[1].x,
                res.rule_rects[1].y,
                res.rule_rects[1].height
            ),
            (219.0, 80.0, 40.0)
        );
    }

    #[test]
    fn honors_column_fill_auto_and_forced_breaks() {
        let cfg = MulticolConfig {
            column_count: Some(3),
            column_gap: 10.0,
            balance: false,
            max_height: Some(100.0),
            ..Default::default()
        };
        let mut forced = item(3, 20.0);
        forced.break_before = true;
        let items = [item(1, 60.0), item(2, 50.0), forced];
        let res = layout_multicol(0.0, 0.0, 320.0, cfg, &items);

        assert_eq!(res.placements[0].column_index, 0);
        assert_eq!(res.placements[1].column_index, 1);
        assert_eq!(res.placements[2].column_index, 2);
    }
}
