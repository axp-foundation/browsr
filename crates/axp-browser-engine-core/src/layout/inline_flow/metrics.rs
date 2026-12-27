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
    /// Atomic inline box (`inline-block`, `inline-flex`, `inline-grid`, `-webkit-inline-box`, or sized inline box).
    InlineBlock,
}

/// Resolved CSS `baseline-source` keyword (CSS Inline 3 §4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum BaselineSource {
    /// Use container-type default (`last` for inline-block, `first` for inline-flex/grid/table).
    #[default]
    Auto,
    /// Use the container's first baseline set.
    First,
    /// Use the container's last baseline set.
    Last,
}

/// Parse `baseline-source` from `style.computed_colors`.
pub(super) fn baseline_source_of(style: &crate::css::ComputedStyle) -> BaselineSource {
    let val = style
        .computed_colors
        .as_deref()
        .and_then(|m| m.get("baseline-source"))
        .map(|s| s.trim());
    match val {
        Some(v) if v.eq_ignore_ascii_case("first") => BaselineSource::First,
        Some(v) if v.eq_ignore_ascii_case("last") => BaselineSource::Last,
        _ => BaselineSource::Auto,
    }
}

/// Return `true` when `style.display_computed` is an atomic inline container keyword.
pub(super) fn is_atomic_inline_display(style: &crate::css::ComputedStyle) -> bool {
    matches!(
        style.display_computed.as_deref(),
        Some("inline-block" | "inline-flex" | "inline-grid" | "-webkit-inline-box")
    )
}

/// Return `true` when `style` is an inline grid, inline flex, or `-webkit-inline-box` container.
pub(super) fn is_inline_grid_or_flex(style: &crate::css::ComputedStyle) -> bool {
    matches!(
        style.display_computed.as_deref(),
        Some("inline-flex" | "inline-grid" | "-webkit-inline-box")
    )
}

/// Select the baseline offset for an atomic inline box honoring `baseline-source` and overflow clipping.
pub(super) fn select_atomic_baseline(
    style: &crate::css::ComputedStyle,
    outer_h: f32,
    inset_start: f32,
    first_base: Option<f32>,
    last_base: Option<f32>,
) -> f32 {
    let source = baseline_source_of(style);
    let is_inline_block =
        style.display_computed.as_deref() == Some("inline-block") || !is_inline_grid_or_flex(style);
    if source == BaselineSource::Auto && is_inline_block && style.clips_overflow() {
        return outer_h;
    }
    let chosen = match source {
        BaselineSource::First => first_base.or(last_base),
        BaselineSource::Last => last_base.or(first_base),
        BaselineSource::Auto => {
            if matches!(
                style.display_computed.as_deref(),
                Some("inline-flex" | "inline-grid" | "inline-table")
            ) {
                first_base.or(last_base)
            } else {
                last_base.or(first_base)
            }
        }
    };
    chosen.map_or(outer_h, |b| inset_start + b)
}

/// Compute the central baseline offset from the left edge for a `vertical-rl` atomic container.
///
/// In `vertical-rl`, block flow progresses right-to-left: the first line sits nearest the right
/// content edge and the last line sits nearest the left content edge.
#[allow(dead_code)]
pub(super) fn central_baseline_vertical_rl(
    outer_w: f32,
    left_inset: f32,
    right_inset: f32,
    first_line_size: Option<f32>,
    last_line_size: Option<f32>,
    source: BaselineSource,
    default_first: bool,
) -> f32 {
    let use_first = match source {
        BaselineSource::First => true,
        BaselineSource::Last => false,
        BaselineSource::Auto => default_first,
    };
    if use_first {
        if let Some(sz) = first_line_size {
            return (outer_w - right_inset - sz * 0.5).max(0.0);
        }
        if let Some(sz) = last_line_size {
            return (left_inset + sz * 0.5).max(0.0);
        }
    } else {
        if let Some(sz) = last_line_size {
            return (left_inset + sz * 0.5).max(0.0);
        }
        if let Some(sz) = first_line_size {
            return (outer_w - right_inset - sz * 0.5).max(0.0);
        }
    }
    (outer_w * 0.5).max(0.0)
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

pub(super) fn is_replaced_table_display_as_inline(
    slot: &crate::dom::NodeSlot,
    style: &crate::css::ComputedStyle,
) -> bool {
    super::super::table_sizing::is_replaced_table_child(slot)
        && matches!(
            style.display_computed.as_deref(),
            Some(
                "inline-table"
                    | "table-row"
                    | "table-row-group"
                    | "table-header-group"
                    | "table-footer-group"
                    | "table-column"
                    | "table-column-group"
                    | "table-cell"
                    | "table-caption"
            )
        )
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

/// Resolve content `(width, height)` for an inline form control, honoring `contain-intrinsic-*`
/// while leaving single-select `<select>` controls on their default size for `none`.
pub(super) fn resolve_form_control_size(
    slot: &crate::dom::NodeSlot,
    style: &crate::css::ComputedStyle,
    ew: Option<f32>,
    eh: Option<f32>,
) -> (f32, f32) {
    use crate::css::ContainIntrinsicAxis;
    let is_sel = super::super::taffy_style::is_collapsed_select(slot);
    let cw = ew.unwrap_or_else(|| {
        if style.is_size_contained() {
            let axis = style.contain_intrinsic_width;
            if !(axis == ContainIntrinsicAxis::None && is_sel) {
                return axis.fallback_px();
            }
        }
        super::super::taffy_bridge::DEFAULT_CONTROL_WIDTH
    });
    let ch = eh.unwrap_or_else(|| {
        if style.is_size_contained() {
            let axis = style.contain_intrinsic_height;
            if !(axis == ContainIntrinsicAxis::None && is_sel) {
                return axis.fallback_px();
            }
        }
        super::super::taffy_style::default_control_content_height(style)
    });
    (cw, ch)
}

/// Return `true` when `style` sets `word-break: break-all`.
pub(super) fn is_word_break_all(style: &crate::css::ComputedStyle) -> bool {
    style
        .computed_colors
        .as_deref()
        .and_then(|m| m.get("word-break"))
        .is_some_and(|v| v.eq_ignore_ascii_case("break-all"))
}

/// Return the raw `line-break` value stored on `style`, if any.
pub(super) fn line_break_value(style: &crate::css::ComputedStyle) -> Option<&str> {
    style
        .computed_colors
        .as_deref()
        .and_then(|m| m.get("line-break"))
        .map(String::as_str)
}

/// Return `true` when `style` sets `line-break: strict`.
pub(super) fn is_line_break_strict(style: &crate::css::ComputedStyle) -> bool {
    line_break_value(style).is_some_and(|v| v.eq_ignore_ascii_case("strict"))
}

/// Return `true` when `ch` must not start a wrapped line under CSS Text 3 `line-break: strict`.
///
/// Covers centered punctuation marks, iteration marks, and inseparable characters prohibited
/// before a soft wrap opportunity.
pub(super) fn is_no_break_before_strict(ch: char) -> bool {
    matches!(
        ch,
        // Centered punctuation marks (CJ / non-CJK strict)
        '\u{30FB}'
            | '\u{FF1A}'
            | '\u{FF1B}'
            | '\u{FF65}'
            | '\u{203C}'
            | '\u{2047}'
            | '\u{2048}'
            | '\u{2049}'
            | '\u{FF01}'
            | '\u{FF1F}'
            // Iteration marks (strict)
            | '\u{3005}'
            | '\u{303B}'
            | '\u{309D}'
            | '\u{309E}'
            | '\u{30FD}'
            | '\u{30FE}'
            // Inseparable characters (IN, strict)
            | '\u{2024}'
            | '\u{2025}'
            | '\u{2026}'
            | '\u{22EF}'
            | '\u{FE19}'
    )
}

/// Return the inline padding + border offsets `(left, right)` for an `InlineFlow` element.
pub(super) fn inline_flow_box_insets_x(style: &crate::css::ComputedStyle) -> (f32, f32) {
    let [_bt, br, _bb, bl] = style.border_sides.used_widths();
    let pl = finite_or(style.padding.left, 0.0).max(0.0);
    let pr = finite_or(style.padding.right, 0.0).max(0.0);
    (bl.max(0.0) + pl, br.max(0.0) + pr)
}

/// Return resolved border widths `[top, right, bottom, left]`.
pub(super) fn edge_borders(style: &crate::css::ComputedStyle) -> [f32; 4] {
    let used = style.border_sides.used_widths();
    if used.iter().any(|&w| w > 0.0) {
        used
    } else {
        let bw = finite_or(style.border_width, 0.0).max(0.0);
        [bw, bw, bw, bw]
    }
}

/// Build variable font axes config from computed style and font size in px.
pub(super) fn font_axes(style: &crate::css::ComputedStyle, px: f32) -> VariableAxisConfig {
    VariableAxisConfig::from_css(style.font_weight, style.font_stretch)
        .with_italic(style.font_italic)
        .with_optical_size(px)
}

/// Resolve clamped explicit content `(width, height)` in px for an atomic inline element.
pub(super) fn resolve_explicit_content_sizes(
    style: &crate::css::ComputedStyle,
    ix: f32,
    iy: f32,
) -> (Option<f32>, Option<f32>) {
    use crate::css::Length;
    let explicit = |len: Length, inset: f32| match len {
        Length::Px(px) if px.is_finite() => {
            let v = px.max(0.0);
            Some(if style.border_box_sizing {
                (v - inset).max(0.0)
            } else {
                v
            })
        }
        _ => None,
    };
    let clamp_axis = |val: Option<f32>, min_l: Length, max_l: Length, inset: f32| {
        let min_v = explicit(min_l, inset);
        let max_v = explicit(max_l, inset);
        val.map(|mut v| {
            if let Some(hi) = max_v {
                v = v.min(hi);
            }
            if let Some(lo) = min_v {
                v = v.max(lo);
            }
            v
        })
    };
    (
        clamp_axis(
            explicit(style.width, ix),
            style.min_width,
            style.max_width,
            ix,
        ),
        clamp_axis(
            explicit(style.height, iy),
            style.min_height,
            style.max_height,
            iy,
        ),
    )
}

/// Measure minimum content width across flattened inline pieces, keeping adjacent text/margin
/// runs unbroken across inline element and out-of-flow boundaries, and honoring `word-break: break-all`.
pub(super) fn measure_min_content_pieces<'f>(
    pieces: &[super::flow::FlatPiece],
    styles: &crate::css::StyleMap,
    resolve_font: Option<super::super::taffy_bridge::LayoutFontResolver<'_, 'f>>,
    font_cache: &mut super::super::taffy_style::FontRefCache<'f>,
) -> f32 {
    use super::super::taffy_style::cached_bundled_font;
    use super::super::text_measure::measure_line_width_with_props;
    use super::flow::FlatPiece;
    use crate::css::{ComputedStyle, WhiteSpace};

    let default_style = ComputedStyle::default();
    let mut max_w = 0.0_f32;
    let mut cur_word_w = 0.0_f32;
    for piece in pieces {
        match piece {
            FlatPiece::Anchor { .. } => {}
            FlatPiece::Margin(m) => {
                cur_word_w = (cur_word_w + *m).max(0.0);
                max_w = max_w.max(cur_word_w);
            }
            FlatPiece::Break { .. } => {
                max_w = max_w.max(cur_word_w);
                cur_word_w = 0.0;
            }
            FlatPiece::Atomic(a) => {
                max_w = max_w.max(cur_word_w);
                cur_word_w = 0.0;
                max_w = max_w.max(a.outer_w());
            }
            FlatPiece::Text(t) => {
                let style = styles.get(&t.slot_index).unwrap_or(&default_style);
                let axes = VariableAxisConfig::from_css(t.font_weight, t.font_stretch)
                    .with_italic(t.font_italic)
                    .with_optical_size(t.font_size);
                let custom = resolve_font
                    .and_then(|r| r(style, &t.text))
                    .and_then(|b| font_cache.get_or_parse(b));
                let font_ref = custom.as_ref().or_else(|| cached_bundled_font(style));
                let feats = super::flow::collect_feature_pairs(&style.font_feature_settings);
                let props = super::flow::text_props_for(style, &feats);
                let measure =
                    |s: &str| measure_line_width_with_props(font_ref, s, t.font_size, axes, props);
                if t.white_space == WhiteSpace::NoWrap {
                    cur_word_w += measure(&t.text);
                    max_w = max_w.max(cur_word_w);
                } else if is_word_break_all(style) {
                    max_w = max_w.max(cur_word_w);
                    cur_word_w = 0.0;
                    for ch in t.text.chars() {
                        if !ch.is_whitespace() {
                            let mut buf = [0u8; 4];
                            max_w = max_w.max(measure(ch.encode_utf8(&mut buf)));
                        }
                    }
                } else {
                    for seg in t.text.split_inclusive(char::is_whitespace) {
                        let has_ws = seg.ends_with(char::is_whitespace);
                        let word = seg.trim_end_matches(char::is_whitespace);
                        if !word.is_empty() {
                            cur_word_w += measure(word);
                            max_w = max_w.max(cur_word_w);
                        }
                        if has_ws {
                            cur_word_w = 0.0;
                        }
                    }
                }
            }
        }
    }
    max_w = max_w.max(cur_word_w);
    if max_w > 0.0 { max_w.ceil() } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::ComputedStyle;

    fn style_with_display_and_baseline(
        display: &str,
        baseline_source: Option<&str>,
    ) -> ComputedStyle {
        let mut s = ComputedStyle {
            display_computed: Some(display.into()),
            ..ComputedStyle::default()
        };
        if let Some(bs) = baseline_source {
            s.computed_colors
                .get_or_insert_with(Box::default)
                .insert("baseline-source".to_owned(), bs.to_owned());
        }
        s
    }

    #[test]
    fn classifies_atomic_inline_containers() {
        for disp in [
            "inline-block",
            "inline-flex",
            "inline-grid",
            "-webkit-inline-box",
        ] {
            let s = style_with_display_and_baseline(disp, None);
            assert!(is_atomic_inline_display(&s), "expected atomic for {disp}");
        }
        let block = style_with_display_and_baseline("block", None);
        assert!(!is_atomic_inline_display(&block));
    }

    #[test]
    fn selects_first_last_and_auto_baselines_with_overflow_override() {
        let mut ib_hidden = style_with_display_and_baseline("inline-block", None);
        ib_hidden.overflow_x = crate::css::Overflow::Hidden;
        ib_hidden.overflow_y = crate::css::Overflow::Hidden;
        assert_eq!(
            select_atomic_baseline(&ib_hidden, 90.0, 15.0, Some(20.0), Some(50.0)),
            90.0
        );

        let mut ib_first = style_with_display_and_baseline("inline-block", Some("first"));
        ib_first.overflow_x = crate::css::Overflow::Hidden;
        ib_first.overflow_y = crate::css::Overflow::Hidden;
        assert_eq!(
            select_atomic_baseline(&ib_first, 90.0, 15.0, Some(20.0), Some(50.0)),
            35.0
        );

        let mut ib_last = style_with_display_and_baseline("inline-block", Some("last"));
        ib_last.overflow_x = crate::css::Overflow::Hidden;
        ib_last.overflow_y = crate::css::Overflow::Hidden;
        assert_eq!(
            select_atomic_baseline(&ib_last, 90.0, 15.0, Some(20.0), Some(50.0)),
            65.0
        );

        let ig_auto = style_with_display_and_baseline("inline-grid", None);
        assert_eq!(
            select_atomic_baseline(&ig_auto, 90.0, 15.0, Some(20.0), Some(50.0)),
            35.0
        );
    }

    #[test]
    fn computes_vertical_rl_central_baseline_offsets() {
        // 2 lines of 30px inside border 5 + padding 10 => outer_w = 90, insets = 15.
        assert_eq!(
            central_baseline_vertical_rl(
                90.0,
                15.0,
                15.0,
                Some(30.0),
                Some(30.0),
                BaselineSource::First,
                false
            ),
            60.0
        );
        assert_eq!(
            central_baseline_vertical_rl(
                90.0,
                15.0,
                15.0,
                Some(30.0),
                Some(30.0),
                BaselineSource::Last,
                true
            ),
            30.0
        );
        // Mixed sizes: first line 20px, last line 30px.
        assert_eq!(
            central_baseline_vertical_rl(
                90.0,
                15.0,
                15.0,
                Some(20.0),
                Some(30.0),
                BaselineSource::First,
                false
            ),
            65.0
        );
        // Empty container synthesizes midpoint.
        assert_eq!(
            central_baseline_vertical_rl(80.0, 10.0, 10.0, None, None, BaselineSource::Auto, false),
            40.0
        );
    }
}
