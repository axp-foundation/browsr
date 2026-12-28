//! Inline fragmentation rectangle computation for multi-column containers (`getClientRects`).

use crate::css::{ColumnFill, ComputedStyle, Display, Length, StyleMap};
use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::shaping_metrics::VariableAxisConfig;
use crate::text_shaping::TextDirection;

use super::entry::{LayoutFontResolver, finite_or};
use super::multicol::{
    ColumnItem, config_from_spec, is_multicol_container, resolve_column_geometry,
};
use super::taffy_style::{FontRefCache, cached_bundled_font};
use super::text_measure::{line_height_px, measure_line_width, normalize_whitespace};
use super::tree::{LayoutTree, Rect};

struct FragLine {
    inline_start: f32,
    inline_len: f32,
    line_h: f32,
    is_target: bool,
}

/// Compute fragmented client rectangles for an inline `target_slot` inside a multi-column ancestor.
///
/// Returns `None` when `target_slot` is not an inline phrasing box or has no active multi-column
/// ancestor with at least two resolved columns.
#[must_use]
pub(crate) fn fragment_inline_rects_in_multicol<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    layout: &LayoutTree,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    target_slot: u32,
) -> Option<Vec<Rect>> {
    let target_style = styles.get(&target_slot)?;
    if target_style.display != Display::Inline || is_atomic_inline_str(target_style) {
        return None;
    }
    let mc_slot = find_multicol_ancestor(dom, styles, target_slot)?;
    let mc_style = styles.get(&mc_slot)?;
    let mc_spec = mc_style.multicol.as_deref()?;
    let mc_box = layout.get(mc_slot)?;

    let (origin_x, origin_y, inline_size) = multicol_content_origin_and_inline(mc_style, mc_box);
    let max_h = match (
        mc_style.writing_mode.is_vertical(),
        mc_style.height,
        mc_style.width,
    ) {
        (false, Length::Px(h), _) if h.is_finite() => Some(h.max(0.0)),
        (true, _, Length::Px(w)) if w.is_finite() => Some(w.max(0.0)),
        _ => None,
    };
    let mut cfg = config_from_spec(mc_spec, max_h);
    if mc_spec.column_gap.is_none()
        && !mc_style.column_gap_is_normal
        && mc_style.column_gap.is_finite()
    {
        cfg.column_gap = mc_style.column_gap.max(0.0);
    }
    let geo = resolve_column_geometry(inline_size, cfg);
    if geo.count < 2 {
        return None;
    }

    let mut font_cache = FontRefCache::new();
    let lines = collect_fragment_lines(
        dom,
        styles,
        resolve_font,
        &mut font_cache,
        mc_slot,
        target_slot,
        geo.width,
    );
    if !lines.iter().any(|l| l.is_target) {
        return None;
    }

    let items: Vec<ColumnItem> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| ColumnItem {
            id: i as u32,
            height: l.line_h,
            margin_top: 0.0,
            margin_bottom: 0.0,
            column_span_all: false,
            break_before: false,
            break_after: false,
            break_inside_avoid: false,
        })
        .collect();
    let placed = super::multicol::layout_multicol(
        0.0,
        0.0,
        inline_size,
        super::multicol::MulticolConfig {
            balance: mc_spec.column_fill == ColumnFill::Balance,
            ..cfg
        },
        &items,
    );

    let max_block = placed.total_height;
    let total_inline = geo.count as f32 * geo.width + geo.count.saturating_sub(1) as f32 * geo.gap;
    let is_vertical = mc_style.writing_mode.is_vertical();
    let is_rtl = mc_style.direction == Some(TextDirection::Rtl);
    let block_reversed = mc_style.writing_mode.is_block_rtl();
    let inline_reversed = mc_style.writing_mode.is_inline_reversed() ^ is_rtl;

    let ctx = FragTransform {
        origin_x,
        origin_y,
        col_stride: geo.width + geo.gap,
        total_inline,
        max_block,
        is_vertical,
        block_reversed,
        inline_reversed,
    };
    let rects: Vec<Rect> = lines
        .iter()
        .zip(placed.placements.iter())
        .filter(|(line, _)| line.is_target)
        .map(|(line, placement)| ctx.rect_for(line, placement))
        .collect();
    (!rects.is_empty()).then_some(rects)
}

struct FragTransform {
    origin_x: f32,
    origin_y: f32,
    col_stride: f32,
    total_inline: f32,
    max_block: f32,
    is_vertical: bool,
    block_reversed: bool,
    inline_reversed: bool,
}

impl FragTransform {
    fn rect_for(&self, line: &FragLine, placement: &super::multicol::ColumnPlacement) -> Rect {
        let col_offset = placement.column_index as f32 * self.col_stride;
        let inline_pos = if self.inline_reversed {
            self.total_inline - col_offset - line.inline_start - line.inline_len
        } else {
            col_offset + line.inline_start
        };
        let block_pos = if self.block_reversed {
            (self.max_block - placement.y - line.line_h).max(0.0)
        } else {
            placement.y
        };
        if self.is_vertical {
            Rect {
                x: self.origin_x + block_pos,
                y: self.origin_y + inline_pos,
                width: line.line_h,
                height: line.inline_len,
            }
        } else {
            Rect {
                x: self.origin_x + inline_pos,
                y: self.origin_y + block_pos,
                width: line.inline_len,
                height: line.line_h,
            }
        }
    }
}

fn is_atomic_inline_str(style: &ComputedStyle) -> bool {
    matches!(
        style.display_computed.as_deref(),
        Some("inline-block" | "inline-flex" | "inline-grid" | "-webkit-inline-box")
    )
}

fn find_multicol_ancestor(dom: &SlabDom, styles: &StyleMap, start_slot: u32) -> Option<u32> {
    let mut cur = dom.get(start_slot)?.parent;
    let mut depth = 0usize;
    while cur != NO_NODE && depth < 128 {
        let style = styles.get(&cur)?;
        if is_multicol_container(style) {
            return Some(cur);
        }
        if style.display != Display::Inline || is_atomic_inline_str(style) {
            return None;
        }
        cur = dom.get(cur)?.parent;
        depth += 1;
    }
    None
}

fn multicol_content_origin_and_inline(
    mc_style: &ComputedStyle,
    mc_box: &super::tree::LayoutBox,
) -> (f32, f32, f32) {
    let [bt, br, bb, bl] = used_borders(mc_style);
    let pad_t = finite_or(mc_style.padding.top, 0.0).max(0.0);
    let pad_r = finite_or(mc_style.padding.right, 0.0).max(0.0);
    let pad_b = finite_or(mc_style.padding.bottom, 0.0).max(0.0);
    let pad_l = finite_or(mc_style.padding.left, 0.0).max(0.0);
    let origin_x = mc_box.bounds.x + bl + pad_l;
    let origin_y = mc_box.bounds.y + bt + pad_t;
    let inline_size = if mc_style.writing_mode.is_vertical() {
        match mc_style.height {
            Length::Px(h) if h.is_finite() => {
                if mc_style.border_box_sizing {
                    (h - pad_t - pad_b - bt - bb).max(0.0)
                } else {
                    h.max(0.0)
                }
            }
            _ => (mc_box.bounds.height - pad_t - pad_b - bt - bb).max(0.0),
        }
    } else {
        match mc_style.width {
            Length::Px(w) if w.is_finite() => {
                if mc_style.border_box_sizing {
                    (w - pad_l - pad_r - bl - br).max(0.0)
                } else {
                    w.max(0.0)
                }
            }
            _ => (mc_box.bounds.width - pad_l - pad_r - bl - br).max(0.0),
        }
    };
    (origin_x, origin_y, inline_size)
}

fn used_borders(style: &ComputedStyle) -> [f32; 4] {
    let sides = style.border_sides.used_widths();
    if sides.iter().any(|&w| w > 0.0) {
        sides
    } else {
        let bw = finite_or(style.border_width, 0.0).max(0.0);
        [bw, bw, bw, bw]
    }
}

fn resolve_line_height<'f>(
    style: &ComputedStyle,
    text: &str,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &mut FontRefCache<'f>,
) -> (f32, f32, VariableAxisConfig) {
    let px = finite_or(style.font_size, 16.0).max(0.0);
    let axes = VariableAxisConfig::from_css(style.font_weight, style.font_stretch)
        .with_italic(style.font_italic)
        .with_optical_size(px);
    let custom = resolve_font
        .and_then(|r| r(style, text))
        .and_then(|(_, b)| font_cache.get_or_parse(b));
    let font_ref = custom.as_ref().or_else(|| cached_bundled_font(style));
    let normal_lh = line_height_px(font_ref, px, axes);
    let lh = style.line_height.resolve_px(px, normal_lh);
    (px, lh, axes)
}

fn measure_word<'f>(
    style: &ComputedStyle,
    word: &str,
    px: f32,
    axes: VariableAxisConfig,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &mut FontRefCache<'f>,
) -> f32 {
    if style
        .font_family
        .as_deref()
        .is_some_and(|f| f.to_ascii_lowercase().contains("ahem"))
        && resolve_font.is_none()
    {
        return word.chars().count() as f32 * px;
    }
    let custom = resolve_font
        .and_then(|r| r(style, word))
        .and_then(|(_, b)| font_cache.get_or_parse(b));
    let font_ref = custom.as_ref().or_else(|| cached_bundled_font(style));
    measure_line_width(font_ref, word, px, axes)
}

struct FragCollector {
    lines: Vec<FragLine>,
    cur_x: f32,
    cur_h: f32,
    target_start: Option<f32>,
    target_end: f32,
    col_w: f32,
    default_line_h: f32,
}

impl FragCollector {
    fn new(col_w: f32, default_line_h: f32) -> Self {
        Self {
            lines: Vec::new(),
            cur_x: 0.0,
            cur_h: default_line_h,
            target_start: None,
            target_end: 0.0,
            col_w,
            default_line_h,
        }
    }

    fn flush_line(&mut self, force_empty: bool) {
        if let Some(start) = self.target_start.take() {
            self.lines.push(FragLine {
                inline_start: start,
                inline_len: (self.target_end - start).max(0.0),
                line_h: self.cur_h,
                is_target: true,
            });
        } else if force_empty || self.cur_x > 0.0 {
            self.lines.push(FragLine {
                inline_start: 0.0,
                inline_len: self.cur_x,
                line_h: self.cur_h,
                is_target: false,
            });
        }
        self.cur_x = 0.0;
        self.cur_h = self.default_line_h;
        self.target_end = 0.0;
    }

    fn push_word(&mut self, w: f32, line_h: f32, in_target: bool) {
        if self.cur_x > 0.0 && self.col_w > 0.0 && self.cur_x + w > self.col_w + 0.5 {
            self.flush_line(false);
        }
        if in_target {
            let start = self.target_start.get_or_insert(self.cur_x);
            let _ = start;
            self.target_end = self.cur_x + w;
        }
        self.cur_x += w;
        self.cur_h = self.cur_h.max(line_h);
    }

    fn push_space(&mut self, w: f32) {
        if self.cur_x > 0.0 {
            self.cur_x += w;
        }
    }
}

fn collect_fragment_lines<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &mut FontRefCache<'f>,
    mc_slot: u32,
    target_slot: u32,
    col_w: f32,
) -> Vec<FragLine> {
    let def = ComputedStyle::default();
    let mc_style = styles.get(&mc_slot).unwrap_or(&def);
    let (_, default_lh, _) = resolve_line_height(mc_style, " ", resolve_font, font_cache);
    let mut collector = FragCollector::new(col_w, default_lh);
    walk_inline_children(
        dom,
        styles,
        resolve_font,
        font_cache,
        mc_slot,
        target_slot,
        false,
        0,
        &mut collector,
    );
    collector.flush_line(false);
    collector.lines
}

#[allow(clippy::too_many_arguments)]
fn walk_inline_children<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
    font_cache: &mut FontRefCache<'f>,
    parent_slot: u32,
    target_slot: u32,
    in_target: bool,
    depth: usize,
    collector: &mut FragCollector,
) {
    if depth > 64 {
        return;
    }
    let Some(parent) = dom.get(parent_slot) else {
        return;
    };
    let def = ComputedStyle::default();
    for &child_idx in &parent.children {
        let Some(child) = dom.get(child_idx) else {
            continue;
        };
        let style = styles.get(&child_idx).unwrap_or(&def);
        if style.display == Display::None {
            continue;
        }
        match &child.kind {
            NodeKind::Element { tag } if tag.eq_ignore_ascii_case("br") => {
                let (_, lh, _) = resolve_line_height(style, " ", resolve_font, font_cache);
                collector.cur_h = collector.cur_h.max(lh);
                collector.flush_line(true);
            }
            NodeKind::Element { .. } => {
                let next_target = in_target || child_idx == target_slot;
                walk_inline_children(
                    dom,
                    styles,
                    resolve_font,
                    font_cache,
                    child_idx,
                    target_slot,
                    next_target,
                    depth + 1,
                    collector,
                );
            }
            NodeKind::Text(raw) => {
                let pstyle = styles.get(&parent_slot).unwrap_or(&def);
                let norm = normalize_whitespace(raw, pstyle.white_space, false);
                if norm.is_empty() {
                    continue;
                }
                let (px, lh, axes) = resolve_line_height(pstyle, &norm, resolve_font, font_cache);
                let bytes = norm.as_bytes();
                let mut i = 0usize;
                while i < bytes.len() {
                    let start = i;
                    let is_ws = bytes[i].is_ascii_whitespace();
                    while i < bytes.len() && bytes[i].is_ascii_whitespace() == is_ws {
                        i += 1;
                    }
                    let tok = &norm[start..i];
                    let w = measure_word(pstyle, tok, px, axes, resolve_font, font_cache);
                    if is_ws {
                        collector.push_space(w);
                    } else {
                        collector.push_word(w, lh, in_target);
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::{Viewport, compute_layout};

    fn slot_by_id(dom: &SlabDom, id: &str) -> u32 {
        (0..dom.len() as u32)
            .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some(id))
            .expect("slot with id")
    }

    type MulticolCase = (&'static str, &'static str, [(f32, f32); 4]);

    const MULTICOL_CASES: &[MulticolCase] = &[
        (
            "horizontal-tb",
            "ltr",
            [(100.0, 70.0), (200.0, 50.0), (200.0, 70.0), (300.0, 50.0)],
        ),
        (
            "vertical-lr",
            "ltr",
            [
                (120.0, 50.0),
                (100.0, 150.0),
                (120.0, 150.0),
                (100.0, 250.0),
            ],
        ),
        (
            "vertical-rl",
            "ltr",
            [
                (100.0, 50.0),
                (120.0, 150.0),
                (100.0, 150.0),
                (120.0, 250.0),
            ],
        ),
        (
            "sideways-lr",
            "ltr",
            [
                (120.0, 260.0),
                (100.0, 160.0),
                (120.0, 160.0),
                (100.0, 60.0),
            ],
        ),
        (
            "sideways-rl",
            "ltr",
            [
                (100.0, 50.0),
                (120.0, 150.0),
                (100.0, 150.0),
                (120.0, 250.0),
            ],
        ),
        (
            "horizontal-tb",
            "rtl",
            [(310.0, 70.0), (210.0, 50.0), (210.0, 70.0), (110.0, 50.0)],
        ),
        (
            "vertical-lr",
            "rtl",
            [
                (120.0, 260.0),
                (100.0, 160.0),
                (120.0, 160.0),
                (100.0, 60.0),
            ],
        ),
        (
            "vertical-rl",
            "rtl",
            [
                (100.0, 260.0),
                (120.0, 160.0),
                (100.0, 160.0),
                (120.0, 60.0),
            ],
        ),
        (
            "sideways-lr",
            "rtl",
            [
                (120.0, 50.0),
                (100.0, 150.0),
                (120.0, 150.0),
                (100.0, 250.0),
            ],
        ),
        (
            "sideways-rl",
            "rtl",
            [
                (100.0, 260.0),
                (120.0, 160.0),
                (100.0, 160.0),
                (120.0, 60.0),
            ],
        ),
    ];

    #[test]
    fn fragments_inline_span_across_multicol_all_writing_modes_and_directions() {
        for (wm, dir, expected) in MULTICOL_CASES {
            let html = format!(
                r#"<!doctype html><html><head><style>
                    body {{ margin: 0; }}
                    .mc {{
                        visibility: hidden;
                        position: absolute;
                        left: 100px;
                        top: 50px;
                        columns: 3;
                        column-gap: 10px;
                        inline-size: 290px;
                        font: 20px/1 Ahem;
                        writing-mode: {wm};
                        direction: {dir};
                    }}
                </style></head><body>
                    <div class="mc" id="mc"><br><span id="t">XXXX XXXX XXXX XXXX</span></div>
                </body></html>"#
            );
            let dom = parse_html_chunked(&html);
            let styles = compute_styles(&dom);
            let layout = compute_layout(&dom, &styles, Viewport::default());
            let target = slot_by_id(&dom, "t");
            let rects = fragment_inline_rects_in_multicol(&dom, &styles, &layout, None, target)
                .unwrap_or_else(|| panic!("{wm} {dir}: expected fragmented rects"));
            assert_eq!(rects.len(), 4, "{wm} {dir}: got {rects:?}");
            for (i, (ex, ey)) in expected.iter().enumerate() {
                assert!(
                    (rects[i].x - ex).abs() < 0.5 && (rects[i].y - ey).abs() < 0.5,
                    "{wm} {dir} rect[{i}]: expected ({ex}, {ey}), got ({}, {})",
                    rects[i].x,
                    rects[i].y
                );
            }
        }
    }
}
