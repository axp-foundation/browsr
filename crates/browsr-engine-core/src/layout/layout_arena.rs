//! Deferred `calc()` expression table for `taffy::CalcHandle`.
//!
//! `taffy`'s built-in `calc()` resolver returns zero; this table evaluates deferred `calc()`,
//! `min()`, `max()`, and `clamp()` expressions against the percentage basis supplied by `taffy`.

use taffy::CalcHandle;

use super::entry::finite_or;
use crate::css::{CalcId, eval_calc};

/// Handle bits reserved by `taffy` for its length tag.
const CALC_HANDLE_SHIFT: u32 = 3;

/// Deferred `calc()` expression referenced by `taffy::CalcHandle`.
#[derive(Debug, Clone, Copy)]
enum CalcExpr {
    /// Linear expression: `basis * fraction + px`.
    Linear {
        px: f32,
        fraction: f32,
        non_negative: bool,
    },
    /// Interned math expression tree (`min`, `max`, `clamp`, nested `calc`).
    Math { id: CalcId, non_negative: bool },
}

/// `calc()` expressions referenced by the styles of one flex/grid container layout.
#[derive(Debug, Default)]
pub(super) struct CalcTable {
    exprs: Vec<CalcExpr>,
}

impl CalcTable {
    /// Store `calc(pct% + px)` and return its handle. A `non_negative` expression clamps at zero.
    pub(super) fn insert(&mut self, px: f32, pct: f32, non_negative: bool) -> CalcHandle {
        self.exprs.push(CalcExpr::Linear {
            px: finite_or(px, 0.0),
            fraction: finite_or(pct, 0.0) / 100.0,
            non_negative,
        });
        // The handle is one-based because `taffy` reserves the zero handle.
        CalcHandle::from_bits((self.exprs.len() as u64) << CALC_HANDLE_SHIFT)
    }

    /// Store a deferred [`CalcId`] expression and return its handle.
    pub(super) fn insert_math(&mut self, id: CalcId, non_negative: bool) -> CalcHandle {
        self.exprs.push(CalcExpr::Math { id, non_negative });
        CalcHandle::from_bits((self.exprs.len() as u64) << CALC_HANDLE_SHIFT)
    }

    pub(super) fn resolve(&self, handle: CalcHandle, basis: f32) -> f32 {
        let one_based = (handle.to_bits() >> CALC_HANDLE_SHIFT) as usize;
        let Some(expr) = one_based.checked_sub(1).and_then(|i| self.exprs.get(i)) else {
            return 0.0;
        };
        let (value, non_negative) = match *expr {
            CalcExpr::Linear {
                px,
                fraction,
                non_negative,
            } => (finite_or(basis * fraction + px, 0.0), non_negative),
            CalcExpr::Math { id, non_negative } => {
                (finite_or(eval_calc(id, basis), 0.0), non_negative)
            }
        };
        if non_negative { value.max(0.0) } else { value }
    }
}
