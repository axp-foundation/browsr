//! Inline formatting context min-content and max-content intrinsic width measurement.

use crate::css::{ClearMode, ComputedStyle, Float, StyleMap, WhiteSpace, apply_text_transform};
use crate::layout::text_measure::normalize_whitespace_cow;

use super::block_fc::{FontContext, resolve_edges};
use super::fc::{ConstraintSpace, SizingMode};
use super::inline_metrics::measure_token;
use super::intrinsic_sizing::measure_intrinsic_width;
use super::memo::LayoutMemo;
use super::tree::{BoxId, BoxKind, BoxTree, FormattingContext, HtmlLayoutHint};

enum InlineWalkEvent<'a> {
    Enter(BoxId, &'a ComputedStyle),
    LeaveInline(f32),
    BreakLine,
}

struct InlineMeasureAcc {
    is_min: bool,
    cur_line_w: f32,
    pending_space_w: f32,
    cur_run_w: f32,
    float_row_w: f32,
    max_w: f32,
}

impl InlineMeasureAcc {
    fn new(is_min: bool) -> Self {
        Self {
            is_min,
            cur_line_w: 0.0,
            pending_space_w: 0.0,
            cur_run_w: 0.0,
            float_row_w: 0.0,
            max_w: 0.0,
        }
    }

    fn push_float(&mut self, outer_w: f32, clear: ClearMode) {
        if clear != ClearMode::None {
            self.float_row_w = 0.0;
        }
        if self.is_min {
            self.max_w = self.max_w.max(outer_w);
        } else {
            self.float_row_w += outer_w;
            self.max_w = self
                .max_w
                .max(self.cur_line_w + self.pending_space_w + self.float_row_w);
        }
    }

    fn push_edge(&mut self, edge_w: f32) {
        if edge_w <= 0.0 {
            return;
        }
        if self.is_min {
            self.cur_run_w += edge_w;
            self.max_w = self.max_w.max(self.cur_run_w);
        } else {
            self.cur_line_w += self.pending_space_w + edge_w;
            self.pending_space_w = 0.0;
            self.max_w = self.max_w.max(self.cur_line_w);
        }
    }

    fn push_atom(&mut self, atom_w: f32) {
        if self.is_min {
            self.max_w = self.max_w.max(self.cur_run_w);
            self.cur_run_w = 0.0;
            self.max_w = self.max_w.max(atom_w);
        } else {
            self.cur_line_w += self.pending_space_w + atom_w;
            self.pending_space_w = 0.0;
            self.max_w = self.max_w.max(self.cur_line_w);
        }
    }

    fn push_unbreakable_atom(&mut self, atom_w: f32) {
        if self.is_min {
            self.cur_run_w += atom_w;
            self.max_w = self.max_w.max(self.cur_run_w);
        } else {
            self.cur_line_w += self.pending_space_w + atom_w;
            self.pending_space_w = 0.0;
            self.max_w = self.max_w.max(self.cur_line_w);
        }
    }

    fn break_line(&mut self) {
        self.pending_space_w = 0.0;
        self.max_w = self
            .max_w
            .max(self.cur_line_w + self.float_row_w)
            .max(self.cur_run_w);
        self.cur_line_w = 0.0;
        self.cur_run_w = 0.0;
        self.float_row_w = 0.0;
    }

    fn feed_text(&mut self, raw: &str, style: &ComputedStyle, fonts: FontContext<'_>) {
        let transformed = apply_text_transform(raw, style.text_transform);
        let preserve_ws = matches!(
            style.white_space,
            WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces
        );
        let no_wrap = matches!(style.white_space, WhiteSpace::NoWrap | WhiteSpace::Pre);
        let normalized = normalize_whitespace_cow(&transformed, style.white_space, false);
        if normalized.is_empty() {
            return;
        }
        for (seg_idx, seg) in normalized.split('\n').enumerate() {
            if seg_idx > 0 {
                self.break_line();
            }
            if seg.is_empty() {
                continue;
            }
            if self.is_min && no_wrap {
                let w = measure_token(seg, style, fonts);
                self.cur_run_w += w;
                self.max_w = self.max_w.max(self.cur_run_w);
                continue;
            }
            self.feed_segment(seg, style, fonts, preserve_ws);
        }
    }

    fn feed_segment(
        &mut self,
        seg: &str,
        style: &ComputedStyle,
        fonts: FontContext<'_>,
        preserve_ws: bool,
    ) {
        let break_all = self.is_min
            && style
                .rare
                .as_deref()
                .and_then(|r| r.get("word-break"))
                .is_some_and(|v| v.eq_ignore_ascii_case("break-all"));
        let mut start = 0usize;
        while start < seg.len() {
            let rest = &seg[start..];
            let is_ws = rest.starts_with(' ');
            let len = if is_ws {
                rest.find(|c| c != ' ').unwrap_or(rest.len())
            } else {
                rest.find(' ').unwrap_or(rest.len())
            };
            let tok = &rest[..len];
            start += len;
            if is_ws && self.is_min {
                self.max_w = self.max_w.max(self.cur_run_w);
                self.cur_run_w = 0.0;
            } else if is_ws && !preserve_ws {
                if self.cur_line_w > 0.0 && self.pending_space_w == 0.0 {
                    self.pending_space_w = measure_token(tok, style, fonts);
                }
            } else if break_all {
                for (i, ch) in tok.char_indices() {
                    let ch_str = &tok[i..i + ch.len_utf8()];
                    let cw = measure_token(ch_str, style, fonts);
                    self.cur_run_w += cw;
                    self.max_w = self.max_w.max(self.cur_run_w);
                    self.cur_run_w = 0.0;
                }
            } else if self.is_min {
                let w = measure_token(tok, style, fonts);
                self.cur_run_w += w;
                self.max_w = self.max_w.max(self.cur_run_w);
            } else {
                let w = measure_token(tok, style, fonts);
                self.cur_line_w += self.pending_space_w + w;
                self.pending_space_w = 0.0;
                self.max_w = self.max_w.max(self.cur_line_w);
            }
        }
    }

    fn finish(self) -> f32 {
        self.max_w
            .max(self.cur_line_w + self.float_row_w)
            .max(self.cur_run_w)
            .max(0.0)
    }
}

pub(super) fn measure_text_intrinsic_width(
    raw: &str,
    style: &ComputedStyle,
    fonts: FontContext<'_>,
    mode: SizingMode,
) -> f32 {
    let mut acc = InlineMeasureAcc::new(mode == SizingMode::MinContent);
    acc.feed_text(raw, style, fonts);
    acc.finish()
}

pub(super) fn measure_inline_intrinsic_width(
    tree: &BoxTree,
    root_id: BoxId,
    container_style: &ComputedStyle,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
) -> f32 {
    let quirks_no_wrap_img = tree.quirks_mode()
        && tree
            .get(root_id)
            .is_some_and(|n| n.kind == BoxKind::TableCell);
    let mut acc = InlineMeasureAcc::new(space.sizing_mode == SizingMode::MinContent);
    let mut stack: Vec<InlineWalkEvent<'_>> = tree
        .children(root_id)
        .iter()
        .rev()
        .map(|&cid| InlineWalkEvent::Enter(cid, container_style))
        .collect();

    while let Some(ev) = stack.pop() {
        let (cid, inherited) = match ev {
            InlineWalkEvent::LeaveInline(right_edge) => {
                acc.push_edge(right_edge);
                continue;
            }
            InlineWalkEvent::BreakLine => {
                acc.break_line();
                continue;
            }
            InlineWalkEvent::Enter(cid, inherited) => (cid, inherited),
        };
        let Some(cnode) = tree.get(cid) else {
            continue;
        };
        if cnode.out_of_flow.is_some() {
            continue;
        }
        let cstyle = if cnode.pseudo.is_some() {
            tree.node_style(cnode, styles, inherited)
        } else {
            cnode
                .dom_slot
                .and_then(|s| styles.get(&s))
                .unwrap_or(inherited)
        };
        if cnode.float != Float::None {
            let cedges = resolve_edges(cstyle, space);
            let inner = measure_intrinsic_width(tree, cid, styles, space, fonts, memo);
            acc.push_float(
                (inner + cedges.h_bp() + cedges.h_margin()).max(0.0),
                cstyle.clear,
            );
            continue;
        }
        visit_inline_node(
            tree,
            cid,
            cnode,
            cstyle,
            inherited,
            container_style,
            quirks_no_wrap_img,
            styles,
            space,
            fonts,
            memo,
            &mut acc,
            &mut stack,
        );
    }
    acc.finish()
}

#[allow(clippy::too_many_arguments)]
fn visit_inline_node<'a>(
    tree: &BoxTree,
    cid: BoxId,
    cnode: &super::tree::LayoutBoxNode,
    cstyle: &'a ComputedStyle,
    inherited: &'a ComputedStyle,
    container_style: &ComputedStyle,
    quirks_no_wrap_img: bool,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    memo: &mut LayoutMemo,
    acc: &mut InlineMeasureAcc,
    stack: &mut Vec<InlineWalkEvent<'a>>,
) {
    match cnode.kind {
        BoxKind::Marker => {
            let pos = cnode
                .dom_slot
                .and_then(|s| styles.get(&s))
                .map_or(inherited.list_style_position, |es| es.list_style_position);
            if pos == crate::css::ListStylePosition::Outside {
                return;
            }
            if let Some(raw) = cnode.text.as_deref() {
                acc.feed_text(raw, cstyle, fonts);
            }
        }
        BoxKind::Text | BoxKind::Pseudo => {
            if let Some(raw) = cnode.text.as_deref() {
                acc.feed_text(raw, cstyle, fonts);
            }
        }
        BoxKind::Inline if tree.html_hint(cid) == Some(HtmlLayoutHint::Br) => {
            acc.break_line();
        }
        BoxKind::Inline
            if cstyle.writing_mode.is_vertical() == container_style.writing_mode.is_vertical() =>
        {
            let cedges = resolve_edges(cstyle, space);
            let left_edge = cedges.border[3] + cedges.padding[3] + cedges.margin[3];
            let right_edge = cedges.border[1] + cedges.padding[1] + cedges.margin[1];
            acc.push_edge(left_edge);
            stack.push(InlineWalkEvent::LeaveInline(right_edge));
            for &grand in tree.children(cid).iter().rev() {
                stack.push(InlineWalkEvent::Enter(grand, cstyle));
            }
        }
        BoxKind::Replaced if quirks_no_wrap_img => {
            let cedges = resolve_edges(cstyle, space);
            let inner = measure_intrinsic_width(tree, cid, styles, space, fonts, memo);
            acc.push_unbreakable_atom(inner + cedges.h_bp() + cedges.h_margin());
        }
        BoxKind::Inline
        | BoxKind::InlineBlock
        | BoxKind::InlineFlex
        | BoxKind::InlineGrid
        | BoxKind::Replaced
        | BoxKind::Flex
        | BoxKind::Grid
        | BoxKind::Table => {
            let cedges = resolve_edges(cstyle, space);
            let inner = measure_intrinsic_width(tree, cid, styles, space, fonts, memo);
            acc.push_atom(inner + cedges.h_bp() + cedges.h_margin());
        }
        BoxKind::Block if cnode.formatting_context == FormattingContext::Replaced => {
            acc.break_line();
            let cedges = resolve_edges(cstyle, space);
            let inner = measure_intrinsic_width(tree, cid, styles, space, fonts, memo);
            acc.push_atom(inner + cedges.h_bp() + cedges.h_margin());
            acc.break_line();
        }
        BoxKind::Block => {
            acc.break_line();
            stack.push(InlineWalkEvent::BreakLine);
            for &grand in tree.children(cid).iter().rev() {
                stack.push(InlineWalkEvent::Enter(grand, cstyle));
            }
        }
        _ => {
            for &grand in tree.children(cid).iter().rev() {
                stack.push(InlineWalkEvent::Enter(grand, cstyle));
            }
        }
    }
}
