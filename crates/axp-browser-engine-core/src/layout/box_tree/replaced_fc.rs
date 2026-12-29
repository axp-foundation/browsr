//! Replaced and form-control formatting context (`<img>`, `<svg>`, `<canvas>`, `<video>`,
//! `<audio>`, `<iframe>`, `<input>`, `<button>`, `<select>`, `<textarea>`), `aspect-ratio`, and
//! `object-fit`.

#[cfg(test)]
use crate::css::ObjectFit;
use crate::css::{ComputedStyle, LineHeight, StyleMap};
use crate::layout::FieldFont;

use super::block_fc::{BoxEdgesResolved, FontContext};
use super::fc::{ConstraintSpace, Fragment};
use super::inline_boxes::font_ascent_descent_for_ref;
use super::memo::LayoutMemo;
use super::positioned_fc::OutOfFlowEntry;
pub(super) use super::replaced_fc_helpers::layout_replaced_with_oof;
use super::replaced_fc_helpers::{
    build_textarea_inline_runs, layout_button_with_children, resolve_css_dim,
    resolve_stretch_or_limit,
};
use super::tree::{BoxId, BoxTree, ReplacedKind, ReplacedMeta};

/// Default fallback width for replaced elements without natural dimensions.
const DEFAULT_REPLACED_WIDTH: f32 = 300.0;
/// Default fallback height for replaced elements without natural dimensions.
const DEFAULT_REPLACED_HEIGHT: f32 = 150.0;

/// Compute the drawn content rectangle `(offset_x, offset_y, draw_w, draw_h)` inside a
/// `(container_w, container_h)` box per CSS Images 3 `object-fit`.
#[cfg(test)]
#[must_use]
pub fn compute_object_fit_rect(
    fit: ObjectFit,
    container_w: f32,
    container_h: f32,
    intrinsic_w: f32,
    intrinsic_h: f32,
) -> (f32, f32, f32, f32) {
    let cw = container_w.max(0.0);
    let ch = container_h.max(0.0);
    if intrinsic_w <= 0.0
        || intrinsic_h <= 0.0
        || !intrinsic_w.is_finite()
        || !intrinsic_h.is_finite()
    {
        return (0.0, 0.0, cw, ch);
    }
    let scale = match fit {
        ObjectFit::Fill => return (0.0, 0.0, cw, ch),
        ObjectFit::Contain => (cw / intrinsic_w).min(ch / intrinsic_h),
        ObjectFit::Cover => (cw / intrinsic_w).max(ch / intrinsic_h),
        ObjectFit::None => 1.0,
        ObjectFit::ScaleDown => (cw / intrinsic_w).min(ch / intrinsic_h).min(1.0),
    };
    let draw_w = (intrinsic_w * scale).max(0.0);
    let draw_h = (intrinsic_h * scale).max(0.0);
    ((cw - draw_w) * 0.5, (ch - draw_h) * 0.5, draw_w, draw_h)
}

/// Apply CSS `aspect-ratio` to a non-replaced block when one axis is `auto` and the other is definite.
#[must_use]
pub(super) fn apply_aspect_ratio_to_block(
    content_w: f32,
    is_auto_w: bool,
    explicit_h: Option<f32>,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
) -> (f32, Option<f32>) {
    let Some(ar) = style.aspect_ratio else {
        return (content_w, explicit_h);
    };
    if !ar.ratio.is_finite() || ar.ratio <= 0.0 {
        return (content_w, explicit_h);
    }
    match (is_auto_w, explicit_h) {
        (_, None) => {
            let derived_h = if style.border_box_sizing {
                ((content_w + edges.h_bp()) / ar.ratio - edges.v_bp()).max(0.0)
            } else {
                (content_w / ar.ratio).max(0.0)
            };
            (content_w, Some(derived_h))
        }
        (true, Some(h)) => {
            let derived_w = if style.border_box_sizing {
                ((h + edges.v_bp()) * ar.ratio - edges.h_bp()).max(0.0)
            } else {
                (h * ar.ratio).max(0.0)
            };
            (derived_w, Some(h))
        }
        (false, Some(h)) => (content_w, Some(h)),
    }
}

/// Return whether a non-replaced box with a valid `aspect-ratio` uses automatic minimum sizing
/// on the given axis (`is_horizontal = true` for width, `false` for height) per CSS Sizing 4 §4.2.
#[must_use]
pub(super) fn has_aspect_ratio_auto_min_axis(style: &ComputedStyle, is_horizontal: bool) -> bool {
    let Some(ar) = style.aspect_ratio else {
        return false;
    };
    if !ar.ratio.is_finite() || ar.ratio <= 0.0 {
        return false;
    }
    let (min_len, overflow) = if is_horizontal {
        (style.min_width, style.overflow_x)
    } else {
        (style.min_height, style.overflow_y)
    };
    min_len == crate::css::Length::Auto
        && matches!(
            overflow,
            crate::css::Overflow::Visible | crate::css::Overflow::Clip
        )
}

/// Lay out a replaced or form-control box (`BoxKind::Replaced`).
///
/// CSS `width` and `height` always override intrinsic dimensions (including SVG `viewBox`).
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(super) fn layout_replaced_box(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    known_size: Option<(Option<f32>, Option<f32>)>,
    out_oof: &mut Vec<OutOfFlowEntry>,
    memo: &mut LayoutMemo,
) -> Fragment {
    let meta = tree.replaced_meta(box_id).copied();

    // `<button>` containing children shrinks to fit its content when CSS width/height are auto.
    if meta.is_some_and(|m| m.kind == ReplacedKind::Button) && !tree.children(box_id).is_empty() {
        return layout_button_with_children(
            tree, box_id, style, edges, styles, space, fonts, known_size, out_oof, memo,
        );
    }

    let css_w = match known_size {
        Some((Some(kw), _)) => Some((kw - edges.h_bp()).max(0.0)),
        _ => resolve_css_dim(
            style.width,
            space,
            style.border_box_sizing,
            edges.h_bp(),
            true,
        ),
    };
    let css_h = match known_size {
        Some((_, Some(kh))) => Some((kh - edges.v_bp()).max(0.0)),
        _ => resolve_css_dim(
            style.height,
            space,
            style.border_box_sizing,
            edges.v_bp(),
            false,
        ),
    };

    let (nat_w, nat_h, nat_ratio) =
        intrinsic_size_from_meta(tree, box_id, meta, style, space, fonts);

    // CSS explicit width/height always win over intrinsic size.
    let (mut content_w, mut content_h) = match (css_w, css_h) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => {
            let h = nat_ratio
                .map(|r| w / r)
                .or(nat_h)
                .unwrap_or_else(|| default_fallback_h(meta, style));
            (w, h)
        }
        (None, Some(h)) => {
            let w = nat_ratio
                .map(|r| h * r)
                .or(nat_w)
                .unwrap_or_else(|| default_fallback_w(meta, style));
            (w, h)
        }
        (None, None) => resolve_auto_auto(nat_w, nat_h, nat_ratio, meta, style, space, edges),
    };

    clamp_replaced_dimensions(
        &mut content_w,
        &mut content_h,
        css_w.is_none(),
        css_h.is_none(),
        nat_ratio,
        style,
        edges,
        space,
    );

    let width = content_w.max(0.0) + edges.h_bp();
    let height = content_h.max(0.0) + edges.v_bp();
    let (inline_runs, baseline, last_baseline) =
        if meta.is_some_and(|m| m.kind == ReplacedKind::Textarea) {
            let text = build_textarea_inline_runs(tree, box_id, style, edges, content_w, fonts);
            (text.runs, text.first_baseline, text.last_baseline)
        } else if meta.is_some_and(|m| m.has_text_line) {
            let above = edges.border[0] + edges.padding[0];
            let line = above + text_line_baseline(style, content_h.max(0.0), fonts);
            (Vec::new(), Some(line), Some(line))
        } else {
            let bottom = (height > 0.0).then_some(height);
            (Vec::new(), bottom, bottom)
        };
    Fragment {
        width,
        height,
        baseline,
        last_baseline,
        overflow_width: width,
        overflow_height: height,
        margin_collapsed_top: 0.0,
        margin_collapsed_bottom: 0.0,
        inline_runs,
        inline_fragments: Vec::new(),
        children: Vec::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn clamp_replaced_dimensions(
    content_w: &mut f32,
    content_h: &mut f32,
    auto_w: bool,
    auto_h: bool,
    nat_ratio: Option<f32>,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    space: ConstraintSpace,
) {
    let min_w = resolve_stretch_or_limit(style, 0, style.min_width, edges, space, true);
    let max_w = resolve_stretch_or_limit(style, 1, style.max_width, edges, space, true)
        .map(|mx| min_w.map_or(mx, |mn| mx.max(mn)));
    let min_h = resolve_stretch_or_limit(style, 2, style.min_height, edges, space, false);
    let max_h = resolve_stretch_or_limit(style, 3, style.max_height, edges, space, false)
        .map(|mx| min_h.map_or(mx, |mn| mx.max(mn)));

    if auto_w
        && auto_h
        && let Some(r) = nat_ratio
        && r.is_finite()
        && r > 0.0
    {
        clamp_ratio_auto_auto(content_w, content_h, r, min_w, max_w, min_h, max_h);
        return;
    }

    clamp_single_axis(
        content_w, content_h, auto_h, nat_ratio, min_w, max_w, min_h, max_h, true,
    );
    clamp_single_axis(
        content_h, content_w, auto_w, nat_ratio, min_h, max_h, min_w, max_w, false,
    );
}

/// Apply the CSS 2.1 §10.4 min/max constraint table for replaced elements with an intrinsic ratio
/// when both `width` and `height` are `auto`.
#[allow(clippy::too_many_arguments)]
fn clamp_ratio_auto_auto(
    content_w: &mut f32,
    content_h: &mut f32,
    r: f32,
    min_w: Option<f32>,
    max_w: Option<f32>,
    min_h: Option<f32>,
    max_h: Option<f32>,
) {
    let w = *content_w;
    let h = *content_h;
    let over_w = max_w.filter(|&mx| w > mx);
    let under_w = min_w.filter(|&mn| w < mn);
    let over_h = max_h.filter(|&mx| h > mx);
    let under_h = min_h.filter(|&mn| h < mn);

    match (over_w, under_w, over_h, under_h) {
        (Some(mx_w), None, Some(mx_h), None) => {
            if w > 0.0 && h > 0.0 && mx_w / w <= mx_h / h {
                *content_w = mx_w;
                *content_h = min_h.map_or(mx_w / r, |mn| (mx_w / r).max(mn));
            } else {
                *content_h = mx_h;
                *content_w = min_w.map_or(mx_h * r, |mn| (mx_h * r).max(mn));
            }
        }
        (None, Some(mn_w), None, Some(mn_h)) => {
            if w > 0.0 && h > 0.0 && mn_w / w <= mn_h / h {
                *content_h = mn_h;
                *content_w = max_w.map_or(mn_h * r, |mx| (mn_h * r).min(mx));
            } else {
                *content_w = mn_w;
                *content_h = max_h.map_or(mn_w / r, |mx| (mn_w / r).min(mx));
            }
        }
        (Some(mx_w), None, None, Some(mn_h)) => {
            *content_w = mx_w;
            *content_h = mn_h;
        }
        (None, Some(mn_w), Some(mx_h), None) => {
            *content_w = mn_w;
            *content_h = mx_h;
        }
        (Some(mx_w), None, None, None) => {
            *content_w = mx_w;
            *content_h = min_h.map_or(mx_w / r, |mn| (mx_w / r).max(mn));
        }
        (None, Some(mn_w), None, None) => {
            *content_w = mn_w;
            *content_h = max_h.map_or(mn_w / r, |mx| (mn_w / r).min(mx));
        }
        (None, None, Some(mx_h), None) => {
            *content_h = mx_h;
            *content_w = min_w.map_or(mx_h * r, |mn| (mx_h * r).max(mn));
        }
        (None, None, None, Some(mn_h)) => {
            *content_h = mn_h;
            *content_w = max_w.map_or(mn_h * r, |mx| (mn_h * r).min(mx));
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn clamp_single_axis(
    primary: &mut f32,
    secondary: &mut f32,
    secondary_auto: bool,
    nat_ratio: Option<f32>,
    min_primary: Option<f32>,
    max_primary: Option<f32>,
    min_secondary: Option<f32>,
    max_secondary: Option<f32>,
    primary_is_w: bool,
) {
    let mut clamped = *primary;
    if let Some(mx) = max_primary {
        clamped = clamped.min(mx);
    }
    if let Some(mn) = min_primary {
        clamped = clamped.max(mn);
    }
    if clamped != *primary {
        *primary = clamped;
        if secondary_auto
            && let Some(r) = nat_ratio
            && r.is_finite()
            && r > 0.0
        {
            let mut scaled = if primary_is_w {
                clamped / r
            } else {
                clamped * r
            };
            if let Some(mx) = max_secondary {
                scaled = scaled.min(mx);
            }
            if let Some(mn) = min_secondary {
                scaled = scaled.max(mn);
            }
            *secondary = scaled;
        }
    }
}

fn measure_select_intrinsic_width(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    fonts: FontContext<'_>,
) -> f32 {
    let Some(options) = tree.select_options(box_id) else {
        return 120.0;
    };
    let axes =
        crate::shaping_metrics::VariableAxisConfig::from_css(style.font_weight, style.font_stretch);
    let ls = if style.letter_spacing.is_finite() {
        style.letter_spacing
    } else {
        0.0
    };
    let mut max_w = 0.0f32;
    for opt in options {
        let mut w = fonts.with_font(style, opt, |font, font_id| {
            crate::layout::text_measure::measure_line_width_identified(
                font,
                font_id,
                opt,
                style.font_size,
                axes,
            )
        });
        if ls != 0.0 {
            w += ls * opt.chars().count().saturating_sub(1) as f32;
        }
        max_w = max_w.max(w);
    }
    let chrome_pad = (style.font_size * 1.2 + 8.0).max(20.0);
    (max_w + chrome_pad).max(chrome_pad)
}

/// Return the baseline of one text line in the middle of `content_h`.
fn text_line_baseline(style: &ComputedStyle, content_h: f32, fonts: FontContext<'_>) -> f32 {
    let axes =
        crate::shaping_metrics::VariableAxisConfig::from_css(style.font_weight, style.font_stretch);
    let (ascent, descent) = fonts.with_font(style, " ", |font, _| {
        font_ascent_descent_for_ref(font, style.font_size, axes)
    });
    (content_h - ascent - descent) * 0.5 + ascent
}

fn intrinsic_size_from_meta(
    tree: &BoxTree,
    box_id: BoxId,
    meta: Option<ReplacedMeta>,
    style: &ComputedStyle,
    _space: ConstraintSpace,
    fonts: FontContext<'_>,
) -> (Option<f32>, Option<f32>, Option<f32>) {
    let css_ratio = style
        .aspect_ratio
        .filter(|ar| ar.ratio.is_finite() && ar.ratio > 0.0)
        .map(|ar| ar.ratio);
    let Some(m) = meta else {
        return (None, None, css_ratio);
    };
    let is_form_control = matches!(
        m.kind,
        ReplacedKind::Input | ReplacedKind::Button | ReplacedKind::Select | ReplacedKind::Textarea
    );
    let line_height = |line_height: LineHeight| {
        let axes = crate::shaping_metrics::VariableAxisConfig::from_css(
            style.font_weight,
            style.font_stretch,
        );
        fonts.with_font(style, " ", |font, _| {
            crate::layout::text_measure::resolve_line_height_px(
                font,
                style.font_size,
                axes,
                line_height,
            )
        })
    };
    let normal_lh = || line_height(LineHeight::Normal).max(style.font_size);
    let (nat_w, nat_h) = match m.kind {
        ReplacedKind::Img | ReplacedKind::Svg => {
            let w = m.attr_width.or(m.natural_width);
            let h = m.attr_height.or(m.natural_height);
            (w, h)
        }
        ReplacedKind::Canvas | ReplacedKind::Video => (
            m.attr_width.or(m.natural_width).or(Some(300.0)),
            m.attr_height.or(m.natural_height).or(Some(150.0)),
        ),
        ReplacedKind::Iframe | ReplacedKind::Embed => {
            (m.attr_width.or(Some(300.0)), m.attr_height.or(Some(150.0)))
        }
        ReplacedKind::Audio => {
            if m.has_controls {
                (Some(300.0), Some(54.0))
            } else {
                (Some(0.0), Some(0.0))
            }
        }
        ReplacedKind::Input => {
            if m.is_check_or_radio {
                (Some(13.0), Some(13.0))
            } else if let Some(label) = tree.button_labels.get(&box_id.0) {
                let width = fonts.with_font(style, label, |font, _| {
                    FieldFont::new(font, Some(style), style.font_size, 1.0, false).width(label)
                });
                (Some(width as f32), Some(line_height(style.line_height)))
            } else {
                let w = m.text_cols.map_or(170.0, |c| (c as f32 * 8.0).max(24.0));
                (Some(w), Some(line_height(style.line_height)))
            }
        }
        ReplacedKind::Button => (Some(64.0), Some(normal_lh())),
        ReplacedKind::Select => (
            Some(measure_select_intrinsic_width(tree, box_id, style, fonts)),
            Some(normal_lh()),
        ),
        ReplacedKind::Textarea => {
            let w = m.text_cols.map_or(160.0, |c| (c as f32 * 8.0).max(40.0));
            let h = m.text_rows.unwrap_or(2) as f32 * line_height(style.line_height);
            (Some(w), Some(h))
        }
    };
    let has_no_intrinsic_ratio =
        is_form_control || matches!(m.kind, ReplacedKind::Iframe | ReplacedKind::Embed);
    let ratio = match style.aspect_ratio {
        Some(ar) if !ar.auto && ar.ratio.is_finite() && ar.ratio > 0.0 => Some(ar.ratio),
        Some(ar) if ar.auto => m.natural_ratio.or(Some(ar.ratio)),
        _ if has_no_intrinsic_ratio => None,
        // Unloaded `<video>` falls back to 300x150 default size without an intrinsic aspect ratio.
        _ if m.kind == ReplacedKind::Video => m.natural_ratio,
        _ => m.natural_ratio.or_else(|| {
            let (w, h) = (nat_w?, nat_h?);
            let r = w / h;
            (r.is_finite() && r > 0.0).then_some(r)
        }),
    };
    (nat_w, nat_h, ratio)
}

fn resolve_auto_auto(
    nat_w: Option<f32>,
    nat_h: Option<f32>,
    nat_ratio: Option<f32>,
    meta: Option<ReplacedMeta>,
    style: &ComputedStyle,
    space: ConstraintSpace,
    edges: BoxEdgesResolved,
) -> (f32, f32) {
    let avail_w =
        (space.available_width.unwrap_or(DEFAULT_REPLACED_WIDTH) - edges.h_bp() - edges.h_margin())
            .max(0.0);
    let w = nat_w.unwrap_or_else(|| match (nat_h, nat_ratio) {
        (Some(h), Some(r)) => h * r,
        (None, Some(_)) => {
            if meta.is_some_and(|m| matches!(m.kind, ReplacedKind::Svg | ReplacedKind::Img)) {
                avail_w
            } else {
                avail_w.min(default_fallback_w(meta, style))
            }
        }
        _ => default_fallback_w(meta, style),
    });
    let h = match (nat_h, nat_ratio) {
        (Some(h), _) => h,
        (None, Some(r)) => w / r,
        (None, None) => default_fallback_h(meta, style),
    };
    (w.max(0.0), h.max(0.0))
}

fn default_fallback_w(meta: Option<ReplacedMeta>, style: &ComputedStyle) -> f32 {
    match meta.map(|m| m.kind) {
        Some(ReplacedKind::Input) => 170.0,
        Some(ReplacedKind::Button) => 64.0,
        Some(ReplacedKind::Select) => 120.0,
        Some(ReplacedKind::Textarea) => 160.0,
        Some(ReplacedKind::Audio) => 0.0,
        Some(ReplacedKind::Img)
            if !matches!(
                style.position,
                crate::css::Position::Absolute | crate::css::Position::Fixed
            ) =>
        {
            0.0
        }
        _ => DEFAULT_REPLACED_WIDTH,
    }
}

fn default_fallback_h(meta: Option<ReplacedMeta>, style: &ComputedStyle) -> f32 {
    match meta.map(|m| m.kind) {
        Some(ReplacedKind::Input | ReplacedKind::Select) => 21.0,
        Some(ReplacedKind::Button) => 22.0,
        Some(ReplacedKind::Textarea) => 36.0,
        Some(ReplacedKind::Audio) => 0.0,
        Some(ReplacedKind::Img)
            if !matches!(
                style.position,
                crate::css::Position::Absolute | crate::css::Position::Fixed
            ) =>
        {
            0.0
        }
        _ => DEFAULT_REPLACED_HEIGHT,
    }
}

#[cfg(test)]
mod tests {
    use super::super::fc::{AvailableSize, SizingMode};
    use super::*;
    use crate::layout::tree::Viewport;

    fn test_edges() -> BoxEdgesResolved {
        BoxEdgesResolved {
            margin: [1.0, 3.0, 7.0, 9.0],
            padding: [10.0, 10.0, 10.0, 10.0],
            border: [3.0, 7.0, 9.0, 11.0],
        }
    }

    fn test_space() -> ConstraintSpace {
        ConstraintSpace {
            available_width: AvailableSize::Definite(400.0),
            available_height: AvailableSize::Definite(200.0),
            pct_base_width: Some(400.0),
            pct_base_height: Some(200.0),
            sizing_mode: SizingMode::FitContent,
            viewport: Viewport::default(),
        }
    }

    #[test]
    fn replaced_minmax_ratio_table_matches_css2_10_4() {
        let ratio = 200.0 / 150.0;
        let run = |min_w, max_w, min_h, max_h| {
            let mut w = 200.0;
            let mut h = 150.0;
            clamp_ratio_auto_auto(&mut w, &mut h, ratio, min_w, max_w, min_h, max_h);
            (w, h)
        };
        assert_eq!(run(Some(220.0), None, None, None), (220.0, 165.0));
        assert_eq!(run(None, None, Some(165.0), None), (220.0, 165.0));
        assert_eq!(run(Some(240.0), None, Some(165.0), None), (240.0, 180.0));
        assert_eq!(run(Some(220.0), None, Some(180.0), None), (240.0, 180.0));
        assert_eq!(run(Some(220.0), None, None, Some(130.0)), (220.0, 130.0));
        assert_eq!(run(None, Some(180.0), Some(165.0), None), (180.0, 165.0));
    }

    #[test]
    fn svg_viewbox_only_img_fills_available_width_minus_margins_and_bp() {
        let meta = ReplacedMeta {
            kind: ReplacedKind::Img,
            attr_width: None,
            attr_height: None,
            natural_width: None,
            natural_height: None,
            natural_ratio: Some(10.0),
            has_controls: false,
            is_check_or_radio: false,
            has_text_line: false,
            text_cols: None,
            text_rows: None,
        };
        let edges = test_edges();
        let style = ComputedStyle::default();
        let (w, h) = resolve_auto_auto(
            None,
            None,
            Some(10.0),
            Some(meta),
            &style,
            test_space(),
            edges,
        );
        assert_eq!(w + edges.h_bp(), 388.0);
        assert_eq!(h + edges.v_bp(), 67.0);
    }

    #[test]
    fn img_without_intrinsic_dimensions_falls_back_to_300x150() {
        let meta = ReplacedMeta {
            kind: ReplacedKind::Img,
            attr_width: None,
            attr_height: None,
            natural_width: None,
            natural_height: None,
            natural_ratio: None,
            has_controls: false,
            is_check_or_radio: false,
            has_text_line: false,
            text_cols: None,
            text_rows: None,
        };
        let edges = test_edges();
        let style = ComputedStyle {
            position: crate::css::Position::Absolute,
            ..Default::default()
        };
        let (w, h) = resolve_auto_auto(None, None, None, Some(meta), &style, test_space(), edges);
        assert_eq!(w, 300.0);
        assert_eq!(h, 150.0);
    }

    #[test]
    fn controls_have_their_own_text_style_and_stand_on_the_baseline() {
        let html = r#"<!doctype html><body style="margin:0;font:700 20px/40px serif;color:#fff;text-align:center;letter-spacing:9px;text-transform:uppercase">
            <div><span id="s">text</span> <input id="i" value="field"> <input id="go" type="submit"> <input id="long" type="button" value="A much longer label"></div>"#;
        let dom = crate::dom::parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let layout = crate::layout::compute_layout(&dom, &styles, Viewport::default());
        let slot = |id: &str| {
            dom.iter_slots()
                .find(|node| node.attr("id") == Some(id))
                .map(|node| node.slot_index)
                .expect("element")
        };
        let style = styles.get(&slot("i")).expect("style");
        assert_eq!(style.line_height, LineHeight::Normal);
        assert_eq!((style.font_weight, style.letter_spacing), (400, 0.0));
        assert_eq!(style.text_align, crate::css::TextAlign::Start);
        assert_eq!(style.color.map(|c| (c.r, c.g, c.b)), Some((0, 0, 0)));
        assert_eq!(
            styles.get(&slot("go")).expect("style").text_align,
            crate::css::TextAlign::Center
        );

        let bounds = |id: &str| layout.get(slot(id)).expect("box").bounds;
        let (field, submit, long) = (bounds("i"), bounds("go"), bounds("long"));
        assert!(submit.width > 30.0 && submit.width < 80.0, "{submit:?}");
        assert!(long.width > submit.width + 30.0, "{long:?}");
        // The controls have the same font, so their lines have the same middle.
        let middle = |b: crate::layout::Rect| b.y + b.height * 0.5;
        assert!((middle(field) - middle(submit)).abs() < 0.6);
        // The larger text around them stands on the same baseline, so its middle is higher.
        let text = bounds("s");
        assert!(middle(text) < middle(field) && middle(field) < text.y + text.height);
    }

    #[test]
    fn button_with_min_height_centers_text_vertically() {
        let html = r#"<!doctype html><html><body style="margin:0">
            <button id="next" style="min-height:40px;padding:0 24px;border:0;font-size:14px">Next</button>
        </body></html>"#;
        let dom = crate::dom::parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let vp = crate::layout::Viewport {
            width: 300.0,
            height: 100.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = crate::layout::compute_layout(&dom, &styles, vp);
        let btn_slot = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("next"))
            .expect("next button");
        let btn = layout.get(btn_slot).expect("btn box");
        assert!(
            (btn.bounds.height - 40.0).abs() <= 1.0,
            "expected button height 40px from min-height, got {}",
            btn.bounds.height
        );
        let run = btn.inline_runs().first().expect("inline run for Next");
        assert!(
            run.y > 5.0,
            "expected Next label vertically centered inside 40px button, got run.y={}",
            run.y
        );
    }

    #[test]
    fn button_with_children_respects_stretch_min_and_max_constraints() {
        let html = r#"<!doctype html><html><body style="margin:0">
            <div style="width:50px;height:50px;">
                <button id="bh" style="margin:2px 0 3px 0;border:3px solid;padding:2px;width:20px;height:0;min-block-size:stretch;">x</button>
            </div>
            <div style="width:50px;height:50px;">
                <button id="bw" style="margin:0 3px 0 2px;border:3px solid;padding:2px;width:auto;height:20px;max-inline-size:stretch;">very wide button label text</button>
            </div>
        </body></html>"#;
        let dom = crate::dom::parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let layout = crate::layout::compute_layout(&dom, &styles, Viewport::default());
        let bh_slot = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("bh"))
            .expect("bh");
        let bw_slot = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("bw"))
            .expect("bw");
        let bh = layout.get(bh_slot).expect("bh box").bounds;
        let bw = layout.get(bw_slot).expect("bw box").bounds;
        assert_eq!(bh.height, 45.0);
        assert_eq!(bw.width, 45.0);
    }

    #[test]
    fn unloaded_video_fallback_size_has_no_aspect_ratio() {
        let html = r#"<!doctype html><html><body style="margin:0">
            <div id="w1" style="float:left;clear:both;"><video></video></div>
            <div id="w2" style="float:left;clear:both;"><video style="height:100px"></video></div>
            <div id="w3" style="float:left;clear:both;"><video style="max-height:50px"></video></div>
            <div id="w4" style="float:left;clear:both;"><video style="min-height:200px"></video></div>
        </body></html>"#;
        let dom = crate::dom::parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let layout = crate::layout::compute_layout(&dom, &styles, Viewport::default());
        for id in ["w1", "w2", "w3", "w4"] {
            let slot = (0..dom.len() as u32)
                .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some(id))
                .expect("wrapper");
            let w = layout.get(slot).expect("wrapper box").bounds.width;
            assert!((w - 300.0).abs() < 0.1, "{id}: expected 300, got {w}");
        }
    }

    #[test]
    fn textarea_baseline_source_aligns_to_first_or_last_line_not_box_height() {
        let html = r#"<!doctype html><html><body style="margin:0;font-size:20px;line-height:20px">
            <div style="width:400px">
                <textarea id="first" style="baseline-source:first;height:70px;padding:4px 0 0 0;border:0;font-size:20px;line-height:20px">one
two</textarea>
                <textarea id="last" style="baseline-source:last;height:70px;padding:4px 0 0 0;border:0;font-size:20px;line-height:20px">one
two</textarea>
                <span id="ref">x</span>
            </div>
        </body></html>"#;
        let dom = crate::dom::parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let layout = crate::layout::compute_layout(&dom, &styles, Viewport::default());
        let first_slot = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("first"))
            .expect("first textarea");
        let last_slot = (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some("last"))
            .expect("last textarea");
        let first_y = layout.get(first_slot).expect("first box").bounds.y;
        let last_y = layout.get(last_slot).expect("last box").bounds.y;
        assert!(
            (first_y - last_y - 20.0).abs() < 0.5,
            "expected baseline-source:last textarea shifted 20px above first, got first_y={first_y} last_y={last_y}"
        );
    }

    #[test]
    fn textarea_baseline_source_vertical_rl_aligns_central_baseline() {
        let html = r#"<!doctype html><html><body style="margin:0">
            <div style="inline-size:200px;padding:10px;border:solid 3px;position:relative;line-height:0;font-size:20px;writing-mode:vertical-rl">
                <span id="s1" style="display:inline-block;width:1em;height:1em"></span>
                <textarea style="border:solid 5px;padding:10px;baseline-source:first;font-size:30px;width:60px;height:60px;line-height:1;margin:0"></textarea>
            </div>
            <div style="inline-size:200px;padding:10px;border:solid 3px;position:relative;line-height:0;font-size:20px;writing-mode:vertical-rl">
                <span id="s2" style="display:inline-block;width:1em;height:1em"></span>
                <textarea style="border:solid 5px;padding:10px;baseline-source:first;font-size:100px;width:60px;height:60px;line-height:1;margin:0"></textarea>
            </div>
            <div style="inline-size:200px;padding:10px;border:solid 3px;position:relative;line-height:0;font-size:20px;writing-mode:vertical-rl">
                <span id="s3" style="display:inline-block;width:1em;height:1em"></span>
                <textarea style="border:solid 5px;padding:10px;baseline-source:last;font-size:30px;width:60px;height:60px;line-height:1;margin:0"></textarea>
            </div>
        </body></html>"#;
        let dom = crate::dom::parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let layout = crate::layout::compute_layout(&dom, &styles, Viewport::default());
        for (id, expected_x) in [("s1", 60.0f32), ("s2", 25.0f32), ("s3", 45.0f32)] {
            let slot = (0..dom.len() as u32)
                .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some(id))
                .expect("span slot");
            let x = layout.get(slot).expect("span box").bounds.x - 3.0;
            assert!(
                (x - expected_x).abs() < 0.5,
                "{id}: expected offsetLeft {expected_x}, got {x}"
            );
        }
    }
}
