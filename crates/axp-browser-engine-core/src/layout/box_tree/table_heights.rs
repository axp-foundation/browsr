//! Table row-height and percentage cell-height resolution helpers.

use crate::css::{ComputedStyle, Length};

use super::block_fc::resolve_edges;
use super::fc::ConstraintSpace;

pub(super) fn resolve_cell_pct_h(
    style: &ComputedStyle,
    base_h: f32,
    space: ConstraintSpace,
) -> Option<f32> {
    let raw = match style.height {
        Length::Percent(pct) => base_h * pct / 100.0,
        Length::Calc { px, pct } if pct.abs() > 0.0 => base_h * pct / 100.0 + px,
        _ => return None,
    };
    let v_bp = if style.border_box_sizing {
        0.0
    } else {
        resolve_edges(style, space).v_bp()
    };
    let total = raw + v_bp;
    (total.is_finite() && total > 0.0).then_some(total)
}
