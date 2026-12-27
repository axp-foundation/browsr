//! Line-box accumulator and inline element bounds tracking for inline flow layout.
#![allow(dead_code)]

use std::collections::HashMap;

use skrifa::FontRef;

use crate::shaping_metrics::VariableAxisConfig;

use super::inline_flow::FlatTextPiece;
use super::text_measure::measure_line_width;
use super::tree::{InlineRun, Rect};

pub(super) struct PendingRun<'f> {
    run: InlineRun,
    ancestors: Vec<u32>,
    font: Option<FontRef<'f>>,
}

pub(super) struct LineBuilder<'f> {
    pub(super) runs: Vec<InlineRun>,
    pub(super) line_runs: Vec<PendingRun<'f>>,
    pub(super) line_anchors: Vec<(f32, Vec<u32>)>,
    pub(super) elem_bounds: Vec<(u32, Rect)>,
    elem_index: HashMap<u32, usize>,
    pub(super) cursor_x: f32,
    pub(super) line_y: f32,
    line_h: f32,
    pub(super) max_line_w: f32,
}

impl<'f> LineBuilder<'f> {
    pub(super) fn new() -> Self {
        Self {
            runs: Vec::new(),
            line_runs: Vec::new(),
            line_anchors: Vec::new(),
            elem_bounds: Vec::new(),
            elem_index: HashMap::new(),
            cursor_x: 0.0,
            line_y: 0.0,
            line_h: 0.0,
            max_line_w: 0.0,
        }
    }

    pub(super) fn flush_line(&mut self, min_height: f32) {
        if let Some(pending) = self.line_runs.last_mut()
            && pending.run.text.ends_with(' ')
        {
            let trimmed = pending.run.text.trim_end_matches(' ');
            if trimmed.is_empty() {
                self.cursor_x = pending.run.x.max(0.0);
                let _ = self.line_runs.pop();
            } else {
                let axes =
                    VariableAxisConfig::from_css(pending.run.font_weight, pending.run.font_stretch)
                        .with_italic(pending.run.font_italic)
                        .with_optical_size(pending.run.font_size);
                let new_w =
                    measure_line_width(pending.font.as_ref(), trimmed, pending.run.font_size, axes);
                pending.run.width = new_w;
                pending.run.text = trimmed.to_owned();
                self.cursor_x = (pending.run.x + new_w).max(0.0);
            }
        }
        let h = self.line_h.max(min_height);
        for PendingRun {
            mut run, ancestors, ..
        } in self.line_runs.drain(..)
        {
            let own_h = run.height.min(h);
            let run_y = self.line_y + (h - own_h).max(0.0);
            run.y = self.line_y;
            run.height = h;
            let run_rect = Rect {
                x: run.x,
                y: run_y,
                width: run.width,
                height: own_h,
            };
            for anc in ancestors {
                record_elem_rect(&mut self.elem_bounds, &mut self.elem_index, anc, run_rect);
            }
            self.runs.push(run);
        }
        for (ax, ancestors) in self.line_anchors.drain(..) {
            let anchor_rect = Rect {
                x: ax,
                y: self.line_y,
                width: 0.0,
                height: 0.0,
            };
            for anc in ancestors {
                if !self.elem_index.contains_key(&anc) {
                    let idx = self.elem_bounds.len();
                    self.elem_bounds.push((anc, anchor_rect));
                    self.elem_index.insert(anc, idx);
                }
            }
        }
        self.max_line_w = self.max_line_w.max(self.cursor_x);
        self.line_y += h;
        self.cursor_x = 0.0;
        self.line_h = 0.0;
    }

    pub(super) fn push_segment(
        &mut self,
        piece: &FlatTextPiece,
        font_ref: Option<&FontRef<'f>>,
        seg: &str,
        seg_w: f32,
        seg_h: f32,
    ) {
        if seg.is_empty() {
            return;
        }
        self.line_h = self.line_h.max(seg_h);
        if let Some(pending) = self.line_runs.last_mut()
            && pending.run.slot_index == piece.slot_index
        {
            pending.run.text.push_str(seg);
            pending.run.width += seg_w;
        } else {
            self.line_runs.push(PendingRun {
                run: InlineRun {
                    slot_index: piece.slot_index,
                    text: seg.to_owned(),
                    x: self.cursor_x,
                    y: self.line_y,
                    width: seg_w,
                    height: seg_h,
                    background: piece.background,
                    color: piece.color,
                    font_size: piece.font_size,
                    font_weight: piece.font_weight,
                    font_italic: piece.font_italic,
                    font_stretch: piece.font_stretch,
                    opacity: piece.opacity,
                },
                ancestors: piece.ancestors.clone(),
                font: font_ref.cloned(),
            });
        }
        self.cursor_x += seg_w;
    }
}

fn record_elem_rect(
    bounds: &mut Vec<(u32, Rect)>,
    index: &mut HashMap<u32, usize>,
    slot_idx: u32,
    r: Rect,
) {
    if let Some(&idx) = index.get(&slot_idx)
        && let Some((_, existing)) = bounds.get_mut(idx)
    {
        if existing.width == 0.0 && existing.height == 0.0 {
            *existing = r;
            return;
        }
        let x0 = existing.x.min(r.x);
        let y0 = existing.y.min(r.y);
        let x1 = (existing.x + existing.width).max(r.x + r.width);
        let y1 = (existing.y + existing.height).max(r.y + r.height);
        *existing = Rect {
            x: x0,
            y: y0,
            width: (x1 - x0).max(0.0),
            height: (y1 - y0).max(0.0),
        };
    } else {
        let idx = bounds.len();
        bounds.push((slot_idx, r));
        index.insert(slot_idx, idx);
    }
}
