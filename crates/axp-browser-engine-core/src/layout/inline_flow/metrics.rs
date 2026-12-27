//! Inline box classification enum, font baseline metrics, and CSS 2.1 §10.8.1 vertical alignment.

use skrifa::instance::{LocationRef, Size};
use skrifa::{FontRef, MetadataProvider};

use crate::css::{VerticalAlign, chrome_normal_line_height};
use crate::shaping_metrics::VariableAxisConfig;

use super::super::taffy_bridge::finite_or;
use super::super::text_measure::line_height_px;

/// Kind of inline item participating in an inline formatting context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InlineBoxKind {
    /// Non-atomic inline phrasing container (`<span>`, `<a>`, `<b>`, ...).
    InlineFlow,
    /// Replaced element (`<img>`, `<svg>`, `<video>`, `<canvas>`, ...).
    Replaced,
    /// Inline form control (`<button>`, `<input>`, collapsed `<select>`).
    FormControl,
    /// Atomic inline box (`inline-block` / `inline-flex` or sized inline box).
    InlineBlock,
}

/// Font baseline metrics for one inline run or parent strut.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct LineMetrics {
    pub(super) ascent: f32,
    pub(super) descent: f32,
    pub(super) x_height: f32,
    pub(super) line_height: f32,
    pub(super) font_size: f32,
}

impl LineMetrics {
    /// Distance from item top to baseline including half-leading.
    pub(super) fn baseline_from_top(self) -> f32 {
        (self.line_height - (self.ascent + self.descent)) * 0.5 + self.ascent
    }
}

/// Vertical-alignment input describing one item placed on a line box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct LineItemAlign {
    pub(super) outer_height: f32,
    pub(super) baseline: f32,
    pub(super) vertical_align: VerticalAlign,
}

/// Resolve vertical offsets (from line-box top) and total line height per CSS 2.1 §10.8.1.
pub(super) fn align_line_items(items: &[LineItemAlign], parent: LineMetrics) -> (Vec<f32>, f32) {
    let parent_base = parent.baseline_from_top();
    let (mut min_top, mut max_bot, mut max_top_h, mut max_bot_h) = (
        -parent_base,
        parent.line_height - parent_base,
        0.0_f32,
        0.0_f32,
    );
    let mut rel_tops = vec![0.0_f32; items.len()];

    for (i, item) in items.iter().enumerate() {
        let oh = item.outer_height.max(0.0);
        match item.vertical_align {
            VerticalAlign::Top => {
                max_top_h = max_top_h.max(oh);
                continue;
            }
            VerticalAlign::Bottom => {
                max_bot_h = max_bot_h.max(oh);
                continue;
            }
            _ => {}
        }
        let top = match item.vertical_align {
            VerticalAlign::Baseline => -item.baseline,
            VerticalAlign::Sub => parent.font_size * 0.2 - item.baseline,
            VerticalAlign::Super => -parent.font_size * 0.4 - item.baseline,
            VerticalAlign::Px(px) => -px - item.baseline,
            VerticalAlign::Percent(pct) => -(parent.line_height * pct / 100.0) - item.baseline,
            VerticalAlign::Middle => -parent.x_height * 0.5 - oh * 0.5,
            VerticalAlign::TextTop => -parent.ascent,
            VerticalAlign::TextBottom => parent.descent - oh,
            VerticalAlign::Top | VerticalAlign::Bottom => 0.0,
        };
        rel_tops[i] = top;
        min_top = min_top.min(top);
        max_bot = max_bot.max(top + oh);
    }

    let group_h = (max_bot - min_top).max(0.0);
    // Top-aligned boxes expand downward; bottom-aligned boxes expand upward when taller.
    let bot_expand = (max_bot_h - group_h.max(max_top_h)).max(0.0);
    let line_h = group_h.max(max_top_h).max(max_bot_h);
    let offsets = items
        .iter()
        .enumerate()
        .map(|(i, item)| match item.vertical_align {
            VerticalAlign::Top => 0.0,
            VerticalAlign::Bottom => (line_h - item.outer_height.max(0.0)).max(0.0),
            _ => bot_expand + rel_tops[i] - min_top,
        })
        .collect();
    (offsets, line_h)
}

pub(super) fn font_metrics(
    font: Option<&FontRef<'_>>,
    font_px: f32,
    axes: VariableAxisConfig,
) -> LineMetrics {
    let px = finite_or(font_px, 16.0).max(0.0);
    let (fb_asc, fb_desc, fb_lh) = (px * 0.8, px * 0.2, line_height_px(font, px, axes));
    let Some(f) = font else {
        return LineMetrics {
            ascent: fb_asc,
            descent: fb_desc,
            x_height: px * 0.5,
            line_height: fb_lh,
            font_size: px,
        };
    };
    let loc = axes.skrifa_location(f);
    let m = f.metrics(Size::new(px), LocationRef::from(&loc));
    let rounded = chrome_normal_line_height(m.ascent, m.descent, m.leading);
    LineMetrics {
        ascent: finite_or(m.ascent.abs(), fb_asc),
        descent: finite_or(m.descent.abs(), fb_desc),
        x_height: m
            .x_height
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(px * 0.5),
        line_height: if rounded > 0.0 { rounded } else { fb_lh },
        font_size: px,
    }
}
