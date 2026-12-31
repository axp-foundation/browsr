//! Pure 2D CSS transform function parsing, formatting, and affine matrix composition.

use crate::color_types::split_top_level_commas;

/// Single 2D CSS transform function.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CssTransformOp {
    /// Translation `(dx, dy)` in CSS pixels.
    Translate(f64, f64),
    /// Non-uniform scaling `(sx, sy)`.
    Scale(f64, f64),
    /// Rotation angle in degrees.
    RotateDeg(f64),
    /// Skew angles `(ax, ay)` in degrees.
    SkewDeg(f64, f64),
    /// Explicit 2D affine matrix `[a, b, c, d, e, f]`.
    Matrix([f64; 6]),
}

fn parse_number(raw: &str) -> Option<f64> {
    let v = raw.trim().parse::<f64>().ok()?;
    v.is_finite().then_some(v)
}

fn parse_px(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if let Some(n) = s.strip_suffix("px").or_else(|| s.strip_suffix("PX")) {
        return parse_number(n);
    }
    let v = parse_number(s)?;
    (v == 0.0).then_some(0.0)
}

fn parse_angle_deg(raw: &str) -> Option<f64> {
    let lower = raw.trim().to_ascii_lowercase();
    if let Some(n) = lower.strip_suffix("deg") {
        return parse_number(n);
    }
    if let Some(n) = lower.strip_suffix("rad") {
        return parse_number(n).map(f64::to_degrees);
    }
    if let Some(n) = lower.strip_suffix("grad") {
        return parse_number(n).map(|v| v * 0.9);
    }
    if let Some(n) = lower.strip_suffix("turn") {
        return parse_number(n).map(|v| v * 360.0);
    }
    let v = parse_number(&lower)?;
    (v == 0.0).then_some(0.0)
}

fn parse_single_op(name: &str, args: &str) -> Option<CssTransformOp> {
    let parts = split_top_level_commas(args);
    match name.to_ascii_lowercase().as_str() {
        "translate" => match parts.as_slice() {
            [x] => Some(CssTransformOp::Translate(parse_px(x)?, 0.0)),
            [x, y] => Some(CssTransformOp::Translate(parse_px(x)?, parse_px(y)?)),
            _ => None,
        },
        "translatex" => match parts.as_slice() {
            [x] => Some(CssTransformOp::Translate(parse_px(x)?, 0.0)),
            _ => None,
        },
        "translatey" => match parts.as_slice() {
            [y] => Some(CssTransformOp::Translate(0.0, parse_px(y)?)),
            _ => None,
        },
        "scale" => match parts.as_slice() {
            [s] => {
                let v = parse_number(s)?;
                Some(CssTransformOp::Scale(v, v))
            }
            [sx, sy] => Some(CssTransformOp::Scale(parse_number(sx)?, parse_number(sy)?)),
            _ => None,
        },
        "scalex" => match parts.as_slice() {
            [sx] => Some(CssTransformOp::Scale(parse_number(sx)?, 1.0)),
            _ => None,
        },
        "scaley" => match parts.as_slice() {
            [sy] => Some(CssTransformOp::Scale(1.0, parse_number(sy)?)),
            _ => None,
        },
        "rotate" => match parts.as_slice() {
            [a] => Some(CssTransformOp::RotateDeg(parse_angle_deg(a)?)),
            _ => None,
        },
        "skew" => match parts.as_slice() {
            [ax] => Some(CssTransformOp::SkewDeg(parse_angle_deg(ax)?, 0.0)),
            [ax, ay] => Some(CssTransformOp::SkewDeg(
                parse_angle_deg(ax)?,
                parse_angle_deg(ay)?,
            )),
            _ => None,
        },
        "skewx" => match parts.as_slice() {
            [ax] => Some(CssTransformOp::SkewDeg(parse_angle_deg(ax)?, 0.0)),
            _ => None,
        },
        "skewy" => match parts.as_slice() {
            [ay] => Some(CssTransformOp::SkewDeg(0.0, parse_angle_deg(ay)?)),
            _ => None,
        },
        "matrix" if parts.len() == 6 => Some(CssTransformOp::Matrix([
            parse_number(parts[0])?,
            parse_number(parts[1])?,
            parse_number(parts[2])?,
            parse_number(parts[3])?,
            parse_number(parts[4])?,
            parse_number(parts[5])?,
        ])),
        _ => None,
    }
}

/// Parse a space-separated list of 2D CSS transform functions (or `"none"`).
#[must_use]
pub fn parse_transform_list(raw: &str) -> Option<Vec<CssTransformOp>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Some(Vec::new());
    }
    let mut ops = Vec::new();
    let mut rest = trimmed;
    while !rest.is_empty() {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let open = rest.find('(')?;
        let name = rest[..open].trim();
        let after_open = &rest[open + 1..];
        let mut depth = 0usize;
        let close = after_open.char_indices().find_map(|(i, ch)| match ch {
            '(' => {
                depth += 1;
                None
            }
            ')' if depth == 0 => Some(i),
            ')' => {
                depth -= 1;
                None
            }
            _ => None,
        })?;
        let args = &after_open[..close];
        ops.push(parse_single_op(name, args)?);
        rest = &after_open[close + 1..];
    }
    Some(ops)
}

fn fmt_num(v: f64) -> String {
    let v = if v.abs() < 1e-12 { 0.0 } else { v };
    if (v - v.round()).abs() < 1e-9 && v.abs() < 1e12 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.6}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

/// Format a slice of [`CssTransformOp`] values back into canonical CSS syntax.
#[must_use]
pub fn format_transform_list(ops: &[CssTransformOp]) -> String {
    if ops.is_empty() {
        return "none".to_owned();
    }
    ops.iter()
        .map(|op| match *op {
            CssTransformOp::Translate(x, y) => {
                format!("translate({}px, {}px)", fmt_num(x), fmt_num(y))
            }
            CssTransformOp::Scale(sx, sy) => format!("scale({}, {})", fmt_num(sx), fmt_num(sy)),
            CssTransformOp::RotateDeg(deg) => format!("rotate({}deg)", fmt_num(deg)),
            CssTransformOp::SkewDeg(ax, ay) => {
                format!("skew({}deg, {}deg)", fmt_num(ax), fmt_num(ay))
            }
            CssTransformOp::Matrix(m) => format!(
                "matrix({}, {}, {}, {}, {}, {})",
                fmt_num(m[0]),
                fmt_num(m[1]),
                fmt_num(m[2]),
                fmt_num(m[3]),
                fmt_num(m[4]),
                fmt_num(m[5])
            ),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn mul_affine(lhs: [f64; 6], rhs: [f64; 6]) -> [f64; 6] {
    let [a1, b1, c1, d1, e1, f1] = lhs;
    let [a2, b2, c2, d2, e2, f2] = rhs;
    [
        a1 * a2 + c1 * b2,
        b1 * a2 + d1 * b2,
        a1 * c2 + c1 * d2,
        b1 * c2 + d1 * d2,
        a1 * e2 + c1 * f2 + e1,
        b1 * e2 + d1 * f2 + f1,
    ]
}

/// Compose an ordered list of 2D CSS transforms into `[a, b, c, d, e, f]`.
#[must_use]
pub fn compose_affine_2d(ops: &[CssTransformOp]) -> [f64; 6] {
    let mut acc = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    for op in ops {
        let m = match *op {
            CssTransformOp::Translate(dx, dy) => [1.0, 0.0, 0.0, 1.0, dx, dy],
            CssTransformOp::Scale(sx, sy) => [sx, 0.0, 0.0, sy, 0.0, 0.0],
            CssTransformOp::RotateDeg(deg) => {
                let (sin, cos) = deg.to_radians().sin_cos();
                [cos, sin, -sin, cos, 0.0, 0.0]
            }
            CssTransformOp::SkewDeg(ax, ay) => [
                1.0,
                ay.to_radians().tan(),
                ax.to_radians().tan(),
                1.0,
                0.0,
                0.0,
            ],
            CssTransformOp::Matrix(m) => m,
        };
        acc = mul_affine(acc, m);
    }
    acc
}
