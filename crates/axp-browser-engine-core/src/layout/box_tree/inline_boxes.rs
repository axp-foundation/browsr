//! Inline element open/close tokens, font ascent/descent metrics, and per-line fragment tracking.

use skrifa::MetadataProvider;
use skrifa::instance::{LocationRef, Size};

use crate::css::{
    ComputedStyle, StyleMap, TextDecoration, TextDecorationStyle, VerticalAlign, Visibility,
};
use crate::dom::SlabDom;
use crate::layout::tree::{BoxPaintEffects, HitLayer, InlineElementFragment, LayoutBox, Rect};
use crate::shaping_metrics::VariableAxisConfig;

use super::block_fc::{FontContext, resolve_edges};
use super::fc::{ConstraintSpace, Fragment};
use super::memo::LayoutMemo;
use super::positioned_fc::{OutOfFlowEntry, layout_out_of_flow_box};
use super::tree::{BoxId, BoxTree};

/// Compact paint style copied into each inline text item.
#[derive(Clone, Copy)]
pub(super) struct TextRunPaint {
    pub(super) background: Option<crate::css::Color>,
    pub(super) color: Option<crate::css::Color>,
    pub(super) font_size: f32,
    pub(super) font_weight: u16,
    pub(super) font_italic: bool,
    pub(super) font_stretch: f32,
    pub(super) opacity: f32,
    pub(super) text_decoration: TextDecoration,
}

impl TextRunPaint {
    pub(super) fn from_style(style: &ComputedStyle, text_decoration: TextDecoration) -> Self {
        Self {
            background: style.background,
            color: style.color,
            font_size: style.font_size,
            font_weight: style.font_weight,
            font_italic: style.font_italic,
            font_stretch: style.font_stretch,
            opacity: style.opacity,
            text_decoration,
        }
    }
}

/// Combine propagating ancestor `text-decoration` with an inline element's own declaration.
pub(super) fn merge_text_decoration(
    parent: TextDecoration,
    child: TextDecoration,
) -> TextDecoration {
    if child.is_none() {
        return parent;
    }
    if parent.is_none() {
        return child;
    }
    let mut out = parent;
    out.line.underline |= child.line.underline;
    out.line.overline |= child.line.overline;
    out.line.line_through |= child.line.line_through;
    out.line.blink |= child.line.blink;
    if child.style != TextDecorationStyle::Solid {
        out.style = child.style;
    }
    out.color = child.color.or(parent.color);
    out.thickness = child.thickness.or(parent.thickness);
    out.thickness_from_font |= child.thickness_from_font;
    out.underline_offset = child.underline_offset.or(parent.underline_offset);
    out
}

/// Build a forced line-break [`InlineItem`] for an HTML `<br>` element.
pub(super) fn make_br_item(
    dom_slot: u32,
    style: &ComputedStyle,
    fonts: super::block_fc::FontContext<'_>,
) -> InlineItem {
    let axes = VariableAxisConfig::from_css(style.font_weight, style.font_stretch);
    let (lh, font_ascent, font_descent) = fonts.with_font(style, " ", |font, _| {
        let lh = crate::layout::text_measure::resolve_line_height_px(
            font,
            style.font_size,
            axes,
            style.line_height,
        )
        .max(0.0);
        let (asc, desc) = font_ascent_descent_for_ref(font, style.font_size, axes);
        (lh, asc, desc)
    });
    InlineItem::Text {
        dom_slot,
        text: String::new(),
        width: 0.0,
        line_height: lh,
        font_ascent,
        font_descent,
        baseline_shift: 0.0,
        paint: TextRunPaint::from_style(style, TextDecoration::default()),
        is_space: false,
        forced_break: true,
    }
}

/// Single atomic item placed inside a line box.
pub(super) enum InlineItem {
    Open(InlineOpenData),
    Close(InlineCloseData),
    Text {
        dom_slot: u32,
        text: String,
        width: f32,
        line_height: f32,
        font_ascent: f32,
        font_descent: f32,
        baseline_shift: f32,
        paint: TextRunPaint,
        is_space: bool,
        forced_break: bool,
    },
    Atomic {
        box_id: BoxId,
        fragment: Fragment,
        margin_top: f32,
        margin_right: f32,
        margin_bottom: f32,
        margin_left: f32,
        vertical_align: VerticalAlign,
    },
    OofPlaceholder {
        oof_idx: usize,
    },
}

impl InlineItem {
    pub(super) fn advance(&self) -> f32 {
        match self {
            Self::Open(d) => d.leading_space(),
            Self::Close(d) => d.trailing_space(),
            Self::Text { width, .. } => *width,
            Self::Atomic {
                fragment,
                margin_left,
                margin_right,
                ..
            } => fragment.width + margin_left + margin_right,
            Self::OofPlaceholder { .. } => 0.0,
        }
    }

    pub(super) fn height(&self) -> f32 {
        match self {
            Self::Open(_) | Self::Close(_) | Self::OofPlaceholder { .. } => 0.0,
            Self::Text { line_height, .. } => *line_height,
            Self::Atomic {
                fragment,
                margin_top,
                margin_bottom,
                ..
            } => fragment.height + margin_top + margin_bottom,
        }
    }

    pub(super) fn is_forced_break(&self) -> bool {
        matches!(
            self,
            Self::Text {
                forced_break: true,
                ..
            }
        )
    }

    pub(super) fn is_collapsible_space(&self) -> bool {
        matches!(self, Self::Text { is_space: true, .. })
    }

    pub(super) fn is_boundary_token(&self) -> bool {
        matches!(
            self,
            Self::Open(_) | Self::Close(_) | Self::OofPlaceholder { .. }
        )
    }
}

/// Opening metrics for an inline element box inside an inline formatting context.
#[derive(Debug, Clone, Copy)]
pub(super) struct InlineOpenData {
    pub(super) box_id: BoxId,
    pub(super) dom_slot: u32,
    pub(super) margin_left: f32,
    pub(super) border_left: f32,
    pub(super) padding_left: f32,
    pub(super) pad_top: f32,
    pub(super) pad_bottom: f32,
    pub(super) border_top: f32,
    pub(super) border_bottom: f32,
    pub(super) font_ascent: f32,
    pub(super) font_descent: f32,
    pub(super) line_height: f32,
    pub(super) baseline_shift: f32,
}

impl InlineOpenData {
    /// Horizontal advance consumed by the opening edge (`margin + border + padding`).
    pub(super) fn leading_space(&self) -> f32 {
        self.margin_left + self.border_left + self.padding_left
    }

    /// Total font content height (`ascent + descent`, excluding line-height leading).
    pub(super) fn font_height(&self) -> f32 {
        (self.font_ascent + self.font_descent).max(0.0)
    }

    /// Vertical box extent (`ascent + descent + padding + border`).
    pub(super) fn box_height(&self) -> f32 {
        self.font_height() + self.pad_top + self.pad_bottom + self.border_top + self.border_bottom
    }

    /// Top edge Y coordinate aligned to `baseline_y` (including any `vertical-align` shift).
    pub(super) fn box_top(&self, baseline_y: f32) -> f32 {
        baseline_y + self.baseline_shift - self.font_ascent - self.pad_top - self.border_top
    }
}

/// Resolve cumulative baseline shift (positive downward) for inline `vertical-align`.
pub(super) fn resolve_inline_baseline_shift(
    va: VerticalAlign,
    line_height: f32,
    parent_shift: f32,
) -> f32 {
    match va {
        VerticalAlign::Sub => parent_shift + line_height * 0.2,
        VerticalAlign::Super => parent_shift - line_height * 0.35,
        VerticalAlign::Px(px) => parent_shift - px,
        VerticalAlign::Percent(pct) => parent_shift - line_height * (pct / 100.0),
        _ => parent_shift,
    }
}

/// Compute the shared line baseline Y coordinate for `line_items` inside a line box.
pub(super) fn compute_line_baseline_y(items: &[InlineItem], line_y: f32, line_h: f32) -> f32 {
    let mut saw_ascent = false;
    let max_ascent = items.iter().fold(0.0f32, |acc, item| {
        let a = match item {
            InlineItem::Text {
                line_height,
                font_ascent,
                font_descent,
                baseline_shift,
                ..
            } => {
                saw_ascent = true;
                let font_h = (font_ascent + font_descent).max(0.0);
                let half_leading = (line_height - font_h) * 0.5;
                (half_leading + font_ascent - baseline_shift).max(0.0)
            }
            InlineItem::Open(d) => {
                saw_ascent = true;
                let font_h = d.font_height();
                let half_leading = (d.line_height - font_h) * 0.5;
                (half_leading + d.font_ascent - d.baseline_shift).max(0.0)
            }
            InlineItem::Atomic {
                fragment,
                margin_top,
                vertical_align: VerticalAlign::Baseline,
                ..
            } => {
                saw_ascent = true;
                margin_top + fragment.baseline.unwrap_or(fragment.height)
            }
            InlineItem::Atomic { .. }
            | InlineItem::Close(_)
            | InlineItem::OofPlaceholder { .. } => 0.0,
        };
        acc.max(a)
    });
    let resolved = if saw_ascent { max_ascent } else { line_h * 0.8 };
    line_y + resolved.min(line_h)
}

/// Closing metrics for an inline element box inside an inline formatting context.
#[derive(Debug, Clone, Copy)]
pub(super) struct InlineCloseData {
    pub(super) box_id: BoxId,
    pub(super) dom_slot: u32,
    pub(super) margin_right: f32,
    pub(super) border_right: f32,
    pub(super) padding_right: f32,
}

impl InlineCloseData {
    /// Horizontal advance consumed by the closing edge (`padding + border + margin`).
    pub(super) fn trailing_space(&self) -> f32 {
        self.padding_right + self.border_right + self.margin_right
    }
}

/// Active inline element span on the current line.
struct ActiveSpan {
    data: InlineOpenData,
    start_x: f32,
    out_idx: usize,
    opened_this_line: bool,
    saw_content: bool,
}

/// Tracks open inline element boxes across line breaks and emits per-line fragments
/// in outer-to-inner opening order.
#[derive(Default)]
pub(super) struct InlineSpanTracker {
    continuing: Vec<InlineOpenData>,
    active: Vec<ActiveSpan>,
    fragments: Vec<Option<InlineElementFragment>>,
}

impl InlineSpanTracker {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Open spans continuing from the previous line at `line_start_x`.
    pub(super) fn begin_line(&mut self, line_start_x: f32) {
        self.active.clear();
        for &data in &self.continuing {
            let out_idx = self.fragments.len();
            self.fragments.push(None);
            self.active.push(ActiveSpan {
                data,
                start_x: line_start_x,
                out_idx,
                opened_this_line: false,
                saw_content: false,
            });
        }
    }

    /// Mark that a text run or atomic box was placed on the current line.
    pub(super) fn mark_content(&mut self) {
        for span in &mut self.active {
            span.saw_content = true;
        }
    }

    /// Open a new inline element at cursor `x`, returning the advanced cursor.
    pub(super) fn open(&mut self, data: InlineOpenData, x: f32) -> f32 {
        let start_x = x + data.margin_left;
        let out_idx = self.fragments.len();
        self.fragments.push(None);
        self.active.push(ActiveSpan {
            data,
            start_x,
            out_idx,
            opened_this_line: true,
            saw_content: false,
        });
        self.continuing.push(data);
        x + data.leading_space()
    }

    /// Close an inline element at cursor `x`, returning the advanced cursor.
    pub(super) fn close(&mut self, data: InlineCloseData, x: f32, baseline_y: f32) -> f32 {
        let end_x = x + data.padding_right + data.border_right;
        let next_x = end_x + data.margin_right;
        if let Some(pos) = self
            .active
            .iter()
            .rposition(|s| s.data.box_id == data.box_id)
        {
            let span = self.active.remove(pos);
            let width = (end_x - span.start_x).max(0.0);
            if width > 0.0 || span.saw_content || span.opened_this_line {
                let rect = Rect {
                    x: span.start_x,
                    y: span.data.box_top(baseline_y),
                    width,
                    height: span.data.box_height(),
                };
                self.fragments[span.out_idx] = Some(InlineElementFragment {
                    dom_slot: data.dom_slot,
                    rect,
                });
            }
        }
        if let Some(pos) = self
            .continuing
            .iter()
            .rposition(|d| d.box_id == data.box_id)
        {
            self.continuing.remove(pos);
        }
        next_x
    }

    /// Finalize all spans still open at the end of a line.
    pub(super) fn end_line(&mut self, x: f32, baseline_y: f32) {
        for span in self.active.drain(..) {
            let width = (x - span.start_x).max(0.0);
            if width <= 0.0 && !span.saw_content {
                continue;
            }
            let rect = Rect {
                x: span.start_x,
                y: span.data.box_top(baseline_y),
                width,
                height: span.data.box_height(),
            };
            self.fragments[span.out_idx] = Some(InlineElementFragment {
                dom_slot: span.data.dom_slot,
                rect,
            });
        }
    }

    /// Consume the tracker and return all emitted per-line inline element fragments.
    pub(super) fn finish(self) -> Vec<InlineElementFragment> {
        self.fragments.into_iter().flatten().collect()
    }
}

/// Measure `(ascent, descent)` in positive CSS pixels for `style` using an already resolved font.
pub(super) fn font_ascent_descent_for_ref(
    font: Option<&skrifa::FontRef<'_>>,
    font_px: f32,
    axes: VariableAxisConfig,
) -> (f32, f32) {
    use std::cell::RefCell;

    use crate::opentype_cache::{FxHashMap, font_ref_cache_key};

    const MAX_METRICS_CACHE_ENTRIES: usize = 4_096;
    type MetricsKey = (usize, u64, u32, u32, u32, u32, Option<u32>);

    thread_local! {
        static ASCENT_DESCENT_CACHE: RefCell<FxHashMap<MetricsKey, (f32, f32)>> =
            RefCell::new(FxHashMap::default());
    }

    if !font_px.is_finite() || font_px <= 0.0 {
        return (0.0, 0.0);
    }
    let Some(f) = font else {
        return (font_px * 0.8, font_px * 0.2);
    };
    let (font_len_tag, font_hash) = font_ref_cache_key(f);
    let key: MetricsKey = (
        font_len_tag,
        font_hash,
        font_px.to_bits(),
        axes.weight.to_bits(),
        axes.width.to_bits(),
        axes.italic.to_bits(),
        axes.optical_size.map(f32::to_bits),
    );
    if let Some(cached) = ASCENT_DESCENT_CACHE.with(|cache| cache.borrow().get(&key).copied()) {
        return cached;
    }
    let loc = axes.skrifa_location(f);
    let m = f.metrics(Size::new(font_px), LocationRef::from(&loc));
    let ascent = m.ascent.max(0.0);
    let descent = (-m.descent).max(0.0);
    let result = if ascent + descent > 0.0 {
        (ascent, descent)
    } else {
        (font_px * 0.8, font_px * 0.2)
    };
    ASCENT_DESCENT_CACHE.with(|cache| {
        let mut map = cache.borrow_mut();
        if map.len() >= MAX_METRICS_CACHE_ENTRIES {
            map.clear();
        }
        map.insert(key, result);
    });
    result
}

/// Emit one union `LayoutBox` per inline element slot found in `fragments`, record
/// per-line document-space rectangles in `tree_inline_frags`, and return the set of
/// emitted slots so `emit_inline_run_boxes` avoids overwriting them per word.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_inline_element_boxes(
    fragments: &[InlineElementFragment],
    dom: &SlabDom,
    styles: &StyleMap,
    default_style: &ComputedStyle,
    abs_x: f32,
    abs_y: f32,
    my_slot: Option<u32>,
    next_offset_parent: Option<u32>,
    child_clip: Option<Rect>,
    node_layer: HitLayer,
    node_z: i32,
    node_inert: bool,
    node_sensitive: bool,
    paint_order: &mut u32,
    boxes: &mut Vec<LayoutBox>,
    tree_inline_frags: &mut std::collections::HashMap<u32, Vec<Rect>>,
) -> std::collections::HashSet<u32> {
    let mut order: Vec<u32> = Vec::new();
    let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
    for frag in fragments {
        let doc_rect = Rect {
            x: abs_x + frag.rect.x,
            y: abs_y + frag.rect.y,
            width: frag.rect.width,
            height: frag.rect.height,
        };
        tree_inline_frags
            .entry(frag.dom_slot)
            .or_default()
            .push(doc_rect);
        if seen.insert(frag.dom_slot) {
            order.push(frag.dom_slot);
        }
    }
    for slot_idx in order {
        if Some(slot_idx) == my_slot {
            continue;
        }
        let Some(eslot) = dom.get(slot_idx) else {
            continue;
        };
        if !matches!(eslot.kind, crate::dom::NodeKind::Element { .. }) {
            continue;
        }
        let Some(rects) = tree_inline_frags.get(&slot_idx) else {
            continue;
        };
        let Some((&first, rest)) = rects.split_first() else {
            continue;
        };
        let union = rest.iter().fold(first, |acc, r| acc.union(r));
        let estyle = styles.get(&slot_idx).unwrap_or(default_style);
        let is_multi_line = !rest.is_empty();
        let mut effects = if is_multi_line {
            None
        } else {
            BoxPaintEffects::from_style(estyle)
        };
        if let Some(ref mut eff) = effects
            && is_multi_line
        {
            eff.border_sides = crate::css::BorderSides::default();
        }
        let parent_slot = (eslot.parent != crate::dom::NO_NODE)
            .then_some(eslot.parent)
            .or(my_slot);
        boxes.push(LayoutBox {
            slot_index: slot_idx,
            slot_generation: eslot.generation,
            parent_slot,
            offset_parent_slot: next_offset_parent,
            bounds: union,
            clip_rect: child_clip,
            layer: node_layer,
            z_index: node_z,
            paint_order: *paint_order,
            visible: estyle.visibility == Visibility::Visible,
            pointer_events_none: estyle.pointer_events_none,
            is_text: false,
            is_pseudo: false,
            inert_or_disabled: node_inert
                || super::fc::has_dom_ancestor_inert_or_disabled(dom, slot_idx),
            is_sensitive: node_sensitive || estyle.webkit_text_security,
            is_sticky: false,
            is_fixed: false,
            background: if is_multi_line {
                None
            } else {
                estyle.background
            },
            color: estyle.color,
            border_color: if is_multi_line {
                None
            } else {
                estyle.border_color
            },
            border_width: if is_multi_line {
                0.0
            } else {
                estyle.border_width
            },
            border_radius: estyle.border_radius,
            font_size: estyle.font_size,
            opacity: estyle.opacity,
            effects,
        });
        *paint_order = paint_order.saturating_add(1);
    }
    seen
}

/// Strut metrics for an inline formatting context's root inline box (CSS2 §10.8.1).
#[derive(Clone, Copy, Debug)]
pub(super) struct LineStrut {
    pub(super) line_height: f32,
    pub(super) ascent: f32,
    pub(super) descent: f32,
}

impl LineStrut {
    pub(super) fn above_baseline(self) -> f32 {
        let font_h = (self.ascent + self.descent).max(0.0);
        (self.line_height - font_h) * 0.5 + self.ascent
    }

    pub(super) fn below_baseline(self) -> f32 {
        let font_h = (self.ascent + self.descent).max(0.0);
        (self.line_height - font_h) * 0.5 + self.descent
    }
}

/// Compute the top Y coordinate for an atomic inline item aligned by `va`.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_vertical_align_y(
    va: VerticalAlign,
    line_y: f32,
    line_h: f32,
    baseline_y: f32,
    item_h: f32,
    item_baseline: Option<f32>,
    strut: LineStrut,
) -> f32 {
    match va {
        VerticalAlign::Baseline => {
            let bl = item_baseline.unwrap_or(item_h);
            baseline_y - bl
        }
        VerticalAlign::Top => line_y,
        VerticalAlign::TextTop => baseline_y - strut.ascent,
        VerticalAlign::Bottom => line_y + (line_h - item_h).max(0.0),
        VerticalAlign::TextBottom => baseline_y + strut.descent - item_h,
        VerticalAlign::Middle => line_y + (line_h - item_h) * 0.5,
        VerticalAlign::Sub => baseline_y - item_h + strut.line_height * 0.2,
        VerticalAlign::Super => baseline_y - item_h - strut.line_height * 0.35,
        VerticalAlign::Px(px) => baseline_y - item_h - px,
        VerticalAlign::Percent(pct) => baseline_y - item_h - strut.line_height * (pct / 100.0),
    }
}

pub(super) fn attach_inline_floats(
    frag: &mut super::fc::Fragment,
    out_floats: Vec<super::fc::PlacedChild>,
) {
    for ch in out_floats {
        frag.overflow_width = frag
            .overflow_width
            .max(ch.x + ch.fragment.overflow_width.max(ch.fragment.width));
        frag.overflow_height = frag
            .overflow_height
            .max(ch.y + ch.fragment.overflow_height.max(ch.fragment.height));
        frag.children.push(ch);
    }
}

pub(super) fn should_skip_collapsible_space(cur_items: &[InlineItem]) -> bool {
    cur_items
        .iter()
        .rev()
        .find(|it| !it.is_boundary_token())
        .is_none_or(InlineItem::is_collapsible_space)
}

pub(super) fn trim_trailing_space(items: &mut Vec<InlineItem>, width: &mut f32) {
    while let Some(last) = items.last() {
        if last.is_collapsible_space() {
            *width = (*width - last.advance()).max(0.0);
            let _ = items.pop();
        } else {
            break;
        }
    }
}

pub(super) fn line_has_content(items: &[InlineItem]) -> bool {
    items.iter().any(|it| match it {
        InlineItem::Text { .. } | InlineItem::Atomic { .. } => true,
        InlineItem::Open(_) | InlineItem::Close(_) => it.advance() > 0.0,
        InlineItem::OofPlaceholder { .. } => false,
    })
}

pub(super) fn transpose_fragment_for_vertical(frag: &mut super::fc::Fragment) {
    std::mem::swap(&mut frag.width, &mut frag.height);
    std::mem::swap(&mut frag.overflow_width, &mut frag.overflow_height);
    for run in &mut frag.inline_runs {
        std::mem::swap(&mut run.x, &mut run.y);
        std::mem::swap(&mut run.width, &mut run.height);
    }
    for inf in &mut frag.inline_fragments {
        std::mem::swap(&mut inf.rect.x, &mut inf.rect.y);
        std::mem::swap(&mut inf.rect.width, &mut inf.rect.height);
    }
    for child in &mut frag.children {
        std::mem::swap(&mut child.x, &mut child.y);
    }
}

fn atomic_vertical_span(
    va: VerticalAlign,
    item_h: f32,
    item_bl: f32,
    strut: LineStrut,
) -> Option<(f32, f32)> {
    let (top, bottom) = match va {
        VerticalAlign::Top | VerticalAlign::Bottom => return None,
        VerticalAlign::Baseline => (-item_bl, item_h - item_bl),
        VerticalAlign::TextTop => (-strut.ascent, -strut.ascent + item_h),
        VerticalAlign::TextBottom => (strut.descent - item_h, strut.descent),
        VerticalAlign::Middle => (-item_h * 0.5, item_h * 0.5),
        VerticalAlign::Sub => {
            let t = -item_bl + strut.line_height * 0.2;
            (t, t + item_h)
        }
        VerticalAlign::Super => {
            let t = -item_bl - strut.line_height * 0.35;
            (t, t + item_h)
        }
        VerticalAlign::Px(px) => {
            let t = -item_bl - px;
            (t, t + item_h)
        }
        VerticalAlign::Percent(pct) => {
            let t = -item_bl - strut.line_height * (pct / 100.0);
            (t, t + item_h)
        }
    };
    Some((-top, bottom))
}

/// Compute CSS2 §10.8.1 `(line_height, baseline_offset)` for a single line box.
pub(super) fn compute_line_metrics(
    items: &[InlineItem],
    strut: LineStrut,
    has_content: bool,
) -> (f32, f32) {
    if !has_content {
        return (0.0, 0.0);
    }
    let mut max_above = strut.above_baseline();
    let mut max_below = strut.below_baseline();
    let mut has_top = false;
    let mut has_bottom = false;
    let mut max_top_h = 0.0f32;
    let mut max_bottom_h = 0.0f32;

    for item in items {
        match item {
            InlineItem::Text {
                line_height,
                font_ascent,
                font_descent,
                ..
            } => {
                let hl = (line_height - (font_ascent + font_descent).max(0.0)) * 0.5;
                max_above = max_above.max(hl + font_ascent);
                max_below = max_below.max(hl + font_descent);
            }
            InlineItem::Open(d) => {
                let hl = (d.line_height - d.font_height()) * 0.5;
                max_above = max_above.max(hl + d.font_ascent);
                max_below = max_below.max(hl + d.font_descent);
            }
            InlineItem::Atomic {
                fragment,
                margin_top,
                margin_bottom,
                vertical_align,
                ..
            } => {
                let item_h = (margin_top + fragment.height + margin_bottom).max(0.0);
                let item_bl = margin_top + fragment.baseline.unwrap_or(fragment.height);
                if let Some((above, below)) =
                    atomic_vertical_span(*vertical_align, item_h, item_bl, strut)
                {
                    max_above = max_above.max(above);
                    max_below = max_below.max(below);
                } else if *vertical_align == VerticalAlign::Top {
                    has_top = true;
                    max_top_h = max_top_h.max(item_h);
                } else {
                    has_bottom = true;
                    max_bottom_h = max_bottom_h.max(item_h);
                }
            }
            InlineItem::Close(_) | InlineItem::OofPlaceholder { .. } => {}
        }
    }

    let base_h = (max_above + max_below).max(0.0);
    let line_h = base_h.max(max_top_h).max(max_bottom_h);
    let baseline_offset = if has_bottom && !has_top && max_bottom_h > base_h {
        (line_h - max_below).max(0.0)
    } else {
        max_above.max(0.0)
    };
    (line_h, baseline_offset.min(line_h))
}

pub(super) fn compute_justify_extra(
    items: &[InlineItem],
    line_width: f32,
    text_align: crate::css::TextAlign,
    is_last: bool,
    band_w: f32,
) -> f32 {
    if text_align != crate::css::TextAlign::Justify || is_last || band_w <= line_width {
        return 0.0;
    }
    let spaces = items
        .iter()
        .filter(|it| matches!(it, InlineItem::Text { is_space: true, .. }))
        .count();
    if spaces > 0 {
        (band_w - line_width) / spaces as f32
    } else {
        0.0
    }
}

pub(super) fn resolve_inline_container_style<'a>(
    tree: &'a super::tree::BoxTree,
    node: &super::tree::LayoutBoxNode,
    styles: &'a StyleMap,
    default_style: &'a ComputedStyle,
) -> &'a ComputedStyle {
    if node.kind == super::tree::BoxKind::AnonymousBlock {
        let mut cur = node.parent;
        while let Some(pid) = cur {
            let Some(pnode) = tree.get(pid) else {
                break;
            };
            if pnode.dom_slot.is_some() {
                return tree.node_style(pnode, styles, default_style);
            }
            cur = pnode.parent;
        }
        return default_style;
    }
    tree.node_style(node, styles, default_style)
}

/// Lay out out-of-flow boxes whose containing block is a positioned inline element.
#[allow(clippy::too_many_arguments)]
pub(super) fn flush_inline_cb_oof(
    tree: &BoxTree,
    frag: &mut Fragment,
    inline_oof: Vec<(BoxId, u32, OutOfFlowEntry)>,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    out_oof: &mut Vec<OutOfFlowEntry>,
    memo: &mut LayoutMemo,
) {
    let default_style = ComputedStyle::default();
    for (cb_box_id, cb_slot, entry) in inline_oof {
        let Some(first) = frag.inline_fragments.iter().find(|f| f.dom_slot == cb_slot) else {
            out_oof.push(entry);
            continue;
        };
        let last = frag
            .inline_fragments
            .iter()
            .rfind(|f| f.dom_slot == cb_slot)
            .unwrap_or(first);
        let cb_style = tree.box_style_of(cb_box_id, styles, &default_style);
        let edges = resolve_edges(cb_style, space);
        let cb_x = first.rect.x + edges.border[3];
        let cb_y = first.rect.y + edges.border[0];
        let cb_w = (last.rect.x + last.rect.width - edges.border[1] - cb_x).max(0.0);
        let cb_h = (last.rect.y + last.rect.height - edges.border[2] - cb_y).max(0.0);
        let mut nested_oof = Vec::new();
        let placed = layout_out_of_flow_box(
            tree,
            entry,
            cb_x,
            cb_y,
            cb_w,
            cb_h,
            styles,
            space,
            fonts,
            &mut nested_oof,
            memo,
        );
        out_oof.extend(nested_oof);
        frag.overflow_width = frag
            .overflow_width
            .max(placed.x + placed.fragment.overflow_width.max(placed.fragment.width));
        frag.overflow_height = frag
            .overflow_height
            .max(placed.y + placed.fragment.overflow_height.max(placed.fragment.height));
        frag.children.push(placed);
    }
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::layout::{Viewport, compute_layout};
    use crate::{FrameJsRealm, JsLimits};

    fn find_by_id(dom: &crate::dom::SlabDom, id: &str) -> u32 {
        for idx in 0..dom.slot_capacity() as u32 {
            if let Some(slot) = dom.get(idx)
                && slot.attr("id") == Some(id)
            {
                return idx;
            }
        }
        panic!("element #{id} not found");
    }

    fn vp() -> Viewport {
        Viewport {
            width: 400.0,
            height: 300.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        }
    }

    #[test]
    fn inline_a_spans_all_words_and_uses_font_height_not_line_height() {
        let html = r#"<!doctype html><body style="margin:0;font-size:10px;line-height:30px">
            <div style="width:400px"><a id="a">one two three</a><span id="w3">three</span></div>
        </body>"#;
        let dom = parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, vp());
        let a_slot = find_by_id(&dom, "a");
        let w3_slot = find_by_id(&dom, "w3");
        let a_rect = tree.bounds(a_slot).expect("a bounds");
        let w3_rect = tree.bounds(w3_slot).expect("w3 bounds");
        assert!(
            a_rect[2] > w3_rect[2] * 2.0,
            "<a> should span all three words, got a_w={} w3_w={}",
            a_rect[2],
            w3_rect[2]
        );
        assert!(
            a_rect[3] < 20.0 && a_rect[3] > 5.0,
            "<a> height should be font ascent+descent, not line-height 30px, got {}",
            a_rect[3]
        );
        assert!(
            a_rect[1] > 5.0 && a_rect[1] < 15.0,
            "<a> should be vertically centered in 30px line box, got y={}",
            a_rect[1]
        );
    }

    #[test]
    fn nested_inline_elements_both_get_real_rects() {
        let html = r#"<!doctype html><body style="margin:0;font-size:10px;line-height:12px">
            <div style="width:400px"><a id="outer"><span id="inner">hello</span></a></div>
        </body>"#;
        let dom = parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, vp());
        let outer = tree
            .bounds(find_by_id(&dom, "outer"))
            .expect("outer bounds");
        let inner = tree
            .bounds(find_by_id(&dom, "inner"))
            .expect("inner bounds");
        assert!(
            outer[2] > 10.0,
            "outer <a> width should be > 10, got {outer:?}"
        );
        assert!(
            inner[2] > 10.0,
            "inner <span> width should be > 10, got {inner:?}"
        );
        assert!(
            (outer[2] - inner[2]).abs() <= 0.5,
            "outer={outer:?} inner={inner:?}"
        );
        assert!(
            (outer[3] - inner[3]).abs() <= 0.5,
            "outer={outer:?} inner={inner:?}"
        );
    }

    #[test]
    fn inline_padding_border_margin_reserve_horizontal_space() {
        let html = r#"<!doctype html><body style="margin:0;font-size:10px;line-height:12px">
            <div style="width:400px"><a id="p" style="padding:4px 10px;border:2px solid #000;margin:0 6px">one</a><b id="k">x</b></div>
        </body>"#;
        let dom = parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let tree = compute_layout(&dom, &styles, vp());
        let p = tree.bounds(find_by_id(&dom, "p")).expect("p bounds");
        let k = tree.bounds(find_by_id(&dom, "k")).expect("k bounds");
        // Left margin = 6 -> p starts at x = 6.
        assert!((p[0] - 6.0).abs() <= 0.5, "expected p.x ~= 6, got {p:?}");
        // Border-box width includes 2*(10+2) = 24px extra beyond text width.
        assert!(p[2] > 24.0, "p.w should include padding+border, got {p:?}");
        // Height includes 2*(4+2) = 12px extra beyond font height (~10-12px).
        assert!(
            p[3] > 18.0,
            "p.h should include vertical padding+border, got {p:?}"
        );
        // Sibling starts after p.x + p.w + margin_right(6).
        assert!(
            (k[0] - (p[0] + p[2] + 6.0)).abs() <= 0.5,
            "sibling k.x={} should equal p.x+p.w+6={}",
            k[0],
            p[0] + p[2] + 6.0
        );
    }

    #[test]
    fn wrapped_inline_produces_per_line_client_rects_and_union_bcr() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><body style="margin:0;font-size:10px;line-height:12px">
                <div style="width:45px"><span id="m">word1 word2 word3 word4</span></div>
            </body>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let out = realm
            .eval_script(
                &mut dom,
                r#"
                var el = document.getElementById("m");
                var rs = el.getClientRects();
                var b = el.getBoundingClientRect();
                var minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
                for (var i = 0; i < rs.length; i++) {
                    minX = Math.min(minX, rs[i].x);
                    minY = Math.min(minY, rs[i].y);
                    maxX = Math.max(maxX, rs[i].x + rs[i].width);
                    maxY = Math.max(maxY, rs[i].y + rs[i].height);
                }
                console.log([
                    rs.length >= 2,
                    Math.abs(b.x - minX) < 0.5,
                    Math.abs(b.y - minY) < 0.5,
                    Math.abs(b.width - (maxX - minX)) < 0.5,
                    Math.abs(b.height - (maxY - minY)) < 0.5
                ].join("|"));
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval wrapped inline");
        assert_eq!(out.console_logs, vec!["true|true|true|true|true"]);
    }

    #[test]
    fn vertical_align_top_bottom_text_top_text_bottom_match_css2_linebox() {
        use super::{InlineItem, LineStrut, compute_line_metrics, resolve_vertical_align_y};
        use crate::css::VerticalAlign;
        use crate::layout::box_tree::fc::Fragment;
        use crate::layout::box_tree::tree::BoxId;

        // Ahem 20px, line-height: 1.5 (30px): ascent=16, descent=4, half-leading=5.
        let strut = LineStrut {
            line_height: 30.0,
            ascent: 16.0,
            descent: 4.0,
        };
        let atomic = |h: f32, va: VerticalAlign| InlineItem::Atomic {
            box_id: BoxId(0),
            fragment: Fragment {
                width: 20.0,
                height: h,
                baseline: Some(h),
                ..Fragment::default()
            },
            margin_top: 0.0,
            margin_right: 0.0,
            margin_bottom: 0.0,
            margin_left: 0.0,
            vertical_align: va,
        };
        let target_y = |filler_va: VerticalAlign, target_va: VerticalAlign| {
            let items = vec![atomic(60.0, filler_va), atomic(20.0, target_va)];
            let (lh, bl_off) = compute_line_metrics(&items, strut, true);
            resolve_vertical_align_y(target_va, 0.0, lh, bl_off, 20.0, Some(20.0), strut)
        };
        assert_eq!(
            target_y(VerticalAlign::Baseline, VerticalAlign::TextTop),
            44.0
        );
        assert_eq!(target_y(VerticalAlign::Top, VerticalAlign::TextTop), 5.0);
        assert_eq!(
            target_y(VerticalAlign::TextTop, VerticalAlign::TextTop),
            5.0
        );
        assert_eq!(
            target_y(VerticalAlign::Bottom, VerticalAlign::TextTop),
            35.0
        );
        assert_eq!(
            target_y(VerticalAlign::TextBottom, VerticalAlign::TextTop),
            40.0
        );
        assert_eq!(
            target_y(VerticalAlign::Baseline, VerticalAlign::TextBottom),
            44.0
        );
        assert_eq!(target_y(VerticalAlign::Top, VerticalAlign::TextBottom), 5.0);
        assert_eq!(
            target_y(VerticalAlign::TextTop, VerticalAlign::TextBottom),
            5.0
        );
        assert_eq!(
            target_y(VerticalAlign::Bottom, VerticalAlign::TextBottom),
            35.0
        );
        assert_eq!(
            target_y(VerticalAlign::TextBottom, VerticalAlign::TextBottom),
            40.0
        );
        assert_eq!(
            target_y(VerticalAlign::Baseline, VerticalAlign::Bottom),
            49.0
        );
        assert_eq!(
            target_y(VerticalAlign::TextTop, VerticalAlign::Bottom),
            45.0
        );
        assert_eq!(
            target_y(VerticalAlign::TextBottom, VerticalAlign::Bottom),
            45.0
        );
        assert_eq!(target_y(VerticalAlign::Top, VerticalAlign::Bottom), 40.0);
        assert_eq!(target_y(VerticalAlign::Bottom, VerticalAlign::Bottom), 40.0);
    }
}
