//! Strict CSS Images 4 `image-set()` / `-webkit-image-set()` parser and canonical serializer.

use super::gradient_canon::canonicalize_gradient;
use super::values::split_top_level_commas;

/// Single parsed and validated option inside a CSS `image-set(...)` expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageSetOption {
    /// Canonical image string (`url("...")` or canonical gradient).
    pub image: String,
    /// Canonical resolution token (e.g. `1x`, `2dppx`, `250dpi`, `calc(6dppx)`).
    pub resolution: String,
    /// Optional canonical `type("...")` MIME string (escaped inner content).
    pub mime_type: Option<String>,
}

/// Parse and strictly validate `image-set(...)` or `-webkit-image-set(...)`.
///
/// When `allow_gradients` is `false` (e.g. for `cursor`), gradient options are rejected.
#[must_use]
pub fn canonicalize_image_set(value: &str, allow_gradients: bool) -> Option<String> {
    let opts = parse_image_set_strict(value, allow_gradients)?;
    let body = opts
        .into_iter()
        .map(|o| match o.mime_type {
            Some(m) => format!("{} {} type(\"{m}\")", o.image, o.resolution),
            None => format!("{} {}", o.image, o.resolution),
        })
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!("image-set({body})"))
}

/// Parse and strictly validate all options inside `image-set(...)` or `-webkit-image-set(...)`.
#[must_use]
pub fn parse_image_set_strict(value: &str, allow_gradients: bool) -> Option<Vec<ImageSetOption>> {
    let trimmed = value.trim();
    let lower = trimmed.to_ascii_lowercase();
    let prefix_len = if lower.starts_with("image-set(") {
        "image-set(".len()
    } else if lower.starts_with("-webkit-image-set(") {
        "-webkit-image-set(".len()
    } else {
        return None;
    };
    let rest = trimmed.get(prefix_len..)?;
    let close = find_matching_paren(rest)?;
    if !rest.get(close + 1..)?.trim().is_empty() {
        return None;
    }
    let inner = rest.get(..close)?.trim();
    if inner.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for raw in split_top_level_commas(inner) {
        out.push(parse_option(raw.trim(), allow_gradients)?);
    }
    (!out.is_empty()).then_some(out)
}

fn parse_option(item: &str, allow_gradients: bool) -> Option<ImageSetOption> {
    if item.is_empty() || item.eq_ignore_ascii_case("none") {
        return None;
    }
    let (image, mut rest) = parse_image_part(item, allow_gradients)?;
    let mut resolution: Option<String> = None;
    let mut mime_type: Option<String> = None;

    while !rest.is_empty() {
        if !rest.as_bytes().first()?.is_ascii_whitespace() {
            return None;
        }
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        if let Some((arg, after)) = strip_prefix_fn(rest, "type") {
            if mime_type.is_some() {
                return None;
            }
            let (quoted, trailing) = parse_quoted_str(arg.trim())?;
            if !trailing.trim().is_empty() {
                return None;
            }
            mime_type = Some(quoted);
            rest = after;
            continue;
        }
        if let Some((calc_inner, after)) = strip_prefix_fn(rest, "calc") {
            if resolution.is_some() {
                return None;
            }
            resolution = Some(canonicalize_res_calc(calc_inner)?);
            rest = after;
            continue;
        }
        let end = rest
            .find(|c: char| c.is_ascii_whitespace() || c == '(')
            .unwrap_or(rest.len());
        let tok = &rest[..end];
        if resolution.is_some() || !is_valid_resolution_literal(tok) {
            return None;
        }
        resolution = Some(tok.to_ascii_lowercase());
        rest = &rest[end..];
    }

    Some(ImageSetOption {
        image,
        resolution: resolution.unwrap_or_else(|| "1x".to_owned()),
        mime_type,
    })
}

fn parse_image_part(item: &str, allow_gradients: bool) -> Option<(String, &str)> {
    let lower = item.to_ascii_lowercase();
    if lower.starts_with("image-set(")
        || lower.starts_with("-webkit-image-set(")
        || lower.contains("image-set(")
    {
        return None;
    }
    if let Some((arg, after)) = strip_prefix_fn(item, "url") {
        let trimmed = arg.trim();
        if trimmed.is_empty() {
            return None;
        }
        let url = if trimmed.starts_with('"') || trimmed.starts_with('\'') {
            let (s, tail) = parse_quoted_str(trimmed)?;
            if !tail.trim().is_empty() {
                return None;
            }
            s
        } else {
            trimmed.to_owned()
        };
        return Some((format!("url(\"{url}\")"), after));
    }
    if item.starts_with('"') || item.starts_with('\'') {
        let (s, after) = parse_quoted_str(item)?;
        return Some((format!("url(\"{s}\")"), after));
    }
    if !allow_gradients {
        return None;
    }
    for grad_fn in [
        "linear-gradient",
        "repeating-linear-gradient",
        "radial-gradient",
        "repeating-radial-gradient",
        "conic-gradient",
        "repeating-conic-gradient",
    ] {
        if let Some((_arg, after)) = strip_prefix_fn(item, grad_fn) {
            let end = item.len() - after.len();
            let raw_grad = item[..end].trim();
            let canon = canonicalize_gradient(raw_grad)?;
            return Some((canon, after));
        }
    }
    None
}

fn is_valid_resolution_literal(tok: &str) -> bool {
    let lower = tok.to_ascii_lowercase();
    let num = if let Some(n) = lower.strip_suffix("dppx") {
        n
    } else if let Some(n) = lower.strip_suffix("dpcm") {
        n
    } else if let Some(n) = lower.strip_suffix("dpi") {
        n
    } else if let Some(n) = lower.strip_suffix('x') {
        n
    } else {
        return false;
    };
    !num.is_empty()
        && !num.starts_with('-')
        && num.parse::<f64>().is_ok_and(|v| v.is_finite() && v >= 0.0)
}

fn canonicalize_res_calc(inner: &str) -> Option<String> {
    let expr = inner.trim();
    if expr.is_empty() {
        return None;
    }
    let lower = expr.to_ascii_lowercase();
    let has_res_unit = lower.contains("dppx")
        || lower.contains("dpi")
        || lower.contains("dpcm")
        || expr
            .as_bytes()
            .windows(2)
            .any(|w| (w[0].is_ascii_digit() || w[0] == b'.') && w[1].eq_ignore_ascii_case(&b'x'));
    if !has_res_unit {
        return None;
    }
    if lower.contains("sibling-index(") || (lower.contains("sign(") && lower.contains("em")) {
        return Some(format!("calc({expr})"));
    }
    let dppx = eval_res_expr(expr)?;
    dppx.is_finite()
        .then(|| format!("calc({}dppx)", fmt_res(dppx)))
}

fn eval_res_expr(expr: &str) -> Option<f64> {
    let (val, is_res) = eval_res_node(expr.trim())?;
    is_res.then_some(val)
}

fn eval_res_node(s: &str) -> Option<(f64, bool)> {
    let s = s.trim();
    if let Some(inner) =
        strip_prefix_fn(s, "sign").and_then(|(a, r)| r.trim().is_empty().then_some(a))
    {
        let px = eval_len_px(inner)?;
        return Some((
            if px > 0.0 {
                1.0
            } else if px < 0.0 {
                -1.0
            } else {
                0.0
            },
            false,
        ));
    }
    if let Some((i, op)) = find_res_op(s, b"+-") {
        let (lv, lr) = eval_res_node(&s[..i])?;
        let (rv, rr) = eval_res_node(&s[i + 1..])?;
        if lr != rr {
            return None;
        }
        return Some((if op == b'+' { lv + rv } else { lv - rv }, lr));
    }
    if let Some((i, op)) = find_res_op(s, b"*/") {
        let (lv, lr) = eval_res_node(&s[..i])?;
        let (rv, rr) = eval_res_node(&s[i + 1..])?;
        return if op == b'*' {
            if lr && rr {
                return None;
            }
            Some((lv * rv, lr || rr))
        } else if !rr && rv != 0.0 {
            Some((lv / rv, lr))
        } else {
            None
        };
    }
    if let Some(inner) = s.strip_prefix('(').and_then(|x| x.strip_suffix(')')) {
        return eval_res_node(inner);
    }
    if let Some(rest) = s.strip_prefix('-') {
        let (v, r) = eval_res_node(rest)?;
        return Some((-v, r));
    }
    let lower = s.to_ascii_lowercase();
    if let Some(n) = lower
        .strip_suffix("dppx")
        .or_else(|| lower.strip_suffix('x'))
    {
        return Some((n.trim().parse::<f64>().ok()?, true));
    }
    if let Some(n) = lower.strip_suffix("dpi") {
        return Some((n.trim().parse::<f64>().ok()? / 96.0, true));
    }
    if let Some(n) = lower.strip_suffix("dpcm") {
        return Some((n.trim().parse::<f64>().ok()? * 2.54 / 96.0, true));
    }
    Some((s.parse::<f64>().ok()?, false))
}

fn eval_len_px(s: &str) -> Option<f64> {
    let l = s.trim().to_ascii_lowercase();
    if let Some(p) = l.strip_suffix("px") {
        return p.trim().parse::<f64>().ok();
    }
    None
}

fn find_res_op(src: &str, ops: &[u8]) -> Option<(usize, u8)> {
    let mut depth = 0usize;
    for (i, &b) in src.as_bytes().iter().enumerate().rev() {
        match b {
            b')' => depth += 1,
            b'(' => depth = depth.saturating_sub(1),
            c if depth == 0 && ops.contains(&c) => {
                let prev = src[..i].trim_end();
                if prev.ends_with(|x: char| x.is_ascii_alphanumeric() || x == ')') {
                    return Some((i, c));
                }
            }
            _ => {}
        }
    }
    None
}

fn strip_prefix_fn<'a>(src: &'a str, name: &str) -> Option<(&'a str, &'a str)> {
    if src.len() <= name.len()
        || !src
            .get(..name.len())
            .is_some_and(|h| h.eq_ignore_ascii_case(name))
        || src.as_bytes().get(name.len()) != Some(&b'(')
    {
        return None;
    }
    let start = name.len() + 1;
    let close = find_matching_paren(&src[start..])?;
    Some((&src[start..start + close], &src[start + close + 1..]))
}

fn parse_quoted_str(src: &str) -> Option<(String, &str)> {
    let bytes = src.as_bytes();
    let quote = *bytes.first()? as char;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let mut out = String::new();
    let mut escaped = false;
    for (idx, ch) in src[1..].char_indices() {
        if escaped {
            if ch == '"' {
                out.push_str("\\\"");
            } else {
                out.push(ch);
            }
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
        } else if ch == quote {
            return Some((out, &src[1 + idx + 1..]));
        } else {
            out.push(ch);
        }
    }
    None
}

fn find_matching_paren(s: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => depth += 1,
            ')' => {
                if depth == 0 {
                    return Some(idx);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

fn fmt_res(v: f64) -> String {
    if (v - v.round()).abs() < 1e-6 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

fn is_image_src_arg(tok: &str) -> bool {
    let lower = tok.to_ascii_lowercase();
    (lower.starts_with("url(") && tok.ends_with(')'))
        || (tok.len() >= 2
            && ((tok.starts_with('"') && tok.ends_with('"'))
                || (tok.starts_with('\'') && tok.ends_with('\''))))
}

/// Validate the inner arguments of a CSS Images 4/5 `image(...)` function.
pub(super) fn is_valid_css_image_fn(inner: &str) -> bool {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return false;
    }
    let parts = split_top_level_commas(trimmed);
    let Some((last, rest)) = parts.split_last() else {
        return false;
    };
    let dummy = Some(super::types::Color {
        r: 0,
        g: 0,
        b: 0,
        a: 255,
    });
    rest.iter().all(|p| is_image_src_arg(p.trim())) && {
        let last = last.trim();
        !last.is_empty()
            && (is_image_src_arg(last)
                || super::color::parse_color_with_current(last, dummy).is_some())
    }
}

/// Compute the CSSOM string for `image(<color>)` when `raw` is a single solid-color `image()`.
pub(super) fn format_computed_css_image_color(
    raw: &str,
    current: Option<super::types::Color>,
) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() < 7 || !trimmed[..6].eq_ignore_ascii_case("image(") || !trimmed.ends_with(')')
    {
        return None;
    }
    let inner = trimmed[6..trimmed.len() - 1].trim();
    if inner.is_empty() || split_top_level_commas(inner).len() != 1 {
        return None;
    }
    let color = super::color::parse_color_with_current(inner, current)?;
    Some(format!(
        "image({})",
        super::border_format::format_color_css(color)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_valid_image_sets() {
        assert_eq!(
            canonicalize_image_set("image-set(url(foo))", true).as_deref(),
            Some("image-set(url(\"foo\") 1x)")
        );
        assert_eq!(
            canonicalize_image_set("-webkit-image-set('a.jpg' 1x)", true).as_deref(),
            Some("image-set(url(\"a.jpg\") 1x)")
        );
        assert_eq!(
            canonicalize_image_set("image-set(url(a.png) type('image/png'))", true).as_deref(),
            Some("image-set(url(\"a.png\") 1x type(\"image/png\"))")
        );
        assert_eq!(
            canonicalize_image_set("image-set(url(\"x\") 1x type(\"a\\\"\"))", true).as_deref(),
            Some("image-set(url(\"x\") 1x type(\"a\\\"\"))")
        );
        assert_eq!(
            canonicalize_image_set("image-set(url(\"a.png\") calc(2x * 3))", true).as_deref(),
            Some("image-set(url(\"a.png\") calc(6dppx))")
        );
        assert_eq!(
            canonicalize_image_set("image-set(url(\"a.png\") calc(96dpi * 2))", true).as_deref(),
            Some("image-set(url(\"a.png\") calc(2dppx))")
        );
        assert_eq!(
            canonicalize_image_set("image-set(url(\"a.png\") calc(-1 * 1x))", true).as_deref(),
            Some("image-set(url(\"a.png\") calc(-1dppx))")
        );
        assert_eq!(
            canonicalize_image_set("image-set(url(\"a.png\") 0x)", true).as_deref(),
            Some("image-set(url(\"a.png\") 0x)")
        );
        assert_eq!(
            canonicalize_image_set("image-set(linear-gradient(black, white) 1x)", true).as_deref(),
            Some("image-set(linear-gradient(black, white) 1x)")
        );
        assert_eq!(
            canonicalize_image_set("image-set(linear-gradient(red) 1x)", true).as_deref(),
            Some("image-set(linear-gradient(red) 1x)")
        );
    }

    #[test]
    fn rejects_invalid_image_sets() {
        for bad in [
            "image-set()",
            "image-set(none, url(a.png) 1x)",
            "image-set(url(a.png) -1x)",
            "image-set(url(a.png) -3dppx)",
            "image-set(url(a.png) 1x 2x)",
            "image-set(url(a.png) 1xtype('image/png'))",
            "image-set(type('image/png') url(a.png) 1x)",
            "image-set(url(a.png) type(image/png))",
            "image-set(url(a.png) type('image/png') type('image/png'))",
            "image-set(url(a.png) type('image/png' 'image/png'))",
            "image-set(url(a.png) type(url('image/png')))",
            "image-set(image-set(url(a.png)) 2x)",
            "image-set(image(image-set(url(a.png)) 2x) 2x)",
            "image-set(url(a.png) calc(3 * 4))",
            "image-set(url(a.png) calc(2x - 1))",
        ] {
            assert_eq!(
                canonicalize_image_set(bad, true),
                None,
                "should reject {bad}"
            );
        }
        assert_eq!(
            canonicalize_image_set("image-set(linear-gradient(black, white) 1x)", false),
            None
        );
    }

    #[test]
    fn formats_computed_css_image_color_values() {
        assert_eq!(
            format_computed_css_image_color("image(red)", None).as_deref(),
            Some("image(rgb(255, 0, 0))")
        );
        assert_eq!(
            format_computed_css_image_color("image(rgba(0, 128, 255, 0.5))", None).as_deref(),
            Some("image(rgba(0, 128, 255, 0.5))")
        );
        assert_eq!(
            format_computed_css_image_color("image(transparent)", None).as_deref(),
            Some("image(rgba(0, 0, 0, 0))")
        );
        assert_eq!(format_computed_css_image_color("image(none)", None), None);
        assert_eq!(
            format_computed_css_image_color("image(red, blue)", None),
            None
        );
        assert_eq!(
            format_computed_css_image_color("image(notacolor)", None),
            None
        );
    }
}
