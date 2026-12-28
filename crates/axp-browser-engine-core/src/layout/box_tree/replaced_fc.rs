//! Replaced and form-control formatting context (`<img>`, `<svg>`, `<canvas>`, `<video>`,
//! `<audio>`, `<iframe>`, `<input>`, `<button>`, `<select>`, `<textarea>`), `aspect-ratio`, and
//! `object-fit`.

#[cfg(test)]
use crate::css::ObjectFit;
use crate::css::{ComputedStyle, Display, Length, StyleMap, eval_calc};

use super::block_fc::{BoxEdgesResolved, FontContext, flush_deferred_oof};
use super::fc::{AvailableSize, ConstraintSpace, FloatSpace, Fragment, SizingMode};
use super::memo::LayoutMemo;
use super::positioned_fc::{OutOfFlowEntry, shift_oof_entries};
use super::tree::{BoxId, BoxTree, ReplacedKind, ReplacedMeta};

#[allow(clippy::too_many_arguments)]
pub(super) fn layout_replaced_with_oof(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    known_size: Option<(Option<f32>, Option<f32>)>,
    compute_size_only: bool,
    parent_floats: &FloatSpace,
    parent_oof: &mut Vec<OutOfFlowEntry>,
    oof_before: usize,
    cache: Option<&mut super::cache::FragmentCache>,
    memo: &mut LayoutMemo,
) -> Fragment {
    let mut local_oof = Vec::new();
    let mut frag = layout_replaced_box(
        tree,
        box_id,
        style,
        edges,
        styles,
        space,
        fonts,
        known_size,
        &mut local_oof,
        memo,
    );
    if !compute_size_only {
        flush_deferred_oof(
            tree, &mut frag, local_oof, style, edges, styles, space, fonts, parent_oof, memo,
        );
    }
    if !compute_size_only
        && parent_oof.len() == oof_before
        && parent_floats.is_empty()
        && let Some(fc) = cache
    {
        let _ = fc.store(box_id, space, known_size, frag.clone());
    }
    frag
}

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
                .unwrap_or_else(|| default_fallback_h(meta));
            (w, h)
        }
        (None, Some(h)) => {
            let w = nat_ratio
                .map(|r| h * r)
                .or(nat_w)
                .unwrap_or_else(|| default_fallback_w(meta));
            (w, h)
        }
        (None, None) => resolve_auto_auto(nat_w, nat_h, nat_ratio, meta, space, edges),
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
    let baseline = (height > 0.0).then_some(height);
    let inline_runs = if meta.is_some_and(|m| m.kind == ReplacedKind::Textarea) {
        build_textarea_inline_runs(tree, box_id, style, edges, content_w.max(0.0), fonts)
    } else {
        Vec::new()
    };
    Fragment {
        width,
        height,
        baseline,
        overflow_width: width,
        overflow_height: height,
        margin_collapsed_top: 0.0,
        margin_collapsed_bottom: 0.0,
        inline_runs,
        inline_fragments: Vec::new(),
        children: Vec::new(),
    }
}

fn build_textarea_inline_runs(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    content_w: f32,
    fonts: FontContext<'_>,
) -> Vec<crate::layout::tree::InlineRun> {
    let Some(raw) = tree.textarea_text(box_id) else {
        return Vec::new();
    };
    let Some(dom_slot) = tree.get(box_id).and_then(|n| n.dom_slot) else {
        return Vec::new();
    };
    let axes =
        crate::shaping_metrics::VariableAxisConfig::from_css(style.font_weight, style.font_stretch);
    let pad_x = edges.border[3] + edges.padding[3];
    let pad_y = edges.border[0] + edges.padding[0];
    let mut runs = Vec::new();
    fonts.with_font(style, raw, |font, font_id| {
        let lh = crate::layout::text_measure::resolve_line_height_px(
            font,
            style.font_size,
            axes,
            style.line_height,
        )
        .max(style.font_size);
        let mut y = pad_y;
        for line in raw.split('\n') {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if !line.is_empty() {
                let expanded = crate::layout::text_measure::normalize_whitespace_cow(
                    line,
                    crate::css::WhiteSpace::Pre,
                    false,
                );
                let w = crate::layout::text_measure::measure_line_width_identified(
                    font,
                    font_id,
                    &expanded,
                    style.font_size,
                    axes,
                )
                .min(content_w.max(0.0));
                runs.push(crate::layout::tree::InlineRun {
                    slot_index: dom_slot,
                    text: expanded.into_owned(),
                    x: pad_x,
                    y,
                    width: w.max(0.0),
                    height: lh,
                    background: None,
                    color: style.color,
                    font_size: style.font_size,
                    font_weight: style.font_weight,
                    font_italic: style.font_italic,
                    font_stretch: style.font_stretch,
                    opacity: style.opacity,
                    text_decoration: crate::css::TextDecoration::default(),
                });
            }
            y += lh;
        }
    });
    runs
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
    let base_w = space.pct_base_width.unwrap_or(0.0);
    let base_h = space.pct_base_height.unwrap_or(0.0);
    let vp_w = space.viewport.width;
    let vp_h = space.viewport.height;
    let bb = style.border_box_sizing;

    if let Some(max_w) = resolve_limit(style.max_width, base_w, vp_w, vp_h, bb, edges.h_bp())
        && *content_w > max_w
    {
        *content_w = max_w;
        if auto_h && let Some(r) = nat_ratio {
            *content_h = *content_w / r;
        }
    }
    if let Some(min_w) = resolve_limit(style.min_width, base_w, vp_w, vp_h, bb, edges.h_bp()) {
        *content_w = content_w.max(min_w);
    }
    if let Some(max_h) = resolve_limit(style.max_height, base_h, vp_w, vp_h, bb, edges.v_bp())
        && *content_h > max_h
    {
        *content_h = max_h;
        if auto_w && let Some(r) = nat_ratio {
            *content_w = *content_h * r;
        }
    }
    if let Some(min_h) = resolve_limit(style.min_height, base_h, vp_w, vp_h, bb, edges.v_bp()) {
        *content_h = content_h.max(min_h);
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_button_content_width(
    tree: &BoxTree,
    box_id: BoxId,
    style: &ComputedStyle,
    edges: BoxEdgesResolved,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
) -> f32 {
    let mut memo = super::memo::LayoutMemo::new();
    let measure_mode = if space.sizing_mode == SizingMode::MinContent {
        SizingMode::MinContent
    } else {
        SizingMode::MaxContent
    };
    let probe_space = ConstraintSpace {
        sizing_mode: measure_mode,
        ..space
    };
    let intrinsic = if matches!(style.display, Display::Flex)
        || style.display_computed.as_deref() == Some("inline-flex")
    {
        super::intrinsic_sizing::measure_flex_intrinsic_width(
            tree,
            box_id,
            style,
            styles,
            probe_space,
            fonts,
            &mut memo,
        )
    } else {
        super::intrinsic_sizing::measure_inline_intrinsic_width(
            tree,
            box_id,
            style,
            styles,
            probe_space,
            fonts,
            &mut memo,
        )
    };
    let mut w = match (space.sizing_mode, space.available_width) {
        (SizingMode::Normal | SizingMode::FitContent, AvailableSize::Definite(avail)) => {
            intrinsic.min((avail - edges.h_bp()).max(0.0))
        }
        _ => intrinsic,
    };
    let base_w = space.pct_base_width.unwrap_or(0.0);
    if let Some(max_w) = resolve_limit(
        style.max_width,
        base_w,
        space.viewport.width,
        space.viewport.height,
        style.border_box_sizing,
        edges.h_bp(),
    ) {
        w = w.min(max_w);
    }
    if let Some(min_w) = resolve_limit(
        style.min_width,
        base_w,
        space.viewport.width,
        space.viewport.height,
        style.border_box_sizing,
        edges.h_bp(),
    ) {
        w = w.max(min_w);
    }
    w.max(0.0)
}

#[allow(clippy::too_many_arguments)]
fn layout_button_with_children(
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
    let mut floats = FloatSpace::new();
    let content_w = css_w.unwrap_or_else(|| {
        resolve_button_content_width(tree, box_id, style, edges, styles, space, fonts)
    });
    let inner_space = ConstraintSpace {
        available_width: AvailableSize::Definite(content_w),
        available_height: css_h.map_or(AvailableSize::Indefinite, AvailableSize::Definite),
        pct_base_width: Some(content_w),
        pct_base_height: css_h,
        sizing_mode: SizingMode::Normal,
        viewport: space.viewport,
    };
    let mut local_oof = Vec::new();
    let mut inner = super::inline_fc::layout_inline_box_with_memo(
        tree,
        box_id,
        styles,
        inner_space,
        &mut floats,
        fonts,
        &mut local_oof,
        memo,
    );
    let content_h = css_h.unwrap_or(inner.height.max(0.0));
    let pad_x = edges.border[3] + edges.padding[3];
    let pad_y = edges.border[0] + edges.padding[0];
    let dy = ((content_h - inner.height) * 0.5).max(0.0);
    let ox = pad_x;
    let oy = pad_y + dy;
    if ox != 0.0 || oy != 0.0 {
        for ch in &mut inner.children {
            ch.x += ox;
            ch.y += oy;
        }
        for run in &mut inner.inline_runs {
            run.x += ox;
            run.y += oy;
        }
        for ifrag in &mut inner.inline_fragments {
            ifrag.rect.x += ox;
            ifrag.rect.y += oy;
        }
        shift_oof_entries(&mut local_oof, ox, oy);
    }
    out_oof.extend(local_oof);
    let width = content_w + edges.h_bp();
    let height = content_h + edges.v_bp();
    Fragment {
        width,
        height,
        baseline: inner.baseline.map(|b| b + oy).or(Some(height)),
        overflow_width: width.max(inner.overflow_width + ox),
        overflow_height: height.max(inner.overflow_height + oy),
        margin_collapsed_top: 0.0,
        margin_collapsed_bottom: 0.0,
        inline_runs: inner.inline_runs,
        inline_fragments: inner.inline_fragments,
        children: inner.children,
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
    let normal_lh = || {
        let axes = crate::shaping_metrics::VariableAxisConfig::from_css(
            style.font_weight,
            style.font_stretch,
        );
        fonts
            .with_font(style, " ", |font, _| {
                crate::layout::text_measure::resolve_line_height_px(
                    font,
                    style.font_size,
                    axes,
                    crate::css::LineHeight::Normal,
                )
            })
            .max(style.font_size)
    };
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
            } else {
                let w = m.text_cols.map_or(170.0, |c| (c as f32 * 8.0).max(24.0));
                (Some(w), Some(normal_lh()))
            }
        }
        ReplacedKind::Button => (Some(64.0), Some(normal_lh())),
        ReplacedKind::Select => (
            Some(measure_select_intrinsic_width(tree, box_id, style, fonts)),
            Some(normal_lh()),
        ),
        ReplacedKind::Textarea => {
            let w = m.text_cols.map_or(160.0, |c| (c as f32 * 8.0).max(40.0));
            let h = m.text_rows.map_or(36.0, |r| (r as f32 * 16.0).max(20.0));
            (Some(w), Some(h))
        }
    };
    let ratio = match style.aspect_ratio {
        Some(ar) if !ar.auto && ar.ratio.is_finite() && ar.ratio > 0.0 => Some(ar.ratio),
        Some(ar) if ar.auto => m.natural_ratio.or(Some(ar.ratio)),
        _ if is_form_control => None,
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
    space: ConstraintSpace,
    edges: BoxEdgesResolved,
) -> (f32, f32) {
    let avail_w = (space.available_width.unwrap_or(DEFAULT_REPLACED_WIDTH) - edges.h_bp()).max(0.0);
    let w = nat_w.unwrap_or_else(|| match (nat_h, nat_ratio) {
        (Some(h), Some(r)) => h * r,
        (None, Some(_)) => {
            if meta.is_some_and(|m| m.kind == ReplacedKind::Svg) {
                avail_w
            } else {
                avail_w.min(default_fallback_w(meta))
            }
        }
        _ => default_fallback_w(meta),
    });
    let h = match (nat_h, nat_ratio) {
        (Some(h), _) => h,
        (None, Some(r)) => w / r,
        (None, None) => default_fallback_h(meta),
    };
    (w.max(0.0), h.max(0.0))
}

fn default_fallback_w(meta: Option<ReplacedMeta>) -> f32 {
    match meta.map(|m| m.kind) {
        Some(ReplacedKind::Input) => 170.0,
        Some(ReplacedKind::Button) => 64.0,
        Some(ReplacedKind::Select) => 120.0,
        Some(ReplacedKind::Textarea) => 160.0,
        Some(ReplacedKind::Audio | ReplacedKind::Img) => 0.0,
        _ => DEFAULT_REPLACED_WIDTH,
    }
}

fn default_fallback_h(meta: Option<ReplacedMeta>) -> f32 {
    match meta.map(|m| m.kind) {
        Some(ReplacedKind::Input | ReplacedKind::Select) => 21.0,
        Some(ReplacedKind::Button) => 22.0,
        Some(ReplacedKind::Textarea) => 36.0,
        Some(ReplacedKind::Audio | ReplacedKind::Img) => 0.0,
        _ => DEFAULT_REPLACED_HEIGHT,
    }
}

fn resolve_css_dim(
    len: Length,
    space: ConstraintSpace,
    border_box: bool,
    bp: f32,
    is_width: bool,
) -> Option<f32> {
    let vp_w = space.viewport.width;
    let vp_h = space.viewport.height;
    let resolved = match len {
        Length::Px(px) if px.is_finite() => px,
        Length::Vw(_) | Length::Vh(_) | Length::Vmin(_) | Length::Vmax(_) => {
            len.resolve_viewport_px(vp_w, vp_h)?
        }
        Length::Percent(_) | Length::Calc { .. } | Length::Math(_) => {
            let base = if is_width {
                space.pct_base_width?
            } else {
                space.pct_base_height?
            };
            len.resolve_with_viewport(base, vp_w, vp_h)?
        }
        Length::FitContent(Some(id)) => {
            let base = if is_width {
                space.pct_base_width.unwrap_or(0.0)
            } else {
                space.pct_base_height.unwrap_or(0.0)
            };
            eval_calc(id, base)
        }
        _ => return None,
    };
    Some(if border_box {
        (resolved - bp).max(0.0)
    } else {
        resolved.max(0.0)
    })
}

fn resolve_limit(
    len: Length,
    base: f32,
    vp_w: f32,
    vp_h: f32,
    border_box: bool,
    bp: f32,
) -> Option<f32> {
    let raw = len.resolve_with_viewport(base, vp_w, vp_h)?;
    Some(if border_box {
        (raw - bp).max(0.0)
    } else {
        raw.max(0.0)
    })
}
