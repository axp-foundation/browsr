//! Expansion of `flex` and `background` shorthands into canonical CSS longhands.

use super::color::parse_color_base;
use super::flex_grid::split_top_level_whitespace;
use super::values::split_top_level_commas;

/// Expand a `flex` shorthand value into `(flex-grow, flex-shrink, flex-basis)`.
#[must_use]
pub(crate) fn expand_flex_shorthand(value: &str) -> Option<Vec<(&'static str, String)>> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "none" {
        return Some(flex_triple("0", "0", "auto"));
    }
    if lower == "auto" {
        return Some(flex_triple("1", "1", "auto"));
    }
    let parts = split_top_level_whitespace(trimmed);
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let mut grow: Option<String> = None;
    let mut shrink: Option<String> = None;
    let mut basis: Option<String> = None;
    let mut after_num = false;

    for tok in parts {
        if let Some(n) = parse_non_neg_number_str(tok) {
            if grow.is_none() {
                grow = Some(n);
                after_num = true;
            } else if shrink.is_none() && after_num {
                shrink = Some(n);
            } else {
                return None;
            }
        } else if is_flex_basis_token(tok) {
            if basis.is_some() {
                return None;
            }
            basis = Some(normalize_flex_basis(tok));
            after_num = false;
        } else {
            return None;
        }
    }

    let g = grow.unwrap_or_else(|| "1".to_owned());
    let s = shrink.unwrap_or_else(|| "1".to_owned());
    let b = basis.unwrap_or_else(|| "0%".to_owned());
    Some(flex_triple(&g, &s, &b))
}

fn flex_triple(grow: &str, shrink: &str, basis: &str) -> Vec<(&'static str, String)> {
    vec![
        ("flex-grow", grow.to_owned()),
        ("flex-shrink", shrink.to_owned()),
        ("flex-basis", basis.to_owned()),
    ]
}

fn parse_non_neg_number_str(tok: &str) -> Option<String> {
    let n = tok.parse::<f64>().ok()?;
    if !n.is_finite() || n < 0.0 {
        return None;
    }
    // Zero without a unit is ambiguous as flex-basis only when paired differently;
    // CSS Flexbox treats bare non-negative numbers as grow/shrink factors.
    if (n - n.round()).abs() < 1e-9 && n.abs() < 1e12 {
        Some(format!("{}", n.round() as i64))
    } else {
        Some(
            format!("{n:.6}")
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_owned(),
        )
    }
}

fn is_flex_basis_token(tok: &str) -> bool {
    let lower = tok.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "auto" | "content" | "min-content" | "max-content" | "fit-content"
    ) {
        return true;
    }
    if lower.starts_with("calc(")
        || lower.starts_with("min(")
        || lower.starts_with("max(")
        || lower.starts_with("clamp(")
        || lower.starts_with("fit-content(")
    {
        return true;
    }
    if let Some(p) = lower.strip_suffix('%') {
        return p.parse::<f64>().is_ok_and(|v| v.is_finite() && v >= 0.0);
    }
    for unit in [
        "px", "em", "rem", "vw", "vh", "vmin", "vmax", "ch", "ex", "cm", "mm", "in", "pt", "pc",
        "cqw", "cqh", "cqi", "cqb", "svw", "svh", "lvw", "lvh", "dvw", "dvh",
    ] {
        if let Some(n) = lower.strip_suffix(unit) {
            return n.parse::<f64>().is_ok_and(|v| v.is_finite() && v >= 0.0);
        }
    }
    false
}

fn normalize_flex_basis(tok: &str) -> String {
    let lower = tok.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "auto" | "content" | "min-content" | "max-content" | "fit-content"
    ) {
        return lower;
    }
    tok.to_owned()
}

/// Expand a `background` shorthand value into its 8 CSS Backgrounds 3 longhands.
#[must_use]
pub(crate) fn expand_background_shorthand(value: &str) -> Option<Vec<(&'static str, String)>> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let layers = split_top_level_commas(trimmed);
    if layers.is_empty() {
        return None;
    }
    let mut images = Vec::with_capacity(layers.len());
    let mut positions = Vec::with_capacity(layers.len());
    let mut sizes = Vec::with_capacity(layers.len());
    let mut repeats = Vec::with_capacity(layers.len());
    let mut attachments = Vec::with_capacity(layers.len());
    let mut origins = Vec::with_capacity(layers.len());
    let mut clips = Vec::with_capacity(layers.len());
    let mut color = "transparent".to_owned();

    for (idx, layer) in layers.iter().enumerate() {
        let is_final = idx + 1 == layers.len();
        let parsed = parse_bg_layer(layer, is_final)?;
        images.push(parsed.image);
        positions.push(parsed.position);
        sizes.push(parsed.size);
        repeats.push(parsed.repeat);
        attachments.push(parsed.attachment);
        origins.push(parsed.origin);
        clips.push(parsed.clip);
        if let Some(c) = parsed.color {
            color = c;
        }
    }

    Some(vec![
        ("background-image", images.join(", ")),
        ("background-position", positions.join(", ")),
        ("background-size", sizes.join(", ")),
        ("background-repeat", repeats.join(", ")),
        ("background-attachment", attachments.join(", ")),
        ("background-origin", origins.join(", ")),
        ("background-clip", clips.join(", ")),
        ("background-color", color),
    ])
}

struct BgLayer {
    image: String,
    position: String,
    size: String,
    repeat: String,
    attachment: String,
    origin: String,
    clip: String,
    color: Option<String>,
}

fn parse_bg_layer(layer: &str, allow_color: bool) -> Option<BgLayer> {
    let mut image: Option<String> = None;
    let mut pos_toks: Vec<String> = Vec::new();
    let mut size_toks: Vec<String> = Vec::new();
    let mut repeat_toks: Vec<String> = Vec::new();
    let mut attachment: Option<String> = None;
    let mut boxes: Vec<String> = Vec::new();
    let mut color: Option<String> = None;
    let mut in_size = false;

    for raw in split_top_level_whitespace(layer) {
        if raw == "/" {
            if in_size || pos_toks.is_empty() {
                return None;
            }
            in_size = true;
            continue;
        }
        let lower = raw.to_ascii_lowercase();
        if in_size {
            if is_bg_size_token(&lower) {
                size_toks.push(lower);
                if size_toks.len() == 2 || matches!(size_toks[0].as_str(), "cover" | "contain") {
                    in_size = false;
                }
                continue;
            }
            return None;
        }
        if matches!(lower.as_str(), "scroll" | "fixed" | "local") {
            if attachment.replace(lower).is_some() {
                return None;
            }
            continue;
        }
        if matches!(lower.as_str(), "border-box" | "padding-box" | "content-box") {
            if boxes.len() >= 2 {
                return None;
            }
            boxes.push(lower);
            continue;
        }
        if matches!(
            lower.as_str(),
            "repeat-x" | "repeat-y" | "repeat" | "no-repeat" | "space" | "round"
        ) {
            if repeat_toks.len() >= 2 {
                return None;
            }
            repeat_toks.push(lower);
            continue;
        }
        if is_bg_image_token(&lower) {
            if image.is_some() {
                return None;
            }
            image = Some(raw.to_owned());
            continue;
        }
        if is_bg_position_token(&lower) {
            if pos_toks.len() >= 2 {
                return None;
            }
            pos_toks.push(lower);
            continue;
        }
        if allow_color && color.is_none() && parse_color_base(raw, None).is_some() {
            color = Some(lower);
            continue;
        }
        return None;
    }
    if in_size {
        return None;
    }

    let (origin, clip) = match boxes.as_slice() {
        [] => ("padding-box".to_owned(), "border-box".to_owned()),
        [both] => (both.clone(), both.clone()),
        [o, c] => (o.clone(), c.clone()),
        _ => return None,
    };

    Some(BgLayer {
        image: image.unwrap_or_else(|| "none".to_owned()),
        position: normalize_bg_position(&pos_toks),
        size: if size_toks.is_empty() {
            "auto".to_owned()
        } else {
            size_toks.join(" ")
        },
        repeat: if repeat_toks.is_empty() {
            "repeat".to_owned()
        } else {
            repeat_toks.join(" ")
        },
        attachment: attachment.unwrap_or_else(|| "scroll".to_owned()),
        origin,
        clip,
        color,
    })
}

fn is_bg_image_token(lower: &str) -> bool {
    lower == "none"
        || lower.starts_with("url(")
        || lower.starts_with("linear-gradient(")
        || lower.starts_with("radial-gradient(")
        || lower.starts_with("conic-gradient(")
        || lower.starts_with("repeating-linear-gradient(")
        || lower.starts_with("repeating-radial-gradient(")
        || lower.starts_with("repeating-conic-gradient(")
        || lower.starts_with("image-set(")
}

fn is_bg_position_token(lower: &str) -> bool {
    matches!(lower, "left" | "right" | "top" | "bottom" | "center")
        || lower == "0"
        || lower.ends_with('%')
        || lower.ends_with("px")
        || lower.ends_with("em")
        || lower.ends_with("rem")
        || lower.starts_with("calc(")
}

fn is_bg_size_token(lower: &str) -> bool {
    matches!(lower, "auto" | "cover" | "contain") || is_bg_position_token(lower)
}

fn normalize_bg_position(toks: &[String]) -> String {
    match toks {
        [] => "0% 0%".to_owned(),
        [one] => match one.as_str() {
            "top" | "bottom" => format!("center {one}"),
            "left" | "right" | "center" => format!("{one} center"),
            other => format!("{other} center"),
        },
        [a, b] => {
            if matches!(a.as_str(), "top" | "bottom")
                && matches!(b.as_str(), "left" | "right" | "center")
            {
                format!("{b} {a}")
            } else {
                format!("{a} {b}")
            }
        }
        _ => toks.join(" "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map_of(pairs: Vec<(&'static str, String)>) -> Vec<(&'static str, String)> {
        pairs
    }

    #[test]
    fn expands_flex_shorthand_cases() {
        assert_eq!(
            expand_flex_shorthand("none"),
            Some(map_of(vec![
                ("flex-grow", "0".into()),
                ("flex-shrink", "0".into()),
                ("flex-basis", "auto".into()),
            ]))
        );
        assert_eq!(
            expand_flex_shorthand("1"),
            Some(map_of(vec![
                ("flex-grow", "1".into()),
                ("flex-shrink", "1".into()),
                ("flex-basis", "0%".into()),
            ]))
        );
        assert_eq!(
            expand_flex_shorthand("7% 8"),
            Some(map_of(vec![
                ("flex-grow", "8".into()),
                ("flex-shrink", "1".into()),
                ("flex-basis", "7%".into()),
            ]))
        );
        assert_eq!(
            expand_flex_shorthand("auto 1 2"),
            Some(map_of(vec![
                ("flex-grow", "1".into()),
                ("flex-shrink", "2".into()),
                ("flex-basis", "auto".into()),
            ]))
        );
    }

    #[test]
    fn expands_background_shorthand_cases() {
        let out =
            expand_background_shorthand(r#"purple url("https://example.com/") repeat-x top left"#)
                .expect("background expands");
        let get = |k: &str| out.iter().find(|(p, _)| *p == k).map(|(_, v)| v.as_str());
        assert_eq!(
            get("background-image"),
            Some(r#"url("https://example.com/")"#)
        );
        assert_eq!(get("background-position"), Some("left top"));
        assert_eq!(get("background-size"), Some("auto"));
        assert_eq!(get("background-repeat"), Some("repeat-x"));
        assert_eq!(get("background-attachment"), Some("scroll"));
        assert_eq!(get("background-origin"), Some("padding-box"));
        assert_eq!(get("background-clip"), Some("border-box"));
        assert_eq!(get("background-color"), Some("purple"));
    }
}
