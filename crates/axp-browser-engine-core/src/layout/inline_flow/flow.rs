//! Inline item classification, flattening, whitespace collapsing, alignment, and measurement.

use std::cell::RefCell;

use crate::css::{
    Color, ComputedStyle, Display, FontFeatureSetting, Length, Position, StyleMap, TextTransform,
    VerticalAlign, Visibility, WhiteSpace, apply_text_transform,
};
use crate::dom::{NodeKind, NodeSlot, SlabDom};
use crate::images::DecodedImageCache;
use crate::shaping_metrics::VariableAxisConfig;

use super::super::taffy_bridge::{
    DEFAULT_CONTROL_WIDTH, ExtractCtx, LayoutFontResolver, MAX_LAYOUT_DEPTH, finite_or,
    should_skip_slot,
};
use super::super::taffy_style::{
    FontRefCache, cached_bundled_font, default_control_content_height, is_collapsed_select,
    is_form_control, is_sensitive_slot,
};
use super::super::text_measure::{
    TextLayoutProps, measure_line_width_with_props, normalize_whitespace,
};
use super::super::tree::{BoxPaintEffects, InlineRun, LayoutBox, Rect};
use super::builder::layout_sub_group;
use super::metrics::{InlineBoxKind, font_metrics};

fn is_replaced_inline_tag(tag: &str) -> bool {
    ["img", "svg", "video", "canvas"]
        .iter()
        .any(|t| tag.eq_ignore_ascii_case(t))
}

fn is_inline_form_control(slot: &NodeSlot) -> bool {
    let Some(tag) = slot.tag() else {
        return false;
    };
    if tag.eq_ignore_ascii_case("button") {
        return true;
    }
    if tag.eq_ignore_ascii_case("input") {
        return !slot
            .attr("type")
            .is_some_and(|t| t.eq_ignore_ascii_case("hidden"));
    }
    is_collapsed_select(slot)
}

fn classify_inline_element(
    slot: &NodeSlot,
    style: &ComputedStyle,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) -> Option<InlineBoxKind> {
    if style.display != Display::Inline
        || !matches!(style.position, Position::Static | Position::Relative)
        || slot.shadow_root.is_some()
        || is_sensitive_slot(slot)
        || style.webkit_text_security
    {
        return None;
    }
    let tag = slot.tag()?;
    if tag.eq_ignore_ascii_case("br") {
        return Some(InlineBoxKind::InlineFlow);
    }
    if is_form_control(slot) {
        return is_inline_form_control(slot).then_some(InlineBoxKind::FormControl);
    }
    if is_replaced_inline_tag(tag) || natural_size_of(slot, images, base_url).is_some() {
        return Some(InlineBoxKind::Replaced);
    }
    if style.display_computed.as_deref() == Some("inline-block")
        || style.width != Length::Auto
        || style.height != Length::Auto
    {
        return Some(InlineBoxKind::InlineBlock);
    }
    Some(InlineBoxKind::InlineFlow)
}

fn natural_size_of(
    slot: &NodeSlot,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) -> Option<crate::layout::intrinsic::NaturalSize> {
    super::super::intrinsic::natural_size(slot, images, base_url)
}

/// Find the end index `j` of a maximal contiguous inline-phrasing run starting at `start`.
pub(in crate::layout) fn inline_phrasing_run_end(
    dom: &SlabDom,
    styles: &StyleMap,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    children: &[u32],
    start: usize,
    depth: usize,
) -> usize {
    let mut j = start;
    while j < children.len()
        && is_inline_phrasing_subtree(dom, styles, images, base_url, children[j], depth)
    {
        j += 1;
    }
    j
}

/// Emit shifted `InlineRun`s onto the parent `LayoutBox` and push hit-testable `LayoutBox`es.
#[allow(clippy::too_many_arguments)]
pub(in crate::layout) fn commit_inline_group_boxes(
    dom: &SlabDom,
    styles: &StyleMap,
    mut group: InlineGroupLayout,
    ctx: ExtractCtx,
    offset_x: f32,
    offset_y: f32,
    boxes: &mut Vec<LayoutBox>,
    next_paint_order: &mut u32,
) -> f32 {
    for run in &mut group.runs {
        run.x += offset_x;
        run.y += offset_y;
    }
    if let Some(parent_idx) = ctx.parent_box_idx
        && let Some(parent_box) = boxes.get_mut(parent_idx)
    {
        parent_box.push_inline_runs(group.runs);
    }
    let default_style = ComputedStyle::default();
    for (elem_slot, rel_rect) in group.elem_bounds {
        let Some(slot) = dom.get(elem_slot) else {
            continue;
        };
        let style = styles.get(&elem_slot).unwrap_or(&default_style);
        let is_atomic = group.atomic_slots.contains(&elem_slot);
        let paint_order = *next_paint_order;
        *next_paint_order = next_paint_order.saturating_add(1);
        boxes.push(LayoutBox {
            slot_index: slot.slot_index,
            slot_generation: slot.generation,
            parent_slot: ctx.parent_slot,
            offset_parent_slot: ctx.offset_parent_slot,
            bounds: Rect {
                x: finite_or(ctx.origin_x + offset_x + rel_rect.x, 0.0),
                y: finite_or(ctx.origin_y + offset_y + rel_rect.y, 0.0),
                width: rel_rect.width,
                height: rel_rect.height,
            },
            clip_rect: ctx.clip,
            layer: ctx.layer,
            z_index: ctx.z_index,
            paint_order,
            visible: style.visibility == Visibility::Visible,
            pointer_events_none: style.pointer_events_none,
            is_text: false,
            inert_or_disabled: ctx.inert || slot.attr("inert").is_some() || slot.disabled,
            is_sensitive: ctx.sensitive,
            is_sticky: false,
            is_fixed: false,
            background: is_atomic.then_some(style.background).flatten(),
            color: style.color,
            border_color: style.border_color,
            border_width: style.border_width,
            border_radius: style.border_radius,
            font_size: style.font_size,
            opacity: style.opacity,
            effects: is_atomic
                .then(|| BoxPaintEffects::from_style(style))
                .flatten(),
        });
    }
    group.height
}

/// Return `true` when `parent_slot` can host an inline formatting context for its children.
pub(in crate::layout) fn can_host_inline_flow(
    dom: &SlabDom,
    styles: &StyleMap,
    parent_slot: u32,
) -> bool {
    let Some(slot) = dom.get(parent_slot) else {
        return false;
    };
    if matches!(slot.kind, NodeKind::Document) || is_collapsed_select(slot) {
        return false;
    }
    let display = styles
        .get(&parent_slot)
        .map_or(Display::Block, |s| s.display);
    !matches!(
        display,
        Display::Flex | Display::Grid | Display::Table | Display::TableRow | Display::None
    )
}

/// Return `true` when `slot_idx` and its non-skipped descendants are inline or atomic inline.
pub(super) fn is_inline_phrasing_subtree(
    dom: &SlabDom,
    styles: &StyleMap,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    slot_idx: u32,
    depth: usize,
) -> bool {
    if depth > MAX_LAYOUT_DEPTH {
        return false;
    }
    let Some(slot) = dom.get(slot_idx) else {
        return false;
    };
    if should_skip_slot(slot, styles) {
        return true;
    }
    match &slot.kind {
        NodeKind::Text(_) => true,
        NodeKind::Element { tag } => {
            if tag.eq_ignore_ascii_case("br") {
                return true;
            }
            let default_style = ComputedStyle::default();
            let style = styles.get(&slot_idx).unwrap_or(&default_style);
            match classify_inline_element(slot, style, images, base_url) {
                Some(InlineBoxKind::InlineFlow) => slot.children.iter().all(|&c| {
                    is_inline_phrasing_subtree(dom, styles, images, base_url, c, depth + 1)
                }),
                Some(InlineBoxKind::InlineBlock) => {
                    inline_block_can_be_atomic(dom, styles, images, base_url, slot, depth + 1)
                }
                Some(_) => true,
                None => false,
            }
        }
        _ => false,
    }
}

fn inline_block_can_be_atomic(
    dom: &SlabDom,
    styles: &StyleMap,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    slot: &NodeSlot,
    depth: usize,
) -> bool {
    if depth > MAX_LAYOUT_DEPTH {
        return false;
    }
    let default_style = ComputedStyle::default();
    slot.children.iter().all(|&child_idx| {
        let Some(child) = dom.get(child_idx) else {
            return true;
        };
        if should_skip_slot(child, styles) {
            return true;
        }
        match &child.kind {
            NodeKind::Text(_) => true,
            NodeKind::Element { tag } if tag.eq_ignore_ascii_case("br") => true,
            NodeKind::Element { .. } => {
                let child_style = styles.get(&child_idx).unwrap_or(&default_style);
                matches!(
                    classify_inline_element(child, child_style, images, base_url),
                    Some(InlineBoxKind::InlineFlow)
                ) && inline_block_can_be_atomic(dom, styles, images, base_url, child, depth + 1)
            }
            _ => false,
        }
    })
}

/// Return `true` when contiguous inline/atomic `children` should flow as an inline paragraph.
pub(in crate::layout) fn should_group_inline_run(
    dom: &SlabDom,
    styles: &StyleMap,
    children: &[u32],
) -> bool {
    let (mut elems, mut leaves, mut has_br) = (0usize, 0usize, false);
    count_inline_pieces(
        dom,
        styles,
        children,
        0,
        &mut elems,
        &mut leaves,
        &mut has_br,
    );
    (elems > 0 && leaves >= 2) || (has_br && leaves >= 1)
}

fn count_inline_pieces(
    dom: &SlabDom,
    styles: &StyleMap,
    children: &[u32],
    depth: usize,
    elems: &mut usize,
    leaves: &mut usize,
    has_br: &mut bool,
) {
    if depth > MAX_LAYOUT_DEPTH {
        return;
    }
    for &idx in children {
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        if should_skip_slot(slot, styles) {
            continue;
        }
        match &slot.kind {
            NodeKind::Text(t) if !t.trim().is_empty() => *leaves += 1,
            NodeKind::Element { tag } => {
                *elems += 1;
                let is_inline_block = styles.get(&idx).is_some_and(|s| {
                    matches!(
                        classify_inline_element(slot, s, None, None),
                        Some(InlineBoxKind::InlineBlock)
                    )
                });
                if tag.eq_ignore_ascii_case("br") {
                    *has_br = true;
                } else if is_inline_form_control(slot)
                    || is_replaced_inline_tag(tag)
                    || is_inline_block
                {
                    *leaves += 1;
                } else {
                    count_inline_pieces(
                        dom,
                        styles,
                        &slot.children,
                        depth + 1,
                        elems,
                        leaves,
                        has_br,
                    );
                }
            }
            _ => {}
        }
    }
}

/// Computed inline formatting context output relative to `(0.0, 0.0)`.
pub(in crate::layout) struct InlineGroupLayout {
    pub(super) runs: Vec<InlineRun>,
    pub(super) elem_bounds: Vec<(u32, Rect)>,
    pub(super) atomic_slots: Vec<u32>,
    pub(super) width: f32,
    pub(super) height: f32,
}

#[derive(Clone, Copy)]
pub(super) struct InlineCtx<'a, 'f> {
    pub(super) dom: &'a SlabDom,
    pub(super) styles: &'a StyleMap,
    pub(super) images: Option<&'a DecodedImageCache>,
    pub(super) base_url: Option<&'a str>,
    pub(super) resolve_font: Option<LayoutFontResolver<'a, 'f>>,
    pub(super) avail_w: f32,
}

pub(super) struct FlatText {
    pub(super) slot_index: u32,
    pub(super) ancestors: Vec<u32>,
    pub(super) text: String,
    pub(super) background: Option<Color>,
    pub(super) color: Option<Color>,
    pub(super) font_size: f32,
    pub(super) font_weight: u16,
    pub(super) font_italic: bool,
    pub(super) font_stretch: f32,
    pub(super) white_space: WhiteSpace,
    pub(super) vertical_align: VerticalAlign,
    pub(super) letter_spacing: f32,
    pub(super) word_spacing: f32,
    pub(super) opacity: f32,
}

pub(super) struct FlatAtomic {
    pub(super) slot_index: u32,
    pub(super) ancestors: Vec<u32>,
    pub(super) border_w: f32,
    pub(super) border_h: f32,
    pub(super) margin: [f32; 4], // top, right, bottom, left
    pub(super) inner_off: (f32, f32),
    pub(super) baseline: f32,
    pub(super) vertical_align: VerticalAlign,
    pub(super) inner_runs: Vec<InlineRun>,
}

impl FlatAtomic {
    pub(super) fn outer_w(&self) -> f32 {
        self.margin[3] + self.border_w + self.margin[1]
    }
    pub(super) fn outer_h(&self) -> f32 {
        self.margin[0] + self.border_h + self.margin[2]
    }
}

pub(super) enum FlatPiece {
    Text(FlatText),
    Atomic(FlatAtomic),
    Break {
        line_h: f32,
    },
    /// Horizontal cursor shift from a non-atomic inline box's left/right margin.
    Margin(f32),
    /// Position marker for an inline element that has no visible content.
    Anchor {
        ancestors: Vec<u32>,
    },
}

pub(super) fn text_props_for<'a>(
    style: &ComputedStyle,
    features_buf: &'a [([u8; 4], u32)],
) -> TextLayoutProps<'a> {
    TextLayoutProps {
        line_height: style.line_height,
        // `flatten_children` already applies `text_transform` to `FlatText::text`.
        text_transform: TextTransform::None,
        letter_spacing: style.letter_spacing,
        word_spacing: style.word_spacing,
        text_indent: 0.0,
        features: features_buf,
    }
}

pub(super) fn collect_feature_pairs(settings: &[FontFeatureSetting]) -> Vec<([u8; 4], u32)> {
    settings.iter().map(|f| (f.tag, f.value)).collect()
}

fn edge_borders(style: &ComputedStyle) -> [f32; 4] {
    let used = style.border_sides.used_widths();
    if used.iter().any(|&w| w > 0.0) {
        used
    } else {
        let bw = finite_or(style.border_width, 0.0).max(0.0);
        [bw, bw, bw, bw]
    }
}

fn font_axes(style: &ComputedStyle, px: f32) -> VariableAxisConfig {
    VariableAxisConfig::from_css(style.font_weight, style.font_stretch)
        .with_italic(style.font_italic)
        .with_optical_size(px)
}

fn resolve_atomic<'f>(
    ctx: InlineCtx<'_, 'f>,
    font_cache: &mut FontRefCache<'f>,
    slot: &NodeSlot,
    style: &ComputedStyle,
    kind: InlineBoxKind,
    ancestors: Vec<u32>,
) -> FlatAtomic {
    let [bt, br, bb, bl] = edge_borders(style);
    let pad = |v: f32| finite_or(v, 0.0).max(0.0);
    let p = style.padding;
    let (pt, pr, pb, pl) = (pad(p.top), pad(p.right), pad(p.bottom), pad(p.left));
    let (ix, iy) = (pl + pr + bl + br, pt + pb + bt + bb);
    let margin = [
        finite_or(style.margin.top, 0.0),
        finite_or(style.margin.right, 0.0),
        finite_or(style.margin.bottom, 0.0),
        finite_or(style.margin.left, 0.0),
    ];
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
    let (ew, eh) = (explicit(style.width, ix), explicit(style.height, iy));
    let (mut inner_runs, mut inner_base) = (Vec::new(), None);
    let (cw, ch) = match kind {
        InlineBoxKind::Replaced => {
            let nat = natural_size_of(slot, ctx.images, ctx.base_url);
            let (nw, nh) = nat.map_or((0.0, 0.0), |n| n.default_content_size(ctx.avail_w.max(0.0)));
            match (ew, eh, nat.and_then(|n| n.ratio)) {
                (Some(w), Some(h), _) => (w, h),
                (Some(w), None, Some(r)) if r > 0.0 => (w, w / r),
                (None, Some(h), Some(r)) if r > 0.0 => (h * r, h),
                (Some(w), None, _) => (w, nh),
                (None, Some(h), _) => (nw, h),
                (None, None, _) => (nw, nh),
            }
        }
        InlineBoxKind::FormControl => (
            ew.unwrap_or(DEFAULT_CONTROL_WIDTH),
            eh.unwrap_or_else(|| default_control_content_height(style)),
        ),
        InlineBoxKind::InlineBlock | InlineBoxKind::InlineFlow => {
            let sub = layout_sub_group(ctx, font_cache, &slot.children, ew, None);
            inner_base = sub.last_baseline;
            inner_runs = sub.layout.runs;
            (
                ew.unwrap_or(sub.layout.width),
                eh.unwrap_or(sub.layout.height),
            )
        }
    };
    let (border_w, border_h) = (cw + ix, ch + iy);
    let outer_h = margin[0] + border_h + margin[2];
    let baseline = match kind {
        InlineBoxKind::Replaced | InlineBoxKind::InlineFlow => outer_h,
        InlineBoxKind::FormControl => {
            let px = finite_or(style.font_size, 16.0).max(0.0);
            let fm = font_metrics(cached_bundled_font(style), px, font_axes(style, px));
            margin[0] + bt + pt + (ch - (fm.ascent + fm.descent)) * 0.5 + fm.ascent
        }
        InlineBoxKind::InlineBlock if style.clips_overflow() => outer_h,
        InlineBoxKind::InlineBlock => inner_base.map_or(outer_h, |b| margin[0] + bt + pt + b),
    };
    FlatAtomic {
        slot_index: slot.slot_index,
        ancestors,
        border_w,
        border_h,
        margin,
        inner_off: (bl + pl, bt + pt),
        baseline,
        vertical_align: style.vertical_align,
        inner_runs,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn flatten_children<'f>(
    ctx: InlineCtx<'_, 'f>,
    font_cache: &mut FontRefCache<'f>,
    children: &[u32],
    bg: Option<Color>,
    va: VerticalAlign,
    depth: usize,
    ancestors: &mut Vec<u32>,
    out: &mut Vec<FlatPiece>,
) {
    if depth > MAX_LAYOUT_DEPTH {
        return;
    }
    let default_style = ComputedStyle::default();
    for &idx in children {
        let Some(slot) = ctx.dom.get(idx) else {
            continue;
        };
        if should_skip_slot(slot, ctx.styles) {
            continue;
        }
        let style = ctx.styles.get(&idx).unwrap_or(&default_style);
        match &slot.kind {
            NodeKind::Text(raw) => {
                let norm = normalize_whitespace(raw, style.white_space, false);
                let text = if style.text_transform == TextTransform::None {
                    norm
                } else {
                    apply_text_transform(&norm, style.text_transform).into_owned()
                };
                if !text.is_empty() {
                    out.push(FlatPiece::Text(FlatText {
                        slot_index: idx,
                        ancestors: ancestors.clone(),
                        text,
                        background: bg,
                        color: style.color,
                        font_size: finite_or(style.font_size, 16.0).max(0.0),
                        font_weight: style.font_weight,
                        font_italic: style.font_italic,
                        font_stretch: style.font_stretch,
                        white_space: style.white_space,
                        vertical_align: va,
                        letter_spacing: style.letter_spacing,
                        word_spacing: style.word_spacing,
                        opacity: style.opacity,
                    }));
                }
            }
            NodeKind::Element { tag } if tag.eq_ignore_ascii_case("br") => {
                let px = finite_or(style.font_size, 16.0).max(0.0);
                let fm = font_metrics(cached_bundled_font(style), px, font_axes(style, px));
                out.push(FlatPiece::Break {
                    line_h: style.line_height.resolve_px(px, fm.line_height),
                });
            }
            NodeKind::Element { .. } => {
                let kind = classify_inline_element(slot, style, ctx.images, ctx.base_url)
                    .unwrap_or(InlineBoxKind::InlineFlow);
                if kind == InlineBoxKind::InlineFlow {
                    let next_va = if style.vertical_align != VerticalAlign::Baseline {
                        style.vertical_align
                    } else {
                        va
                    };
                    let (ml, mr) = (
                        finite_or(style.margin.left, 0.0),
                        finite_or(style.margin.right, 0.0),
                    );
                    if ml != 0.0 {
                        out.push(FlatPiece::Margin(ml));
                    }
                    let before_len = out.len();
                    ancestors.push(idx);
                    flatten_children(
                        ctx,
                        font_cache,
                        &slot.children,
                        style.background.or(bg),
                        next_va,
                        depth + 1,
                        ancestors,
                        out,
                    );
                    if out.len() == before_len {
                        out.push(FlatPiece::Anchor {
                            ancestors: ancestors.clone(),
                        });
                    }
                    let _ = ancestors.pop();
                    if mr != 0.0 {
                        out.push(FlatPiece::Margin(mr));
                    }
                } else {
                    out.push(FlatPiece::Atomic(resolve_atomic(
                        ctx,
                        font_cache,
                        slot,
                        style,
                        kind,
                        ancestors.clone(),
                    )));
                }
            }
            _ => {}
        }
    }
}

pub(super) fn collapse_boundary_spaces(pieces: &mut Vec<FlatPiece>) {
    let mut prev_space = true;
    for piece in pieces.iter_mut() {
        match piece {
            FlatPiece::Break { .. } => prev_space = true,
            FlatPiece::Atomic(_) => prev_space = false,
            FlatPiece::Anchor { .. } | FlatPiece::Margin(_) => {}
            FlatPiece::Text(t) => {
                if matches!(t.white_space, WhiteSpace::Normal | WhiteSpace::NoWrap) {
                    if prev_space && t.text.starts_with(' ') {
                        t.text = t.text.trim_start_matches(' ').to_owned();
                    }
                    if !t.text.is_empty() {
                        prev_space = t.text.ends_with(' ');
                    }
                } else if !t.text.is_empty() {
                    prev_space = t.text.ends_with('\n');
                }
            }
        }
    }
    for piece in pieces.iter_mut().rev() {
        match piece {
            FlatPiece::Anchor { .. } | FlatPiece::Margin(_) => {}
            FlatPiece::Text(last)
                if matches!(last.white_space, WhiteSpace::Normal | WhiteSpace::NoWrap) =>
            {
                let len = last.text.trim_end_matches(' ').len();
                last.text.truncate(len);
                if len > 0 {
                    break;
                }
            }
            _ => break,
        }
    }
    for piece in pieces.iter_mut() {
        if let FlatPiece::Text(t) = piece
            && t.text.is_empty()
            && !t.ancestors.is_empty()
        {
            *piece = FlatPiece::Anchor {
                ancestors: std::mem::take(&mut t.ancestors),
            };
        }
    }
    pieces.retain(|p| !matches!(p, FlatPiece::Text(t) if t.text.is_empty()));
}

/// Measure an inline group node with decoded images and base URL for replaced elements.
#[allow(clippy::too_many_arguments)]
pub(in crate::layout) fn measure_inline_group_node_with_resources<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &RefCell<FontRefCache<'f>>,
    children: &[u32],
    inputs: taffy::LayoutInput,
) -> (f32, f32) {
    let mut cache = font_cache.borrow_mut();
    let max_w = inputs
        .known_dimensions
        .width
        .or(match inputs.available_space.width {
            taffy::AvailableSpace::Definite(w) => Some(w),
            taffy::AvailableSpace::MinContent | taffy::AvailableSpace::MaxContent => None,
        });
    let ctx = InlineCtx {
        dom,
        styles,
        images,
        base_url,
        resolve_font,
        avail_w: max_w.unwrap_or(0.0),
    };
    let mut pieces = Vec::new();
    flatten_children(
        ctx,
        &mut cache,
        children,
        None,
        VerticalAlign::Baseline,
        0,
        &mut Vec::new(),
        &mut pieces,
    );
    collapse_boundary_spaces(&mut pieces);
    let parent_style = children
        .first()
        .and_then(|&c| dom.get(c))
        .and_then(|s| styles.get(&s.parent));
    let min_mode = inputs.known_dimensions.width.is_none()
        && matches!(
            inputs.available_space.width,
            taffy::AvailableSpace::MinContent
        );
    let min_w = min_mode.then(|| measure_min_content(&pieces, styles, resolve_font, &mut cache));
    let eff_max = min_w.map(|w| w.max(1.0)).or(max_w);
    let res = super::builder::layout_pieces(
        &pieces,
        styles,
        parent_style,
        resolve_font,
        &mut cache,
        eff_max,
        None,
    );
    (min_w.unwrap_or(res.layout.width), res.layout.height)
}

fn measure_min_content<'f>(
    pieces: &[FlatPiece],
    styles: &StyleMap,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &mut FontRefCache<'f>,
) -> f32 {
    let default_style = ComputedStyle::default();
    let mut max_w = 0.0_f32;
    for piece in pieces {
        match piece {
            FlatPiece::Break { .. } | FlatPiece::Anchor { .. } | FlatPiece::Margin(_) => {}
            FlatPiece::Atomic(a) => max_w = max_w.max(a.outer_w()),
            FlatPiece::Text(t) => {
                let style = styles.get(&t.slot_index).unwrap_or(&default_style);
                let axes = VariableAxisConfig::from_css(t.font_weight, t.font_stretch)
                    .with_italic(t.font_italic)
                    .with_optical_size(t.font_size);
                let custom = resolve_font
                    .and_then(|r| r(style, &t.text))
                    .and_then(|b| font_cache.get_or_parse(b));
                let font_ref = custom.as_ref().or_else(|| cached_bundled_font(style));
                let feats = collect_feature_pairs(&style.font_feature_settings);
                let props = text_props_for(style, &feats);
                let w = if t.white_space == WhiteSpace::NoWrap {
                    measure_line_width_with_props(font_ref, &t.text, t.font_size, axes, props)
                } else {
                    t.text
                        .split_whitespace()
                        .map(|s| {
                            measure_line_width_with_props(font_ref, s, t.font_size, axes, props)
                        })
                        .fold(0.0, f32::max)
                };
                max_w = max_w.max(w);
            }
        }
    }
    if max_w > 0.0 {
        (max_w + 0.5).ceil()
    } else {
        0.0
    }
}
