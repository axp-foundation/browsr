//! Collapsing of the vertical margins of blocks.

use super::fc::Fragment;
use super::sizing::BoxEdgesResolved;

/// Accumulator implementing CSS 2.1 §8.3.1 positive/negative margin collapsing.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct MarginCollapse {
    pos: f32,
    neg: f32,
}

impl MarginCollapse {
    pub(super) fn from_margin(m: f32) -> Self {
        if m >= 0.0 {
            Self { pos: m, neg: 0.0 }
        } else {
            Self { pos: 0.0, neg: m }
        }
    }

    pub(super) fn push(&mut self, m: f32) {
        if m >= 0.0 {
            self.pos = self.pos.max(m);
        } else {
            self.neg = self.neg.min(m);
        }
    }

    pub(super) fn resolve(self) -> f32 {
        self.pos + self.neg
    }
}

pub(super) fn collapse_pair(a: f32, b: f32) -> f32 {
    let mut mc = MarginCollapse::from_margin(a);
    if b != 0.0 {
        mc.push(b);
    }
    mc.resolve()
}

pub(super) fn is_self_collapsing_frag(frag: &Fragment) -> bool {
    frag.height == 0.0
        && frag.inline_runs.is_empty()
        && frag
            .children
            .iter()
            .all(|c| is_self_collapsing_frag(&c.fragment))
}

pub(super) fn advance_block_y(
    pending_margin: &mut MarginCollapse,
    flow_y: f32,
    cleared_y: f32,
    frag_h: f32,
    cedges: BoxEdgesResolved,
    frag: &Fragment,
    collapse_first_top: bool,
) -> (f32, f32, MarginCollapse, Option<f32>, bool) {
    let did_clear = cleared_y > flow_y;
    let is_empty = frag_h == 0.0 && cedges.v_bp() == 0.0 && is_self_collapsing_frag(frag);
    let eff_top = collapse_pair(cedges.margin[0], frag.margin_collapsed_top);
    let eff_bottom = collapse_pair(cedges.margin[2], frag.margin_collapsed_bottom);
    let (y_pos, top_collapse) = if collapse_first_top && !did_clear {
        pending_margin.push(eff_top);
        if is_empty {
            pending_margin.push(cedges.margin[0]);
            pending_margin.push(frag.margin_collapsed_top);
            pending_margin.push(cedges.margin[2]);
            pending_margin.push(frag.margin_collapsed_bottom);
        }
        (cleared_y, Some(pending_margin.resolve()))
    } else if did_clear {
        *pending_margin = MarginCollapse::default();
        (cleared_y + eff_top, None)
    } else {
        pending_margin.push(eff_top);
        (flow_y + pending_margin.resolve(), None)
    };
    let closes_top = did_clear || !is_empty;
    if is_empty {
        for m in [
            cedges.margin[0],
            frag.margin_collapsed_top,
            cedges.margin[2],
            frag.margin_collapsed_bottom,
        ] {
            pending_margin.push(m);
        }
        let next_flow = if did_clear { cleared_y } else { flow_y };
        (y_pos, next_flow, *pending_margin, top_collapse, closes_top)
    } else {
        (
            y_pos,
            y_pos + frag_h,
            MarginCollapse::from_margin(eff_bottom),
            top_collapse,
            closes_top,
        )
    }
}
