//! Interned deferred CSS math expressions (`calc`, `min`, `max`, `clamp`) preserving `%` + `px`.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// Compact `Copy` handle to an interned [`CalcOp`] expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CalcId(u32);

impl CalcId {
    /// Return the raw interned index.
    #[must_use]
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// Deferred CSS `<length-percentage>` math operation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CalcOp {
    /// Linear combination `px + pct%`.
    Linear {
        /// Constant CSS pixel term.
        px: f32,
        /// Percentage term (`0.0..=100.0`).
        pct: f32,
    },
    /// Minimum of two expressions.
    Min(CalcId, CalcId),
    /// Maximum of two expressions.
    Max(CalcId, CalcId),
    /// Clamped expression `clamp(low, value, high)`.
    Clamp {
        /// Minimum bound.
        low: CalcId,
        /// Preferred value.
        value: CalcId,
        /// Maximum bound.
        high: CalcId,
    },
    /// Absolute value of an expression.
    Abs(CalcId),
    /// Sum of two expressions.
    Add(CalcId, CalcId),
    /// Scalar multiplication of an expression.
    Scale(CalcId, f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum CalcKey {
    Linear(u32, u32),
    Min(u32, u32),
    Max(u32, u32),
    Clamp(u32, u32, u32),
    Abs(u32),
    Add(u32, u32),
    Scale(u32, u32),
}

impl CalcOp {
    fn key(self) -> CalcKey {
        match self {
            Self::Linear { px, pct } => CalcKey::Linear(norm_bits(px), norm_bits(pct)),
            Self::Min(a, b) => CalcKey::Min(a.0, b.0),
            Self::Max(a, b) => CalcKey::Max(a.0, b.0),
            Self::Clamp { low, value, high } => CalcKey::Clamp(low.0, value.0, high.0),
            Self::Abs(a) => CalcKey::Abs(a.0),
            Self::Add(a, b) => CalcKey::Add(a.0, b.0),
            Self::Scale(a, s) => CalcKey::Scale(a.0, norm_bits(s)),
        }
    }
}

fn norm_bits(v: f32) -> u32 {
    if v == 0.0 {
        0.0f32.to_bits()
    } else {
        v.to_bits()
    }
}

#[derive(Default)]
struct CalcStore {
    ops: Vec<CalcOp>,
    dedup: HashMap<CalcKey, CalcId>,
}

fn store() -> &'static Mutex<CalcStore> {
    static STORE: OnceLock<Mutex<CalcStore>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(CalcStore::default()))
}

/// Intern `op` and return a deduplicated [`CalcId`] handle.
#[must_use]
pub fn intern_calc(op: CalcOp) -> CalcId {
    let key = op.key();
    let Ok(mut guard) = store().lock() else {
        return CalcId(0);
    };
    if let Some(&id) = guard.dedup.get(&key) {
        return id;
    }
    let idx = u32::try_from(guard.ops.len()).unwrap_or(u32::MAX);
    if idx == u32::MAX {
        return CalcId(0);
    }
    let id = CalcId(idx);
    guard.ops.push(op);
    guard.dedup.insert(key, id);
    id
}

/// Return the stored [`CalcOp`] for `id`, if present.
#[must_use]
pub fn get_calc(id: CalcId) -> Option<CalcOp> {
    store().lock().ok()?.ops.get(id.0 as usize).copied()
}

/// Evaluate an interned [`CalcId`] against a percentage containing-block `base` in CSS pixels.
#[must_use]
pub fn eval_calc(id: CalcId, base: f32) -> f32 {
    eval_calc_depth(id, base, 0)
}

fn eval_calc_depth(id: CalcId, base: f32, depth: usize) -> f32 {
    if depth > 64 {
        return 0.0;
    }
    let Some(op) = get_calc(id) else {
        return 0.0;
    };
    let val = match op {
        CalcOp::Linear { px, pct } => base * pct / 100.0 + px,
        CalcOp::Min(a, b) => {
            eval_calc_depth(a, base, depth + 1).min(eval_calc_depth(b, base, depth + 1))
        }
        CalcOp::Max(a, b) => {
            eval_calc_depth(a, base, depth + 1).max(eval_calc_depth(b, base, depth + 1))
        }
        CalcOp::Clamp { low, value, high } => {
            let l = eval_calc_depth(low, base, depth + 1);
            let v = eval_calc_depth(value, base, depth + 1);
            let h = eval_calc_depth(high, base, depth + 1);
            v.min(h).max(l)
        }
        CalcOp::Abs(a) => eval_calc_depth(a, base, depth + 1).abs(),
        CalcOp::Add(a, b) => {
            eval_calc_depth(a, base, depth + 1) + eval_calc_depth(b, base, depth + 1)
        }
        CalcOp::Scale(a, s) => eval_calc_depth(a, base, depth + 1) * s,
    };
    if val.is_finite() { val } else { 0.0 }
}

/// Serialize an interned [`CalcId`] to CSS syntax.
#[must_use]
pub fn format_calc(id: CalcId) -> String {
    format_calc_depth(id, 0)
}

fn format_calc_depth(id: CalcId, depth: usize) -> String {
    if depth > 32 {
        return "0px".to_owned();
    }
    let Some(op) = get_calc(id) else {
        return "0px".to_owned();
    };
    match op {
        CalcOp::Linear { px, pct: 0.0 } => format!("{}px", fmt_num(px)),
        CalcOp::Linear { px: 0.0, pct } => format!("{}%", fmt_num(pct)),
        CalcOp::Linear { px, pct } => format!("calc({}% + {}px)", fmt_num(pct), fmt_num(px)),
        CalcOp::Min(a, b) => format!(
            "min({}, {})",
            format_calc_depth(a, depth + 1),
            format_calc_depth(b, depth + 1)
        ),
        CalcOp::Max(a, b) => format!(
            "max({}, {})",
            format_calc_depth(a, depth + 1),
            format_calc_depth(b, depth + 1)
        ),
        CalcOp::Clamp { low, value, high } => format!(
            "clamp({}, {}, {})",
            format_calc_depth(low, depth + 1),
            format_calc_depth(value, depth + 1),
            format_calc_depth(high, depth + 1)
        ),
        CalcOp::Abs(a) => format!("abs({})", format_calc_depth(a, depth + 1)),
        CalcOp::Add(a, b) => format!(
            "calc({} + {})",
            format_calc_depth(a, depth + 1),
            format_calc_depth(b, depth + 1)
        ),
        CalcOp::Scale(a, s) => {
            format!("calc({} * {})", format_calc_depth(a, depth + 1), fmt_num(s))
        }
    }
}

fn fmt_num(n: f32) -> String {
    if !n.is_finite() {
        return "0".to_owned();
    }
    let r = (n * 1000.0).round() / 1000.0;
    if (r - r.trunc()).abs() < 1e-6 {
        format!("{}", r as i64)
    } else {
        format!("{r:.3}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intern_dedups_and_evaluates_nested_math() {
        let a = intern_calc(CalcOp::Linear { px: 0.0, pct: 50.0 });
        let b = intern_calc(CalcOp::Linear {
            px: 120.0,
            pct: 0.0,
        });
        let lo = intern_calc(CalcOp::Linear { px: 10.0, pct: 0.0 });
        let c1 = intern_calc(CalcOp::Clamp {
            low: lo,
            value: a,
            high: b,
        });
        let c2 = intern_calc(CalcOp::Clamp {
            low: lo,
            value: a,
            high: b,
        });
        assert_eq!(c1, c2);
        assert_eq!(eval_calc(c1, 400.0), 120.0);
        assert_eq!(eval_calc(c1, 100.0), 50.0);
        assert_eq!(eval_calc(c1, 10.0), 10.0);
    }
}
