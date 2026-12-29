//! Dimensional `calc()` / math-function evaluator for CSS Color 4 channel parsing.

use super::color_value::{parse_angle_f64, strip_fn};

pub(super) fn find_split_op(src: &str, ops: &[u8]) -> Option<(usize, u8)> {
    let mut depth = 0usize;
    let bytes = src.as_bytes();
    for (i, &b) in bytes.iter().enumerate().rev() {
        match b {
            b')' => depth += 1,
            b'(' => depth = depth.saturating_sub(1),
            c if depth == 0 && ops.contains(&c) => {
                let prev = src[..i].trim_end();
                if prev.ends_with(|x: char| x.is_ascii_alphanumeric() || matches!(x, ')' | '%'))
                    && (c != b'+' && c != b'-' || i > 0 && bytes[i - 1].is_ascii_whitespace())
                {
                    return Some((i, c));
                }
            }
            _ => {}
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CalcDim {
    Number,
    Length,
    Angle,
    Percent,
}

fn combine_add_dim(a: CalcDim, b: CalcDim, is_hue: bool) -> Option<CalcDim> {
    if a == b {
        return Some(a);
    }
    match (a, b) {
        (CalcDim::Number, CalcDim::Percent) | (CalcDim::Percent, CalcDim::Number) => {
            Some(CalcDim::Number)
        }
        (CalcDim::Number, CalcDim::Angle) | (CalcDim::Angle, CalcDim::Number) if is_hue => {
            Some(CalcDim::Angle)
        }
        _ => None,
    }
}

/// Evaluate a CSS Color 4/5 math expression inside a color function argument.
pub fn eval_color_calc(
    expr: &str,
    scale: f64,
    font_size_px: f64,
    container: Option<(f64, f64)>,
    is_hue: bool,
    vars: &[(&str, Option<f64>)],
) -> Option<f64> {
    let (val, dim) = eval_color_calc_dim(expr, scale, font_size_px, container, is_hue, vars)?;
    let ok = if is_hue {
        matches!(dim, CalcDim::Angle | CalcDim::Number)
    } else {
        matches!(dim, CalcDim::Number | CalcDim::Percent)
    };
    ok.then_some(val)
}

fn eval_calc_clamp(
    inner: &str,
    scale: f64,
    font_size_px: f64,
    container: Option<(f64, f64)>,
    is_hue: bool,
    vars: &[(&str, Option<f64>)],
) -> Option<(f64, CalcDim)> {
    let parts = super::color_types::split_top_level_commas(inner);
    if parts.len() != 3 {
        return None;
    }
    let opt = |p: &str| {
        if p.trim().eq_ignore_ascii_case("none") {
            Some(None)
        } else {
            eval_color_calc_dim(p, scale, font_size_px, container, is_hue, vars).map(Some)
        }
    };
    let lo = opt(parts[0])?;
    let (val, mut dim) =
        eval_color_calc_dim(parts[1], scale, font_size_px, container, is_hue, vars)?;
    let hi = opt(parts[2])?;
    let capped = match hi {
        Some((h, hd)) => {
            dim = combine_add_dim(dim, hd, is_hue)?;
            val.min(h)
        }
        None => val,
    };
    let out = match lo {
        Some((l, ld)) => {
            dim = combine_add_dim(dim, ld, is_hue)?;
            l.max(capped)
        }
        None => capped,
    };
    Some((out, dim))
}

fn eval_calc_variadic(
    inner: &str,
    scale: f64,
    font_size_px: f64,
    container: Option<(f64, f64)>,
    is_hue: bool,
    vars: &[(&str, Option<f64>)],
    fold: fn(f64, f64) -> f64,
) -> Option<(f64, CalcDim)> {
    let mut iter = super::color_types::split_top_level_commas(inner)
        .into_iter()
        .map(|p| eval_color_calc_dim(p, scale, font_size_px, container, is_hue, vars));
    let (mut acc, mut dim) = iter.next()??;
    for item in iter {
        let (v, d) = item?;
        dim = combine_add_dim(dim, d, is_hue)?;
        acc = fold(acc, v);
    }
    Some((acc, dim))
}

fn parse_cq_length(s: &str, container: Option<(f64, f64)>) -> Option<f64> {
    let lower = s.to_ascii_lowercase();
    let (cw, ch) = container.unwrap_or((0.0, 0.0));
    let (num, basis) = if let Some(n) = lower.strip_suffix("cqmin") {
        (n, cw.min(ch))
    } else if let Some(n) = lower.strip_suffix("cqmax") {
        (n, cw.max(ch))
    } else if let Some(n) = lower
        .strip_suffix("cqw")
        .or_else(|| lower.strip_suffix("cqi"))
    {
        (n, cw)
    } else {
        let n = lower
            .strip_suffix("cqh")
            .or_else(|| lower.strip_suffix("cqb"))?;
        (n, ch)
    };
    let v = num.trim().parse::<f64>().ok()?;
    v.is_finite().then_some(v * basis / 100.0)
}

fn eval_calc_atom(
    s: &str,
    scale: f64,
    font_size_px: f64,
    container: Option<(f64, f64)>,
    is_hue: bool,
    vars: &[(&str, Option<f64>)],
) -> Option<(f64, CalcDim)> {
    if s.eq_ignore_ascii_case("nan") {
        return Some((f64::NAN, CalcDim::Number));
    }
    if s.eq_ignore_ascii_case("infinity") {
        return Some((f64::INFINITY, CalcDim::Number));
    }
    if s.eq_ignore_ascii_case("-infinity") {
        return Some((f64::NEG_INFINITY, CalcDim::Number));
    }
    for &(name, val) in vars {
        if s.eq_ignore_ascii_case(name) {
            let dim = if is_hue && name.eq_ignore_ascii_case("h") {
                CalcDim::Angle
            } else {
                CalcDim::Number
            };
            return Some((val.unwrap_or(0.0), dim));
        }
    }
    if let Some(px) = s.strip_suffix("px") {
        return px.trim().parse::<f64>().ok().map(|v| (v, CalcDim::Length));
    }
    if let Some(em) = s.strip_suffix("em") {
        return em
            .trim()
            .parse::<f64>()
            .ok()
            .map(|v| (v * font_size_px, CalcDim::Length));
    }
    if let Some(cq) = parse_cq_length(s, container) {
        return Some((cq, CalcDim::Length));
    }
    if let Some(deg) = parse_angle_f64(s) {
        return Some((deg, CalcDim::Angle));
    }
    if let Some(p) = s.strip_suffix('%') {
        return p
            .trim()
            .parse::<f64>()
            .ok()
            .map(|v| (v * (scale / 100.0), CalcDim::Percent));
    }
    s.parse::<f64>().ok().map(|v| (v, CalcDim::Number))
}

fn eval_color_calc_dim(
    expr: &str,
    scale: f64,
    font_size_px: f64,
    container: Option<(f64, f64)>,
    is_hue: bool,
    vars: &[(&str, Option<f64>)],
) -> Option<(f64, CalcDim)> {
    let s = expr.trim();
    if let Some(inner) = strip_fn(s, "calc(") {
        return eval_color_calc_dim(inner, scale, font_size_px, container, is_hue, vars);
    }
    if let Some(inner) = strip_fn(s, "sign(") {
        let (v, _) = eval_color_calc_dim(inner, 1.0, font_size_px, container, false, vars)?;
        let out = if v > 0.0 {
            1.0
        } else if v < 0.0 {
            -1.0
        } else {
            0.0
        };
        return Some((out, CalcDim::Number));
    }
    if let Some(inner) = strip_fn(s, "abs(") {
        let (v, d) = eval_color_calc_dim(inner, scale, font_size_px, container, is_hue, vars)?;
        return Some((v.abs(), d));
    }
    if let Some(inner) = strip_fn(s, "min(") {
        return eval_calc_variadic(
            inner,
            scale,
            font_size_px,
            container,
            is_hue,
            vars,
            f64::min,
        );
    }
    if let Some(inner) = strip_fn(s, "max(") {
        return eval_calc_variadic(
            inner,
            scale,
            font_size_px,
            container,
            is_hue,
            vars,
            f64::max,
        );
    }
    if let Some(inner) = strip_fn(s, "clamp(") {
        return eval_calc_clamp(inner, scale, font_size_px, container, is_hue, vars);
    }
    if let Some((i, op)) = find_split_op(s, b"+-").or_else(|| find_split_op(s, b"*/")) {
        let (l, ld) = eval_color_calc_dim(&s[..i], scale, font_size_px, container, is_hue, vars)?;
        let (r, rd) =
            eval_color_calc_dim(&s[i + 1..], scale, font_size_px, container, is_hue, vars)?;
        return match op {
            b'+' => combine_add_dim(ld, rd, is_hue).map(|d| (l + r, d)),
            b'-' => combine_add_dim(ld, rd, is_hue).map(|d| (l - r, d)),
            b'*' => match (ld, rd) {
                (CalcDim::Number, d) | (d, CalcDim::Number) => Some((l * r, d)),
                _ => None,
            },
            _ => (rd == CalcDim::Number).then_some((l / r, ld)),
        };
    }
    if let Some(inner) = s.strip_prefix('(').and_then(|x| x.strip_suffix(')')) {
        return eval_color_calc_dim(inner, scale, font_size_px, container, is_hue, vars);
    }
    if let Some(rest) = s.strip_prefix('-') {
        return eval_color_calc_dim(rest, scale, font_size_px, container, is_hue, vars)
            .map(|(v, d)| (-v, d));
    }
    if let Some(rest) = s.strip_prefix('+') {
        return eval_color_calc_dim(rest, scale, font_size_px, container, is_hue, vars);
    }
    eval_calc_atom(s, scale, font_size_px, container, is_hue, vars)
}
