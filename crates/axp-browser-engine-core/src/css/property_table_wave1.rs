//! Strict declaration validation for Wave 1 CSS properties (`background-*`, `border-*`, `outline*`, text props).

use super::background_props_parse::{
    parse_background_box, parse_background_position, parse_background_position_axis,
    parse_background_repeat, parse_background_size, parse_border_image_outset,
    parse_border_image_repeat, parse_border_image_slice, parse_border_image_source,
    parse_border_image_width, parse_list_style_image, parse_mask_image, parse_object_fit,
    parse_object_position,
};
use super::border_format::{apply_border_property, apply_outline_property, parse_box_shadows_css};
use super::border_props::{BorderSides, Outline};
use super::color::parse_color_with_current;
use super::flex_grid::split_top_level_whitespace;
use super::text_props::{
    FontFeatureSetting, FontVariant, LineHeight, TextAlign, TextDecoration, TextDecorationLine,
    TextDecorationStyle, TextShadow, VerticalAlign, parse_spacing,
};
use super::types::Color;
use super::units::LengthContext;

const BLACK: Color = Color {
    r: 0,
    g: 0,
    b: 0,
    a: 255,
};

/// Return `true` only when `raw` / `lower` is a syntactically valid value for Wave 1 `name`.
pub(super) fn validate_wave1_property(name: &str, raw: &str, lower: &str) -> bool {
    let ctx = LengthContext::default();
    if validate_gap1(name, raw, lower) {
        return true;
    }
    if validate_gap2(name, raw, lower, &ctx) {
        return true;
    }
    validate_gap5(name, lower, &ctx)
}

fn validate_gap1(name: &str, raw: &str, lower: &str) -> bool {
    match name {
        "background-size" => parse_background_size(lower).is_some(),
        "background-position" => parse_background_position(lower).is_some(),
        "background-position-x" | "background-position-y" => {
            parse_background_position_axis(lower).is_some()
        }
        "background-repeat" => parse_background_repeat(lower).is_some(),
        "background-origin" => parse_background_box(lower).is_some(),
        "background-clip" => super::background_props_fmt::parse_background_clip(lower).is_some(),
        "object-fit" => parse_object_fit(lower).is_some(),
        "object-position" => parse_object_position(lower).is_some(),
        "mask-image" | "mask" => {
            (name == "mask" && super::background_props_parse::parse_mask_shorthand(raw).is_some())
                || parse_mask_image(raw).is_some()
                || super::values::split_top_level_commas(raw)
                    .into_iter()
                    .all(super::property_table_wave4::is_valid_image_value)
        }
        "list-style-image" => parse_list_style_image(raw).is_some(),
        "border-image-source" => parse_border_image_source(raw).is_some(),
        "border-image-slice" => is_valid_border_image_slice(raw, lower),
        "border-image-width" => parse_border_image_width(lower).is_some(),
        "border-image-outset" => parse_border_image_outset(lower).is_some(),
        "border-image-repeat" => parse_border_image_repeat(lower).is_some(),
        "border-image" => {
            lower == "none"
                || split_top_level_whitespace(raw).into_iter().any(|tok| {
                    parse_border_image_source(tok).is_some()
                        || parse_border_image_repeat(tok).is_some()
                })
        }
        _ => false,
    }
}

fn validate_gap2(name: &str, raw: &str, lower: &str, ctx: &LengthContext) -> bool {
    match name {
        "line-height" => LineHeight::parse(lower, ctx).is_some(),
        "text-align" => TextAlign::parse(lower).is_some(),
        "letter-spacing" => parse_spacing(lower, ctx).is_some(),
        "word-spacing" => {
            lower == "normal"
                || matches!(
                    super::units::parse_length_percentage(lower, ctx),
                    Some(l) if l != super::types::Length::Auto
                )
        }
        "text-indent" => super::units_font::is_valid_text_indent(lower, ctx),
        "text-decoration" => TextDecoration::parse(lower, ctx, Some(BLACK)).is_some(),
        "text-decoration-line" => TextDecorationLine::parse(lower).is_some(),
        "text-decoration-style" => TextDecorationStyle::parse(lower).is_some(),
        "text-decoration-color" => parse_color_with_current(raw, Some(BLACK)).is_some(),
        "text-decoration-thickness" => TextDecoration::parse_thickness(lower, ctx).is_some(),
        "text-underline-offset" => TextDecoration::parse_underline_offset(lower, ctx).is_some(),
        "vertical-align" => VerticalAlign::parse(lower, ctx).is_some(),
        "text-shadow" => TextShadow::parse_list(lower, ctx, Some(BLACK)).is_some(),
        "font-variant" => FontVariant::parse(lower).is_some(),
        "font-feature-settings" => {
            FontFeatureSetting::parse_list(raw).is_some()
                || super::units::format_font_tag_calc_list(
                    raw,
                    &super::units::LengthContext::default(),
                )
                .is_some()
        }
        "font" => {
            super::property_table_wave4::is_valid_system_font(lower)
                || super::shorthand_expand::is_valid_font_shorthand(raw, ctx)
        }
        _ => false,
    }
}

fn validate_gap5(name: &str, lower: &str, ctx: &LengthContext) -> bool {
    let mut sides = BorderSides::default();
    if apply_border_property(&mut sides, name, lower, Some(BLACK), ctx) {
        return true;
    }
    let mut outline = Outline::default();
    if apply_outline_property(&mut outline, name, lower, Some(BLACK), ctx) {
        return true;
    }
    if name == "box-shadow" {
        return parse_box_shadows_css(lower, Some(BLACK), ctx).is_some();
    }
    false
}

/// Return `true` when `raw` / `lower` is a syntactically valid value for Wave 2 `name`.
pub(super) fn validate_wave2_property(
    name: &str,
    raw: &str,
    lower: &str,
    ctx: &LengthContext,
) -> bool {
    use super::flex_grid::{GridAutoFlow, GridTemplateAreas, parse_grid_auto_tracks};
    use super::table_props::BorderSpacing;
    use super::transform_props::{
        BackfaceVisibility, MixBlendMode, OverscrollBehavior, OverscrollBehaviorPair,
        ScrollBehavior, TransformStyle, parse_transform_origin,
    };
    use super::units::parse_px_length;
    use super::writing_bidi::{
        ClearMode, ColumnFill, ColumnRule, ColumnSpan, MulticolSpec, UnicodeBidi, WritingMode,
    };
    match name {
        "all" => false,
        "backface-visibility" => BackfaceVisibility::parse(lower).is_some(),
        "border-collapse" => matches!(lower, "separate" | "collapse"),
        "border-spacing" => BorderSpacing::parse(lower, &|s| parse_px_length(s, ctx)).is_some(),
        "caption-side" => matches!(lower, "top" | "bottom"),
        "clear" => ClearMode::parse(lower).is_some(),
        "column-count" => MulticolSpec::parse_column_count(lower).is_some(),
        "column-fill" => ColumnFill::parse(lower).is_some(),
        "column-rule" => ColumnRule::parse(lower, Some(BLACK), ctx).is_some(),
        "column-rule-style" => super::border_props::BorderSideStyle::parse(lower).is_some(),
        "column-span" => ColumnSpan::parse(lower).is_some(),
        "columns" => is_valid_columns_shorthand(lower, ctx),
        "empty-cells" => matches!(lower, "show" | "hide"),
        "grid-auto-columns" | "grid-auto-rows" => parse_grid_auto_tracks(lower, ctx).is_some(),
        "grid-auto-flow" => GridAutoFlow::parse(lower).is_some(),
        "grid-template-areas" => GridTemplateAreas::parse(raw).is_some(),
        "mix-blend-mode" => MixBlendMode::parse(lower).is_some(),
        "overscroll-behavior" => OverscrollBehaviorPair::parse(lower).is_some(),
        "overscroll-behavior-x" | "overscroll-behavior-y" => {
            OverscrollBehavior::parse(lower).is_some()
        }
        "scroll-behavior" => ScrollBehavior::parse(lower).is_some(),
        "table-layout" => matches!(lower, "auto" | "fixed"),
        "transform-origin" => parse_transform_origin(raw, ctx).is_some(),
        "transform-style" => TransformStyle::parse(lower).is_some(),
        "unicode-bidi" => UnicodeBidi::parse(lower).is_some(),
        "writing-mode" => WritingMode::parse(lower).is_some(),
        "counter-reset" => canonicalize_counter_ops(raw, 0).is_some(),
        "counter-increment" => canonicalize_counter_ops(raw, 1).is_some(),
        "counter-set" => canonicalize_counter_ops(raw, 0).is_some(),
        "list-style" => super::pseudo_props::ParsedListStyle::parse(raw).is_some(),
        "list-style-type" => {
            super::pseudo_props::ListStyleType::parse(raw).is_some()
                || is_valid_list_style_type(raw)
        }
        "list-style-position" => super::pseudo_props::ListStylePosition::parse(lower).is_some(),
        "quotes" => super::pseudo_props::QuotesSpec::parse(raw).is_some(),
        "transition" => super::transitions::parse_transition_shorthand(raw).is_some(),
        "transition-property" => super::transitions::parse_transition_property(raw).is_some(),
        "transition-duration" => super::transitions::parse_transition_duration(raw).is_some(),
        "transition-timing-function" => {
            super::transitions::parse_transition_timing_function(raw).is_some()
                || super::property_table_wave5::is_valid_timing_function_list_ext(raw)
        }
        "transition-delay" => super::transitions::parse_transition_delay(raw).is_some(),
        "transition-behavior" => super::transitions::parse_transition_behavior(raw).is_some(),
        "animation-timing-function" => {
            super::transitions::parse_animation_timing_function_list(raw).is_some()
        }
        "animation-iteration-count" => {
            super::transitions::parse_animation_iteration_count_list(raw).is_some()
        }
        "animation-direction" => super::transitions::parse_animation_direction_list(raw).is_some(),
        "animation-play-state" => {
            super::transitions::parse_animation_play_state_list(raw).is_some()
        }
        _ => false,
    }
}

fn is_valid_columns_shorthand(lower: &str, ctx: &LengthContext) -> bool {
    use super::writing_bidi::MulticolSpec;
    let tokens = split_top_level_whitespace(lower.trim());
    if tokens.is_empty() {
        return false;
    }
    let Some(slash_idx) = tokens.iter().position(|&t| t == "/") else {
        return MulticolSpec::parse_columns_shorthand(lower, ctx).is_some();
    };
    let head = &tokens[..slash_idx];
    let tail = &tokens[slash_idx + 1..];
    if head.is_empty() || head.len() > 2 || tail.len() != 1 {
        return false;
    }
    if MulticolSpec::parse_columns_shorthand(&head.join(" "), ctx).is_none() {
        return false;
    }
    let h = tail[0];
    h.eq_ignore_ascii_case("auto")
        || (!h.starts_with('-') && super::units::parse_px_length(h, ctx).is_some_and(|v| v >= 0.0))
}

fn is_valid_border_image_slice(raw: &str, lower: &str) -> bool {
    if parse_border_image_slice(lower).is_some() {
        return true;
    }
    let ctx = LengthContext::default();
    let mut count = 0usize;
    let mut seen_fill = false;
    for tok in split_top_level_whitespace(raw.trim()) {
        if tok.eq_ignore_ascii_case("fill") {
            if seen_fill {
                return false;
            }
            seen_fill = true;
            continue;
        }
        let Some((v, _)) = super::units::parse_number_or_percentage(tok, &ctx) else {
            return false;
        };
        if !v.is_finite() || v < 0.0 {
            return false;
        }
        count += 1;
    }
    (1..=4).contains(&count)
}

fn is_valid_list_style_type(raw: &str) -> bool {
    use cssparser::{ParseError, Parser, Token};
    let mut parser = Parser::new(raw.trim());
    let valid = match parser.next() {
        Ok(Token::QuotedString(_)) => true,
        Ok(Token::Ident(name)) => !matches!(
            name.to_ascii_lowercase().as_str(),
            "initial" | "inherit" | "unset" | "revert" | "revert-layer" | "default"
        ),
        Ok(Token::Function(name)) if name.eq_ignore_ascii_case("symbols") => parser
            .parse_nested_block(|nested| {
                nested.skip_whitespace();
                let mut count = 0usize;
                let mut seen_type = false;
                while !nested.is_exhausted() {
                    let ok = match nested.next() {
                        Ok(Token::Ident(ty)) if count == 0 && !seen_type => {
                            seen_type = true;
                            matches!(
                                ty.to_ascii_lowercase().as_str(),
                                "cyclic" | "numeric" | "alphabetic" | "symbolic" | "fixed"
                            )
                        }
                        Ok(Token::QuotedString(_)) => {
                            count += 1;
                            true
                        }
                        Ok(Token::UnquotedUrl(_)) => {
                            count += 1;
                            true
                        }
                        Ok(Token::Function(fn_name))
                            if fn_name.eq_ignore_ascii_case("url")
                                || fn_name.eq_ignore_ascii_case("linear-gradient")
                                || fn_name.eq_ignore_ascii_case("radial-gradient")
                                || fn_name.eq_ignore_ascii_case("conic-gradient")
                                || fn_name.eq_ignore_ascii_case("image-set") =>
                        {
                            let _ = nested.parse_nested_block(|inner| {
                                while inner.next().is_ok() {}
                                Ok::<_, ParseError<()>>(())
                            });
                            count += 1;
                            true
                        }
                        _ => false,
                    };
                    if !ok {
                        return Ok::<_, ParseError<()>>(false);
                    }
                    nested.skip_whitespace();
                }
                Ok::<_, ParseError<()>>(count > 0)
            })
            .unwrap_or(false),
        _ => false,
    };
    valid && parser.is_exhausted()
}

/// Validate and canonically serialize `counter-increment`/`counter-reset`/`counter-set` values.
///
/// Preserves raw identifier spellings (including CSS escapes) and `calc(...)` expressions.
#[must_use]
pub(crate) fn canonicalize_counter_ops(raw: &str, default_value: i32) -> Option<String> {
    use cssparser::{Parser, Token};
    let mut parser = Parser::new(raw.trim());
    if parser.is_exhausted() {
        return None;
    }
    let mut out = Vec::new();
    while !parser.is_exhausted() {
        let start = parser.position();
        let id = match parser.next().ok()? {
            Token::Ident(name) => name.to_string(),
            _ => return None,
        };
        let raw_name = parser.slice_from(start).trim();
        if id.eq_ignore_ascii_case("none") {
            return (out.is_empty() && parser.is_exhausted()).then(|| "none".to_owned());
        }
        if id.eq_ignore_ascii_case("initial")
            || id.eq_ignore_ascii_case("inherit")
            || id.eq_ignore_ascii_case("unset")
            || id.eq_ignore_ascii_case("revert")
            || id.eq_ignore_ascii_case("revert-layer")
            || id.eq_ignore_ascii_case("default")
        {
            return None;
        }
        let saved = parser.state();
        let val_str = match parser.next() {
            Ok(Token::Number {
                int_value: Some(n), ..
            }) => n.to_string(),
            Ok(Token::Function(fn_name)) if fn_name.eq_ignore_ascii_case("calc") => {
                let fn_start = saved.position();
                parser
                    .parse_nested_block(|nested| {
                        while nested.next().is_ok() {}
                        Ok::<_, cssparser::ParseError<()>>(())
                    })
                    .ok()?;
                parser.slice_from(fn_start).trim().to_owned()
            }
            Ok(_) => {
                parser.reset(&saved);
                default_value.to_string()
            }
            Err(_) => default_value.to_string(),
        };
        out.push(format!("{raw_name} {val_str}"));
    }
    (!out.is_empty()).then(|| out.join(" "))
}

/// Validate a CSS `clip-path` property value (`none`, `<clip-source>`, `<geometry-box>`, `<basic-shape>`).
pub(super) fn validate_clip_path(raw: &str, lower: &str) -> bool {
    if lower == "none" {
        return true;
    }
    let parts = split_top_level_whitespace(raw.trim());
    if parts.is_empty() {
        return false;
    }
    let mut has_box = false;
    let mut has_shape = false;
    let mut has_url = false;
    for tok in parts {
        let tl = tok.to_ascii_lowercase();
        if matches!(
            tl.as_str(),
            "margin-box"
                | "border-box"
                | "padding-box"
                | "content-box"
                | "fill-box"
                | "stroke-box"
                | "view-box"
        ) {
            if has_box || has_url {
                return false;
            }
            has_box = true;
        } else if let Some(inner) = strip_fn_call(tok, "url") {
            if has_url || has_box || has_shape {
                return false;
            }
            if !is_non_empty_url_arg(inner) {
                return false;
            }
            has_url = true;
        } else if is_valid_basic_shape(tok) {
            if has_shape || has_url {
                return false;
            }
            has_shape = true;
        } else {
            return false;
        }
    }
    has_box || has_shape || has_url
}

fn strip_fn_call<'a>(tok: &'a str, name: &str) -> Option<&'a str> {
    let (fn_name, rest) = tok.split_once('(')?;
    if !fn_name.eq_ignore_ascii_case(name) {
        return None;
    }
    rest.strip_suffix(')')
}

fn is_non_empty_url_arg(inner: &str) -> bool {
    let t = inner.trim();
    if let Some(q) = t.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        return !q.trim().is_empty();
    }
    if let Some(q) = t.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        return !q.trim().is_empty();
    }
    !t.is_empty() && !t.chars().any(char::is_whitespace)
}

fn is_valid_basic_shape(tok: &str) -> bool {
    let ctx = LengthContext::default();
    if let Some(inner) = strip_fn_call(tok, "inset") {
        return validate_inset_fn(inner, &ctx);
    }
    if let Some(inner) = strip_fn_call(tok, "circle") {
        return validate_circle_fn(inner, &ctx);
    }
    if let Some(inner) = strip_fn_call(tok, "ellipse") {
        return validate_ellipse_fn(inner, &ctx);
    }
    if let Some(inner) = strip_fn_call(tok, "polygon") {
        return validate_polygon_fn(inner, &ctx);
    }
    if let Some(inner) = strip_fn_call(tok, "path") {
        return validate_path_fn(inner);
    }
    if let Some(inner) = strip_fn_call(tok, "xywh") {
        return validate_xywh_fn(inner, &ctx);
    }
    if let Some(inner) = strip_fn_call(tok, "rect") {
        return validate_rect_fn(inner, &ctx);
    }
    strip_fn_call(tok, "shape").is_some_and(|inner| !inner.trim().is_empty())
}

fn is_clip_len_pct(tok: &str, ctx: &LengthContext, non_neg: bool) -> bool {
    let lower = tok.to_ascii_lowercase();
    if non_neg && lower.starts_with('-') && !lower.contains('(') {
        return false;
    }
    let Some(len) = super::units::parse_length_percentage(&lower, ctx) else {
        return false;
    };
    !matches!(len, super::types::Length::Auto)
}

fn is_clip_length_only(tok: &str, ctx: &LengthContext, non_neg: bool) -> bool {
    let lower = tok.to_ascii_lowercase();
    if lower.ends_with('%') {
        return false;
    }
    if non_neg && lower.starts_with('-') && !lower.contains('(') {
        return false;
    }
    super::units::parse_px_length(&lower, ctx)
        .is_some_and(|px| !non_neg || px >= 0.0 || lower.contains('('))
}

fn validate_round_radii(tokens: &[&str], ctx: &LengthContext) -> bool {
    let mut slash = None;
    for (i, &t) in tokens.iter().enumerate() {
        if t == "/" && slash.replace(i).is_some() {
            return false;
        }
    }
    let check_side = |side: &[&str]| {
        (1..=4).contains(&side.len()) && side.iter().all(|t| is_clip_len_pct(t, ctx, true))
    };
    match slash {
        Some(i) => check_side(&tokens[..i]) && check_side(&tokens[i + 1..]),
        None => check_side(tokens),
    }
}

fn split_at_round<'a>(tokens: &'a [&'a str]) -> Option<(&'a [&'a str], Option<&'a [&'a str]>)> {
    let pos = tokens.iter().position(|t| t.eq_ignore_ascii_case("round"));
    match pos {
        Some(i) => {
            let after = &tokens[i + 1..];
            if after.is_empty() || after.iter().any(|t| t.eq_ignore_ascii_case("round")) {
                return None;
            }
            Some((&tokens[..i], Some(after)))
        }
        None => Some((tokens, None)),
    }
}

fn validate_inset_fn(inner: &str, ctx: &LengthContext) -> bool {
    let tokens = split_top_level_whitespace(inner.trim());
    let Some((offsets, round)) = split_at_round(&tokens) else {
        return false;
    };
    if !(1..=4).contains(&offsets.len()) || !offsets.iter().all(|t| is_clip_len_pct(t, ctx, false))
    {
        return false;
    }
    round.is_none_or(|r| validate_round_radii(r, ctx))
}

fn is_shape_radius(tok: &str, ctx: &LengthContext) -> bool {
    tok.eq_ignore_ascii_case("closest-side")
        || tok.eq_ignore_ascii_case("farthest-side")
        || is_clip_len_pct(tok, ctx, true)
}

fn is_valid_shape_pos(tokens: &[&str], ctx: &LengthContext) -> bool {
    if tokens.is_empty() || tokens.len() > 4 {
        return false;
    }
    tokens.iter().all(|t| {
        let l = t.to_ascii_lowercase();
        matches!(l.as_str(), "left" | "right" | "top" | "bottom" | "center")
            || is_clip_len_pct(&l, ctx, false)
    })
}

fn validate_circle_fn(inner: &str, ctx: &LengthContext) -> bool {
    let tokens = split_top_level_whitespace(inner.trim());
    let at_pos = tokens.iter().position(|t| t.eq_ignore_ascii_case("at"));
    let (radii, pos) = match at_pos {
        Some(i) => (&tokens[..i], Some(&tokens[i + 1..])),
        None => (tokens.as_slice(), None),
    };
    if radii.len() > 1 || !radii.iter().all(|t| is_shape_radius(t, ctx)) {
        return false;
    }
    pos.is_none_or(|p| is_valid_shape_pos(p, ctx))
}

fn validate_ellipse_fn(inner: &str, ctx: &LengthContext) -> bool {
    let tokens = split_top_level_whitespace(inner.trim());
    let at_pos = tokens.iter().position(|t| t.eq_ignore_ascii_case("at"));
    let (radii, pos) = match at_pos {
        Some(i) => (&tokens[..i], Some(&tokens[i + 1..])),
        None => (tokens.as_slice(), None),
    };
    if radii.len() > 2 || !radii.iter().all(|t| is_shape_radius(t, ctx)) {
        return false;
    }
    pos.is_none_or(|p| is_valid_shape_pos(p, ctx))
}

fn validate_polygon_fn(inner: &str, ctx: &LengthContext) -> bool {
    let parts = super::values::split_top_level_commas(inner.trim());
    let Some((first, rest)) = parts.split_first() else {
        return false;
    };
    let first_toks = split_top_level_whitespace(first.trim());
    let is_prefix = first_toks.iter().any(|t| {
        t.eq_ignore_ascii_case("nonzero")
            || t.eq_ignore_ascii_case("evenodd")
            || t.eq_ignore_ascii_case("round")
    });
    let point_parts = if is_prefix {
        let valid_prefix = match first_toks.as_slice() {
            [rule] => rule.eq_ignore_ascii_case("nonzero") || rule.eq_ignore_ascii_case("evenodd"),
            [round_kw, len] => {
                round_kw.eq_ignore_ascii_case("round") && is_clip_length_only(len, ctx, true)
            }
            [rule, round_kw, len] => {
                (rule.eq_ignore_ascii_case("nonzero") || rule.eq_ignore_ascii_case("evenodd"))
                    && round_kw.eq_ignore_ascii_case("round")
                    && is_clip_length_only(len, ctx, true)
            }
            _ => false,
        };
        if !valid_prefix {
            return false;
        }
        rest
    } else {
        parts.as_slice()
    };
    !point_parts.is_empty()
        && point_parts.iter().all(|p| {
            let coords = split_top_level_whitespace(p.trim());
            coords.len() == 2 && coords.iter().all(|c| is_clip_len_pct(c, ctx, false))
        })
}

fn is_non_empty_quoted_string(tok: &str) -> bool {
    let t = tok.trim();
    if let Some(q) = t.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        return !q.trim().is_empty();
    }
    if let Some(q) = t.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        return !q.trim().is_empty();
    }
    false
}

fn validate_path_fn(inner: &str) -> bool {
    let parts = super::values::split_top_level_commas(inner.trim());
    match parts.as_slice() {
        [path_str] => is_non_empty_quoted_string(path_str),
        [rule, path_str] => {
            let r = rule.trim();
            (r.eq_ignore_ascii_case("nonzero") || r.eq_ignore_ascii_case("evenodd"))
                && is_non_empty_quoted_string(path_str)
        }
        _ => false,
    }
}

fn validate_xywh_fn(inner: &str, ctx: &LengthContext) -> bool {
    let tokens = split_top_level_whitespace(inner.trim());
    let Some((coords, round)) = split_at_round(&tokens) else {
        return false;
    };
    if coords.len() != 4 {
        return false;
    }
    let ok = is_clip_len_pct(coords[0], ctx, false)
        && is_clip_len_pct(coords[1], ctx, false)
        && is_clip_len_pct(coords[2], ctx, true)
        && is_clip_len_pct(coords[3], ctx, true);
    ok && round.is_none_or(|r| validate_round_radii(r, ctx))
}

fn validate_rect_fn(inner: &str, ctx: &LengthContext) -> bool {
    let tokens = split_top_level_whitespace(inner.trim());
    let Some((coords, round)) = split_at_round(&tokens) else {
        return false;
    };
    if coords.len() != 4 {
        return false;
    }
    let ok = coords
        .iter()
        .all(|t| t.eq_ignore_ascii_case("auto") || is_clip_len_pct(t, ctx, false));
    ok && round.is_none_or(|r| validate_round_radii(r, ctx))
}

/// Return `Some(valid)` for `text-wrap` / `text-wrap-mode` / `text-wrap-style`, else `None`.
pub(super) fn validate_text_wrap_property(name: &str, lower: &str) -> Option<bool> {
    match name {
        "text-wrap-mode" => Some(matches!(lower, "wrap" | "nowrap")),
        "text-wrap-style" => Some(matches!(lower, "auto" | "balance" | "stable" | "pretty")),
        "text-wrap" => Some(parse_text_wrap_tokens(lower).is_some()),
        _ => None,
    }
}

/// Parse `text-wrap` shorthand tokens into `(Option<mode>, Option<style>)`.
pub(super) fn parse_text_wrap_tokens(
    lower: &str,
) -> Option<(Option<&'static str>, Option<&'static str>)> {
    let mut mode = None;
    let mut style = None;
    let tokens = split_top_level_whitespace(lower);
    if tokens.is_empty() || tokens.len() > 2 {
        return None;
    }
    for tok in tokens {
        match tok {
            "wrap" | "nowrap" => {
                let kw = if tok == "wrap" { "wrap" } else { "nowrap" };
                if mode.replace(kw).is_some() {
                    return None;
                }
            }
            "auto" | "balance" | "stable" | "pretty" => {
                let kw = match tok {
                    "auto" => "auto",
                    "balance" => "balance",
                    "stable" => "stable",
                    _ => "pretty",
                };
                if style.replace(kw).is_some() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some((mode, style))
}

pub(super) fn is_valid_content(raw: &str) -> bool {
    use super::pseudo_props::{ContentItem, ContentValue, ListStyleType};
    if raw.is_empty() {
        return false;
    }
    match ContentValue::parse(raw) {
        Some(ContentValue::Items(items)) => items.iter().all(|item| {
            !matches!(
                item,
                ContentItem::Counter {
                    style: ListStyleType::None,
                    ..
                } | ContentItem::Counters {
                    style: ListStyleType::None,
                    ..
                }
            )
        }),
        Some(_) => true,
        None => {
            let lower = raw.to_ascii_lowercase();
            !(lower.contains("counter(") || lower.contains("counters("))
        }
    }
}

/// Validate and canonically serialize `font-variant-east-asian` in CSS Fonts 4 order.
pub(super) fn canonicalize_font_variant_east_asian(lower: &str) -> Option<String> {
    let tokens = split_top_level_whitespace(lower.trim());
    if tokens.is_empty() {
        return None;
    }
    if tokens == ["normal"] {
        return Some("normal".to_owned());
    }
    let (mut variant, mut width, mut ruby) = (None::<&str>, None::<&str>, false);
    for tok in tokens {
        match tok {
            "jis78" | "jis83" | "jis90" | "jis04" | "simplified" | "traditional"
                if variant.replace(tok).is_none() => {}
            "full-width" | "proportional-width" if width.replace(tok).is_none() => {}
            "ruby" if !ruby => ruby = true,
            _ => return None,
        }
    }
    let mut out = Vec::with_capacity(3);
    out.extend(variant);
    out.extend(width);
    if ruby {
        out.push("ruby");
    }
    (!out.is_empty()).then(|| out.join(" "))
}

/// Return `Some(valid)` for `font-variant-east-asian`, else `None`.
pub(super) fn validate_font_variant_east_asian(name: &str, lower: &str) -> Option<bool> {
    (name == "font-variant-east-asian")
        .then(|| canonicalize_font_variant_east_asian(lower).is_some())
}

/// Store a canonicalized `font-variant-east-asian` computed value on `style`.
pub(super) fn apply_font_variant_east_asian(style: &mut super::types::ComputedStyle, v: &str) {
    if let Some(canon) = canonicalize_font_variant_east_asian(v) {
        style
            .computed_colors
            .get_or_insert_with(Box::default)
            .insert("font-variant-east-asian".to_owned(), canon);
    }
}

/// Record canonical `grid-row`/`grid-column` longhands and shortest shorthand in `computed_colors`.
pub(super) fn apply_grid_placement_computed(
    style: &mut super::types::ComputedStyle,
    property: &str,
    raw_value: &str,
) {
    let (shorthand, start_key, end_key) = match property {
        "grid-row-start" | "grid-row-end" => ("grid-row", "grid-row-start", "grid-row-end"),
        "grid-column-start" | "grid-column-end" => {
            ("grid-column", "grid-column-start", "grid-column-end")
        }
        _ => return,
    };
    let Some(canon) = super::shorthand_expand::canonicalize_grid_line(raw_value) else {
        return;
    };
    let map = style.computed_colors.get_or_insert_with(Box::default);
    map.insert(property.to_owned(), canon);
    let start = map.get(start_key).map_or("auto", String::as_str);
    let end = map.get(end_key).map_or("auto", String::as_str);
    let shortest = super::shorthand_expand::format_grid_placement_shorthand(start, end);
    map.insert(shorthand.to_owned(), shortest);
}
