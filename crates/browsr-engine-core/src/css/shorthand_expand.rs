//! Expansion of `flex` and `background` shorthands into canonical CSS longhands.

use super::border_props::{BorderSideStyle, parse_border_width};
use super::color::parse_color_base;
use super::flex_grid::split_top_level_whitespace;
use super::keyframes::{AnimationFillMode, parse_time_ms, unquote_ident};
use super::transitions::{
    AnimationDirection, AnimationIterationCount, AnimationPlayState, TimingFunction,
};
use super::units::{LengthContext, parse_px_length};
use super::values::split_top_level_commas;

/// Expand a `column-rule` shorthand value into `(column-rule-width, column-rule-style, column-rule-color)`.
#[must_use]
pub(crate) fn expand_column_rule_shorthand(value: &str) -> Option<Vec<(&'static str, String)>> {
    let tokens = split_top_level_whitespace(value.trim());
    if tokens.is_empty() || tokens.len() > 3 {
        return None;
    }
    let ctx = LengthContext::default();
    let pl = |s: &str| parse_px_length(s, &ctx);
    let mut width = "medium".to_owned();
    let mut style = "none".to_owned();
    let mut color = "currentcolor".to_owned();
    let (mut saw_w, mut saw_s, mut saw_c) = (false, false, false);
    for tok in tokens {
        if !saw_s && BorderSideStyle::parse(tok).is_some() {
            style = tok.to_ascii_lowercase();
            saw_s = true;
        } else if !saw_w && parse_border_width(tok, &pl).is_some() {
            width = tok.to_ascii_lowercase();
            saw_w = true;
        } else if !saw_c && tok.eq_ignore_ascii_case("currentcolor") {
            color = "currentcolor".to_owned();
            saw_c = true;
        } else if !saw_c && parse_color_base(tok, None).is_some() {
            color = tok.to_ascii_lowercase();
            saw_c = true;
        } else {
            return None;
        }
    }
    Some(vec![
        ("column-rule-width", width),
        ("column-rule-style", style),
        ("column-rule-color", color),
    ])
}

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
            } else if basis.is_none() && n == "0" {
                basis = Some("0px".to_owned());
                after_num = false;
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
        if matches!(
            lower.as_str(),
            "border-box" | "padding-box" | "content-box" | "border-area" | "text"
        ) {
            if boxes.len() >= 3 {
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

    let (origin, clip) = resolve_bg_boxes(&boxes)?;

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

fn resolve_bg_boxes(boxes: &[String]) -> Option<(String, String)> {
    let is_visual = |s: &str| matches!(s, "border-box" | "padding-box" | "content-box");
    let is_clip_pair = |a: &str, b: &str| {
        (a == "border-area" && b == "text") || (a == "text" && b == "border-area")
    };
    match boxes {
        [] => Some(("padding-box".to_owned(), "border-box".to_owned())),
        [one] if is_visual(one) => Some((one.clone(), one.clone())),
        [one] => Some(("padding-box".to_owned(), one.clone())),
        [a, b] if is_clip_pair(a, b) => {
            Some(("padding-box".to_owned(), "border-area text".to_owned()))
        }
        [o, c] if is_visual(o) => Some((o.clone(), c.clone())),
        [o, a, b] if is_visual(o) && is_clip_pair(a, b) => {
            Some((o.clone(), "border-area text".to_owned()))
        }
        _ => None,
    }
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

/// Expand a CSS `animation` shorthand value into its canonical longhand declarations.
#[must_use]
pub(crate) fn expand_animation_shorthand(value: &str) -> Option<Vec<(&'static str, String)>> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let layers = split_top_level_commas(trimmed);
    if layers.is_empty() {
        return None;
    }
    let mut durations = Vec::with_capacity(layers.len());
    let mut timings = Vec::with_capacity(layers.len());
    let mut delays = Vec::with_capacity(layers.len());
    let mut counts = Vec::with_capacity(layers.len());
    let mut dirs = Vec::with_capacity(layers.len());
    let mut fills = Vec::with_capacity(layers.len());
    let mut states = Vec::with_capacity(layers.len());
    let mut names = Vec::with_capacity(layers.len());

    for layer in layers {
        let p = parse_single_animation_layer(layer)?;
        durations.push(p.duration);
        timings.push(p.timing);
        delays.push(p.delay);
        counts.push(p.count);
        dirs.push(p.direction);
        fills.push(p.fill_mode);
        states.push(p.play_state);
        names.push(p.name);
    }

    Some(vec![
        ("animation-duration", durations.join(", ")),
        ("animation-timing-function", timings.join(", ")),
        ("animation-delay", delays.join(", ")),
        ("animation-iteration-count", counts.join(", ")),
        ("animation-direction", dirs.join(", ")),
        ("animation-fill-mode", fills.join(", ")),
        ("animation-play-state", states.join(", ")),
        ("animation-name", names.join(", ")),
        ("animation-timeline", "auto".to_owned()),
        ("animation-range-start", "normal".to_owned()),
        ("animation-range-end", "normal".to_owned()),
    ])
}

struct AnimLayer {
    duration: String,
    timing: String,
    delay: String,
    count: String,
    direction: String,
    fill_mode: String,
    play_state: String,
    name: String,
}

fn format_anim_time(ms: f32) -> String {
    let s = ms / 1000.0;
    if !s.is_finite() || s.abs() < 5e-7 {
        return "0s".to_owned();
    }
    let raw = format!("{s:.6}");
    let t = raw.trim_end_matches('0').trim_end_matches('.');
    if t == "-0" || t.is_empty() {
        "0s".to_owned()
    } else {
        format!("{t}s")
    }
}

fn is_valid_anim_name(tok: &str) -> bool {
    let unq = unquote_ident(tok);
    if unq.is_empty() {
        return false;
    }
    let lower = unq.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "initial" | "inherit" | "unset" | "revert" | "revert-layer" | "default"
    ) {
        return false;
    }
    if tok.starts_with('"') || tok.starts_with('\'') {
        return true;
    }
    !unq.starts_with(|c: char| c.is_ascii_digit())
        && unq
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn parse_single_animation_layer(layer: &str) -> Option<AnimLayer> {
    let tokens = split_top_level_whitespace(layer.trim());
    if tokens.is_empty() {
        return None;
    }
    let mut duration: Option<String> = None;
    let mut delay: Option<String> = None;
    let mut timing: Option<String> = None;
    let mut count: Option<String> = None;
    let mut direction: Option<String> = None;
    let mut fill_mode: Option<String> = None;
    let mut play_state: Option<String> = None;
    let mut name: Option<String> = None;

    for tok in tokens {
        let lower = tok.to_ascii_lowercase();
        if let Some(ms) = parse_time_ms(&lower) {
            if duration.is_none() {
                if ms < 0.0 {
                    return None;
                }
                duration = Some(format_anim_time(ms));
            } else if delay.is_none() {
                delay = Some(format_anim_time(ms));
            } else {
                return None;
            }
        } else if lower == "auto" {
            if duration.is_some() {
                return None;
            }
            duration = Some("auto".to_owned());
        } else if timing.is_none()
            && let Some(tf) = TimingFunction::parse(&lower)
        {
            timing = Some(tf.to_css_string());
        } else if count.is_none()
            && let Some(ic) = AnimationIterationCount::parse(&lower)
        {
            count = Some(ic.to_css_string());
        } else if direction.is_none()
            && let Some(dir) = AnimationDirection::parse(&lower)
        {
            direction = Some(dir.as_str().to_owned());
        } else if fill_mode.is_none()
            && let Some(fm) = AnimationFillMode::parse(&lower)
        {
            fill_mode = Some(fm.as_str().to_owned());
        } else if play_state.is_none()
            && let Some(ps) = AnimationPlayState::parse(&lower)
        {
            play_state = Some(ps.as_str().to_owned());
        } else if name.is_none() && is_valid_anim_name(tok) {
            let unq = unquote_ident(tok);
            name = Some(if unq.eq_ignore_ascii_case("none") {
                "none".to_owned()
            } else {
                unq.to_owned()
            });
        } else {
            return None;
        }
    }

    Some(AnimLayer {
        duration: duration.unwrap_or_else(|| "auto".to_owned()),
        timing: timing.unwrap_or_else(|| "ease".to_owned()),
        delay: delay.unwrap_or_else(|| "0s".to_owned()),
        count: count.unwrap_or_else(|| "1".to_owned()),
        direction: direction.unwrap_or_else(|| "normal".to_owned()),
        fill_mode: fill_mode.unwrap_or_else(|| "none".to_owned()),
        play_state: play_state.unwrap_or_else(|| "running".to_owned()),
        name: name.unwrap_or_else(|| "none".to_owned()),
    })
}

/// Return `true` when `tok` is a valid CSS Grid `<custom-ident>` line name.
pub(super) fn is_grid_custom_ident(tok: &str) -> bool {
    let lower = tok.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "auto" | "span" | "initial" | "inherit" | "unset" | "revert" | "revert-layer" | "default"
    ) {
        return false;
    }
    let mut chars = tok.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if first == '-' {
        let Some(second) = chars.clone().next() else {
            return false;
        };
        if second.is_ascii_digit() {
            return false;
        }
    }
    let first_ok = first.is_ascii_alphabetic() || first == '_' || first == '-';
    first_ok
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || !ch.is_ascii())
}

/// Parse and canonically serialize a CSS Grid 2 `<grid-line>` value.
pub(super) fn canonicalize_grid_line(raw: &str) -> Option<String> {
    let parts = split_top_level_whitespace(raw.trim());
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    if parts.len() == 1 && parts[0].eq_ignore_ascii_case("auto") {
        return Some("auto".to_owned());
    }
    let mut has_span = false;
    let mut integer: Option<i32> = None;
    let mut ident: Option<&str> = None;
    for tok in parts {
        if tok.eq_ignore_ascii_case("span") {
            if has_span {
                return None;
            }
            has_span = true;
        } else if let Ok(n) = tok.parse::<i32>() {
            if n == 0 || integer.replace(n).is_some() {
                return None;
            }
        } else if is_grid_custom_ident(tok) {
            if ident.replace(tok).is_some() {
                return None;
            }
        } else {
            return None;
        }
    }
    if has_span {
        if integer.is_some_and(|n| n < 1) || (integer.is_none() && ident.is_none()) {
            return None;
        }
        return Some(match (integer, ident) {
            (Some(1), Some(name)) => format!("span {name}"),
            (Some(n), Some(name)) => format!("span {n} {name}"),
            (Some(n), None) => format!("span {n}"),
            (None, Some(name)) => format!("span {name}"),
            (None, None) => return None,
        });
    }
    Some(match (integer, ident) {
        (Some(n), Some(name)) => format!("{n} {name}"),
        (Some(n), None) => n.to_string(),
        (None, Some(name)) => name.to_owned(),
        (None, None) => return None,
    })
}

/// Return `true` when `value` is a valid CSS Grid 2 `<grid-line>` value.
pub(super) fn is_valid_grid_line_value(value: &str) -> bool {
    canonicalize_grid_line(value).is_some()
}

/// Serialize a `(start, end)` grid placement pair in shortest CSS Grid 2 form.
pub(super) fn format_grid_placement_shorthand(start: &str, end: &str) -> String {
    let start_is_ident = is_grid_custom_ident(start);
    if (start_is_ident && start == end) || (!start_is_ident && end == "auto") {
        start.to_owned()
    } else {
        format!("{start} / {end}")
    }
}

/// Strictly validate a CSS Fonts 4 `font` shorthand value (excluding system font keywords).
pub(super) fn is_valid_font_shorthand(raw: &str, ctx: &super::units::LengthContext) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || super::text_props::FontShorthand::parse(trimmed, ctx, 400).is_none() {
        return false;
    }
    let tokens = split_font_tokens(trimmed);
    if tokens.len() < 2 {
        return false;
    }
    let (mut style, mut variant, mut weight, mut stretch) = (false, false, false, false);
    let (mut normals, mut saw_oblique, mut idx, mut found_size) = (0usize, false, 0usize, false);
    while idx < tokens.len() {
        let tok = tokens[idx];
        let sz = tok.split('/').next().unwrap_or(tok);
        if super::ua_defaults::parse_font_size(&sz.to_ascii_lowercase(), ctx).is_some()
            && !tok.ends_with('/')
        {
            if tok.contains('/') {
                let lh = &tok[sz.len() + 1..];
                if lh.is_empty()
                    || super::text_props::LineHeight::parse(&lh.to_ascii_lowercase(), ctx).is_none()
                {
                    return false;
                }
                idx += 1;
            } else if tokens.get(idx + 1) == Some(&"/") {
                let Some(lh) = tokens.get(idx + 2) else {
                    return false;
                };
                if super::text_props::LineHeight::parse(&lh.to_ascii_lowercase(), ctx).is_none() {
                    return false;
                }
                idx += 3;
            } else {
                idx += 1;
            }
            found_size = true;
            break;
        }
        let lower = tok.to_ascii_lowercase();
        if saw_oblique
            && ["deg", "rad", "grad", "turn"]
                .iter()
                .any(|u| lower.ends_with(u))
        {
            saw_oblique = false;
            idx += 1;
            continue;
        }
        saw_oblique = false;
        let slot = if lower == "normal" {
            normals += 1;
            None
        } else if lower == "italic" || lower == "oblique" {
            saw_oblique = lower == "oblique";
            Some(&mut style)
        } else if lower == "small-caps" {
            Some(&mut variant)
        } else if matches!(lower.as_str(), "bold" | "bolder" | "lighter")
            || lower
                .parse::<f32>()
                .is_ok_and(|w| w.is_finite() && (1.0..=1000.0).contains(&w))
        {
            Some(&mut weight)
        } else if matches!(
            lower.as_str(),
            "ultra-condensed"
                | "extra-condensed"
                | "condensed"
                | "semi-condensed"
                | "semi-expanded"
                | "expanded"
                | "extra-expanded"
                | "ultra-expanded"
        ) {
            Some(&mut stretch)
        } else {
            return false;
        };
        if let Some(flag) = slot {
            if *flag {
                return false;
            }
            *flag = true;
        }
        idx += 1;
    }
    let filled =
        usize::from(style) + usize::from(variant) + usize::from(weight) + usize::from(stretch);
    found_size && filled + normals <= 4 && idx < tokens.len()
}

fn split_font_tokens(raw: &str) -> Vec<&str> {
    let (mut out, bytes, mut i) = (Vec::new(), raw.as_bytes(), 0usize);
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'/' {
            out.push(&raw[i..i + 1]);
            i += 1;
            continue;
        }
        let (start, mut depth, mut quote) = (i, 0usize, None::<u8>);
        while i < bytes.len() {
            let b = bytes[i];
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
            } else if b == b'"' || b == b'\'' {
                quote = Some(b);
            } else if b == b'(' {
                depth += 1;
            } else if b == b')' {
                depth = depth.saturating_sub(1);
            } else if depth == 0 && b.is_ascii_whitespace() {
                break;
            }
            i += 1;
        }
        out.push(&raw[start..i]);
    }
    out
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
    fn expands_animation_shorthand_cases() {
        let single = expand_animation_shorthand(
            "anim paused both reverse 4 1s -3s cubic-bezier(0, -2, 1, 3)",
        )
        .expect("single animation expands");
        fn get<'a>(out: &'a [(&str, String)], k: &str) -> Option<&'a str> {
            out.iter().find(|(p, _)| *p == k).map(|(_, v)| v.as_str())
        }
        assert_eq!(get(&single, "animation-name"), Some("anim"));
        assert_eq!(get(&single, "animation-duration"), Some("1s"));
        assert_eq!(get(&single, "animation-delay"), Some("-3s"));
        assert_eq!(
            get(&single, "animation-timing-function"),
            Some("cubic-bezier(0, -2, 1, 3)")
        );
        assert_eq!(get(&single, "animation-iteration-count"), Some("4"));
        assert_eq!(get(&single, "animation-direction"), Some("reverse"));
        assert_eq!(get(&single, "animation-fill-mode"), Some("both"));
        assert_eq!(get(&single, "animation-play-state"), Some("paused"));
        assert_eq!(get(&single, "animation-timeline"), Some("auto"));
        assert_eq!(get(&single, "animation-range-start"), Some("normal"));
        assert_eq!(get(&single, "animation-range-end"), Some("normal"));

        let multi = expand_animation_shorthand(
            "anim paused both reverse, 4 1s -3s cubic-bezier(0, -2, 1, 3)",
        )
        .expect("multi animation expands");
        assert_eq!(get(&multi, "animation-duration"), Some("auto, 1s"));
        assert_eq!(
            get(&multi, "animation-timing-function"),
            Some("ease, cubic-bezier(0, -2, 1, 3)")
        );
        assert_eq!(get(&multi, "animation-delay"), Some("0s, -3s"));
        assert_eq!(get(&multi, "animation-iteration-count"), Some("1, 4"));
        assert_eq!(get(&multi, "animation-direction"), Some("reverse, normal"));
        assert_eq!(get(&multi, "animation-fill-mode"), Some("both, none"));
        assert_eq!(get(&multi, "animation-play-state"), Some("paused, running"));
        assert_eq!(get(&multi, "animation-name"), Some("anim, none"));

        for (input, expected_name) in [
            ("ease", "none"),
            ("ease ease", "ease"),
            ("ease linear", "linear"),
            ("infinite", "none"),
            ("infinite infinite", "infinite"),
            ("none forwards", "forwards"),
            ("normal normal", "normal"),
            ("normal reverse", "reverse"),
            ("running running", "running"),
            ("running paused", "paused"),
        ] {
            let expanded = expand_animation_shorthand(input).expect(input);
            assert_eq!(
                get(&expanded, "animation-name"),
                Some(expected_name),
                "{input}"
            );
        }
        assert!(expand_animation_shorthand("1 2").is_none());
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

    #[test]
    fn expands_column_rule_shorthand_cases() {
        assert_eq!(
            expand_column_rule_shorthand("medium dotted green"),
            Some(map_of(vec![
                ("column-rule-width", "medium".into()),
                ("column-rule-style", "dotted".into()),
                ("column-rule-color", "green".into()),
            ]))
        );
        assert_eq!(
            expand_column_rule_shorthand("100px"),
            Some(map_of(vec![
                ("column-rule-width", "100px".into()),
                ("column-rule-style", "none".into()),
                ("column-rule-color", "currentcolor".into()),
            ]))
        );
        assert_eq!(
            expand_column_rule_shorthand("blue"),
            Some(map_of(vec![
                ("column-rule-width", "medium".into()),
                ("column-rule-style", "none".into()),
                ("column-rule-color", "blue".into()),
            ]))
        );
        assert_eq!(expand_column_rule_shorthand("10px 20px"), None);
    }

    #[test]
    fn grid_placement_shorthand_preserves_custom_ident_slash_auto() {
        assert_eq!(format_grid_placement_shorthand("foo", "auto"), "foo / auto");
        assert_eq!(format_grid_placement_shorthand("foo", "foo"), "foo");
        assert_eq!(format_grid_placement_shorthand("1", "auto"), "1");
        assert_eq!(format_grid_placement_shorthand("span 2", "auto"), "span 2");
        assert_eq!(format_grid_placement_shorthand("auto", "auto"), "auto");
    }
}
