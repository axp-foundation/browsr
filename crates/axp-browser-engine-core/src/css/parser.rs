//! CSS rule, selector, declaration, and value parsing backed by `cssparser`.

use std::borrow::Cow;
use std::sync::Arc;

use cssparser::{ParseError, Parser, Token};

use crate::font_face::FontFaceRegistry;

use super::at_rules::{LayerRegistry, MediaEnv, join_layer_name, media_query_matches};
use super::at_rules_ext::{
    ContainerQuery, ImportRule, ScopeRule, eval_supports_query, parse_container_prelude,
    parse_import_rule, parse_scope_prelude,
};
use super::color::parse_color_with_current;
use super::expand::{canonical_name, expand_shorthand, shorthand_longhands};
use super::flex_grid::apply_flex_grid_declaration;
use super::nesting::{
    StyleBlockItem, extract_at_keyword, is_valid_nested_at_keyword, resolve_nested_selector,
    resolve_scoped_style_selector, rewrite_nested_at_rule, split_style_block_ordered,
    strip_at_keyword,
};
use super::parser_edges::{
    apply_opacity, apply_text_presentation_decl, parse_display, parse_margin_side, parse_position,
};
use super::parser_props::{apply_multicol_decl, apply_overscroll_decl, apply_wave1_declaration};
use super::property_registry::PropertyRegistry;
use super::selector::parse_selector_list;
use super::style_map::FxHashMap;
use super::transform_props::{
    BackfaceVisibility, Isolation, MixBlendMode, ScrollBehavior, TransformStyle,
    parse_transform_list, parse_transform_origin,
};
use super::types::{
    ComputedStyle, Declaration, InheritedFlags, Length, Overflow, StyleRule, Visibility,
};
use super::units::{LengthContext, parse_integer, parse_length_percentage, parse_px_length};
use super::values::parse_transform;
use super::values_ext::{SafeAreaInsets, resolve_env_references, resolve_image_set};

const MAX_AT_RULE_DEPTH: usize = 16;

pub(super) struct ParseContext<'a> {
    pub(super) env: &'a MediaEnv,
    pub(super) layers: &'a mut LayerRegistry,
    pub(super) properties: &'a mut PropertyRegistry,
    pub(super) font_faces: &'a mut FontFaceRegistry,
    pub(super) imports: &'a mut Vec<ImportRule>,
    pub(super) out: &'a mut Vec<StyleRule>,
    pub(super) next_order: &'a mut usize,
    pub(super) string_pool: FxHashMap<Arc<str>, ()>,
}

fn intern_arc_str(pool: &mut FxHashMap<Arc<str>, ()>, s: &str) -> Arc<str> {
    if let Some((existing, ())) = pool.get_key_value(s) {
        return Arc::clone(existing);
    }
    let shared: Arc<str> = Arc::from(s);
    pool.insert(Arc::clone(&shared), ());
    shared
}

#[derive(Clone)]
struct RuleContext {
    layer_prefix: Option<String>,
    layer_rank: Option<usize>,
    container_query: Option<ContainerQuery>,
    scope: Option<ScopeRule>,
    is_starting_style: bool,
    depth: usize,
}

pub(super) fn parse_stylesheet(css: &str, ctx: &mut ParseContext<'_>) {
    let root_rule_ctx = RuleContext {
        layer_prefix: None,
        layer_rank: None,
        container_query: None,
        scope: None,
        is_starting_style: false,
        depth: 0,
    };
    parse_stylesheet_inner(css, ctx, &root_rule_ctx);
}

fn parse_stylesheet_inner(css: &str, ctx: &mut ParseContext<'_>, rule_ctx: &RuleContext) {
    if rule_ctx.depth > MAX_AT_RULE_DEPTH {
        return;
    }
    let mut parser = Parser::new(css);

    while !parser.is_exhausted() {
        parser.skip_whitespace();
        if parser.is_exhausted() {
            break;
        }
        let prelude_start = parser.position();
        let mut at_keyword: Option<String> = None;
        let mut found_block = false;

        loop {
            match parser.next() {
                Ok(Token::AtKeyword(kw)) if at_keyword.is_none() => {
                    at_keyword = Some(kw.to_ascii_lowercase());
                }
                Ok(Token::CurlyBracketBlock) => {
                    found_block = true;
                    break;
                }
                Ok(Token::Semicolon) => break,
                Ok(_) => {}
                Err(_) => break,
            }
        }

        let raw_prelude = parser.slice_from(prelude_start);
        let prelude = raw_prelude.trim_end_matches(['{', ';']).trim();

        if !found_block {
            handle_at_rule_statement(at_keyword.as_deref(), prelude, ctx, rule_ctx);
            continue;
        }

        let block_text = parser
            .parse_nested_block(|nested| {
                let block_start = nested.position();
                while nested.next().is_ok() {}
                Ok::<_, ParseError<()>>(nested.slice_from(block_start).to_owned())
            })
            .unwrap_or_default();

        if let Some(kw) = at_keyword.as_deref() {
            handle_at_rule_block(kw, prelude, &block_text, ctx, rule_ctx);
            continue;
        }

        if is_ambiguous_custom_prop_prelude(prelude) {
            continue;
        }

        emit_style_rule(prelude, &block_text, ctx, rule_ctx);
    }
}

fn is_ambiguous_custom_prop_prelude(prelude: &str) -> bool {
    let trimmed = prelude.trim();
    let Some(rest) = trimmed.strip_prefix("--") else {
        return false;
    };
    let Some(colon_idx) = rest.find(':') else {
        return false;
    };
    let name_part = &rest[..colon_idx];
    !name_part.is_empty()
        && name_part
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn handle_at_rule_statement(
    kw: Option<&str>,
    prelude: &str,
    ctx: &mut ParseContext<'_>,
    rule_ctx: &RuleContext,
) {
    match kw {
        Some("layer") => {
            let rest = strip_at_keyword(prelude, "layer");
            ctx.layers
                .register_list(rest, rule_ctx.layer_prefix.as_deref());
        }
        Some("import") => {
            let rest = strip_at_keyword(prelude, "import");
            if let Some(import_rule) = parse_import_rule(rest) {
                ctx.imports.push(import_rule);
            }
        }
        _ => {}
    }
}

fn emit_style_rule(
    selector_str: &str,
    block_text: &str,
    ctx: &mut ParseContext<'_>,
    rule_ctx: &RuleContext,
) {
    let mut nested_ctx = rule_ctx.clone();
    nested_ctx.depth = rule_ctx.depth.saturating_add(1);
    for item in split_style_block_ordered(block_text) {
        match item {
            StyleBlockItem::Decls(d) => {
                let decls = parse_declaration_list_pooled(&d, &mut ctx.string_pool);
                if decls.is_empty() {
                    continue;
                }
                let has_custom_decls = decls
                    .iter()
                    .any(|d| d.flags.has(super::types::DeclFlags::IS_CUSTOM));
                let decls: Arc<[Declaration]> = Arc::from(decls);
                let scoped = rule_ctx
                    .scope
                    .is_some()
                    .then(|| resolve_scoped_style_selector(selector_str));
                let sel = scoped.as_deref().unwrap_or(selector_str);
                for selector in parse_selector_list(sel).selectors {
                    ctx.out.push(StyleRule {
                        selector: Arc::new(selector),
                        declarations: Arc::clone(&decls),
                        has_custom_decls,
                        layer_rank: rule_ctx.layer_rank,
                        container_query: rule_ctx.container_query.clone(),
                        scope: rule_ctx.scope.clone(),
                        shadow_root: None,
                        is_starting_style: rule_ctx.is_starting_style,
                        order: *ctx.next_order,
                    });
                    *ctx.next_order = ctx.next_order.saturating_add(1);
                }
            }
            StyleBlockItem::Nested { prelude, body } if rule_ctx.depth < MAX_AT_RULE_DEPTH => {
                if let Some(kw) = extract_at_keyword(&prelude) {
                    if is_valid_nested_at_keyword(&kw) {
                        let (p, b) = rewrite_nested_at_rule(selector_str, &kw, &prelude, &body);
                        handle_at_rule_block(&kw, &p, &b, ctx, &nested_ctx);
                    }
                } else {
                    let flat_sel = resolve_nested_selector(selector_str, &prelude);
                    emit_style_rule(&flat_sel, &body, ctx, &nested_ctx);
                }
            }
            StyleBlockItem::Nested { .. } => {}
        }
    }
}

fn handle_at_rule_block(
    kw: &str,
    prelude: &str,
    block_text: &str,
    ctx: &mut ParseContext<'_>,
    rule_ctx: &RuleContext,
) {
    let mut next_ctx = rule_ctx.clone();
    next_ctx.depth = rule_ctx.depth.saturating_add(1);
    match kw {
        "media" => {
            let query = strip_at_keyword(prelude, "media");
            if media_query_matches(query, ctx.env) {
                parse_stylesheet_inner(block_text, ctx, &next_ctx);
            }
        }
        "supports" => {
            let query = strip_at_keyword(prelude, "supports");
            if eval_supports_query(query) {
                parse_stylesheet_inner(block_text, ctx, &next_ctx);
            }
        }
        "container" => {
            let query = strip_at_keyword(prelude, "container");
            if let Some(parsed) = parse_container_prelude(query) {
                next_ctx.container_query = Some(parsed);
                parse_stylesheet_inner(block_text, ctx, &next_ctx);
            }
        }
        "scope" => {
            let scope_prelude = strip_at_keyword(prelude, "scope");
            if let Some(mut parsed) = parse_scope_prelude(scope_prelude) {
                parsed.parent = next_ctx.scope.take().map(Box::new);
                next_ctx.scope = Some(parsed);
                emit_scope_body(block_text, ctx, &next_ctx);
            }
        }
        "starting-style" => {
            next_ctx.is_starting_style = true;
            parse_stylesheet_inner(block_text, ctx, &next_ctx);
        }
        "font-face" => {
            let _ = ctx.font_faces.register_from_block(block_text);
        }
        "property" => {
            let _ = ctx.properties.parse_and_register_in_layer(
                strip_at_keyword(prelude, "property"),
                block_text,
                rule_ctx.layer_rank,
            );
        }
        "layer" => {
            let name = strip_at_keyword(prelude, "layer").trim();
            if name.is_empty() {
                next_ctx.layer_prefix = None;
                next_ctx.layer_rank = Some(ctx.layers.register_anon());
            } else {
                let full = join_layer_name(rule_ctx.layer_prefix.as_deref(), name);
                let rank = ctx.layers.register_named(&full);
                next_ctx.layer_prefix = Some(full);
                next_ctx.layer_rank = Some(rank);
            }
            parse_stylesheet_inner(block_text, ctx, &next_ctx);
        }
        _ => {}
    }
}

fn emit_scope_body(block_text: &str, ctx: &mut ParseContext<'_>, scope_ctx: &RuleContext) {
    if scope_ctx.depth > MAX_AT_RULE_DEPTH {
        return;
    }
    for item in split_style_block_ordered(block_text) {
        match item {
            StyleBlockItem::Decls(d) => emit_style_rule(":where(:scope)", &d, ctx, scope_ctx),
            StyleBlockItem::Nested { prelude, body } => {
                if let Some(kw) = extract_at_keyword(&prelude) {
                    handle_at_rule_block(&kw, &prelude, &body, ctx, scope_ctx);
                } else {
                    emit_style_rule(&prelude, &body, ctx, scope_ctx);
                }
            }
        }
    }
}

pub(super) fn parse_declaration_list(css: &str) -> Vec<Declaration> {
    let mut pool = FxHashMap::default();
    parse_declaration_list_pooled(css, &mut pool)
}

pub(super) fn parse_declaration_list_pooled(
    css: &str,
    pool: &mut FxHashMap<Arc<str>, ()>,
) -> Vec<Declaration> {
    let mut parser = Parser::new(css);
    let mut decls = Vec::new();

    while !parser.is_exhausted() {
        parser.skip_whitespace();
        let Ok(Token::Ident(name)) = parser.next() else {
            consume_until_semicolon(&mut parser);
            continue;
        };
        let property = if name.starts_with("--") {
            intern_arc_str(pool, name)
        } else {
            intern_arc_str(pool, canonical_name(&name.to_ascii_lowercase()))
        };
        if !matches!(parser.next(), Ok(Token::Colon)) {
            consume_until_semicolon(&mut parser);
            continue;
        }
        let val_start = parser.position();
        loop {
            match parser.next() {
                Ok(Token::Semicolon) | Err(_) => break,
                Ok(_) => {}
            }
        }
        let raw_val = parser.slice_from(val_start);
        let (cleaned, important) = strip_important(trim_css_ws(raw_val.trim_end_matches(';')));
        let cleaned = normalize_escaped_eof(cleaned);
        if !cleaned.is_empty() {
            let has_var = super::custom_props::contains_var_call(&cleaned);
            let value = intern_arc_str(pool, &cleaned);
            let normalized_value = if has_var || property.starts_with("--") {
                intern_arc_str(pool, "")
            } else if cleaned.contains("env(") || cleaned.contains("ENV(") {
                let resolved = resolve_env_references(&cleaned, SafeAreaInsets::default());
                intern_arc_str(pool, &trim_css_ws(&resolved).to_ascii_lowercase())
            } else if cleaned.bytes().any(|b| b.is_ascii_uppercase()) {
                intern_arc_str(pool, &trim_css_ws(&cleaned).to_ascii_lowercase())
            } else {
                Arc::clone(&value)
            };
            let is_named_grid_area = property.as_ref() == "grid-area"
                && !normalized_value.contains('/')
                && normalized_value.as_ref() != "auto"
                && super::grid_areas::is_css_ident(&normalized_value);
            if !has_var && !is_named_grid_area && shorthand_longhands(&property).is_some() {
                let expanded = expand_shorthand(&property, &normalized_value).unwrap_or_default();
                if property.as_ref() == "gap"
                    && expanded.iter().any(|(name, val)| {
                        !super::property_table::validate_property_value(name, val)
                    })
                {
                    continue;
                }
                for (name, longhand) in expanded {
                    let value = intern_arc_str(pool, &longhand);
                    decls.push(super::cascade_decl::build_declaration(
                        intern_arc_str(pool, name),
                        Arc::clone(&value),
                        value,
                        important,
                        has_var,
                    ));
                }
                continue;
            }
            let mut decl = super::cascade_decl::build_declaration(
                property,
                value,
                normalized_value,
                important,
                has_var,
            );
            if has_var {
                decl.var_template = Some(super::custom_props::parse_var_template(&decl.value));
            }
            decls.push(decl);
        }
    }
    decls
}

fn normalize_escaped_eof(val: &str) -> Cow<'_, str> {
    if !val.ends_with('\\') || val.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 0 {
        return Cow::Borrowed(val);
    }
    let (mut quote, mut escaped, mut in_url) = (None::<char>, false, false);
    let bytes = val.as_bytes();
    for (i, ch) in val.char_indices() {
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
            '\\' => escaped = true,
            '"' | '\'' => quote = Some(ch),
            ')' => in_url = false,
            'u' | 'U'
                if bytes
                    .get(i..i + 4)
                    .is_some_and(|s| s.eq_ignore_ascii_case(b"url("))
                    && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()) =>
            {
                in_url = true;
            }
            _ => {}
        }
    }
    let stem = &val[..val.len() - 1];
    Cow::Owned(match quote {
        Some(q) => format!("{stem}{q}"),
        None if in_url => format!("{stem}\u{FFFD})"),
        None => format!("{stem}\u{FFFD}"),
    })
}

fn is_css_ws(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\x0C' | '\r')
}

fn trim_css_ws(s: &str) -> &str {
    s.trim_matches(is_css_ws)
}

fn strip_important(value: &str) -> (&str, bool) {
    let trimmed = value.trim_end_matches(is_css_ws);
    if let Some(idx) = trimmed.len().checked_sub(9)
        && trimmed
            .get(idx..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case("important"))
        && let Some(before) = trimmed
            .get(..idx)
            .and_then(|head| head.trim_end_matches(is_css_ws).strip_suffix('!'))
    {
        return (before.trim_end_matches(is_css_ws), true);
    }
    (trimmed, false)
}

fn consume_until_semicolon(parser: &mut Parser<'_>) {
    loop {
        match parser.next() {
            Ok(Token::Semicolon) | Err(_) => break,
            Ok(_) => {}
        }
    }
}

pub(super) fn apply_declaration(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    value: &str,
) {
    let env_resolved = if value.contains("env(") || value.contains("ENV(") {
        Cow::Owned(resolve_env_references(value, SafeAreaInsets::default()))
    } else {
        Cow::Borrowed(value)
    };
    let trimmed = trim_css_ws(&env_resolved);
    if trimmed.bytes().any(|b| b.is_ascii_uppercase()) {
        apply_declaration_normalized(style, flags, property, &trimmed.to_ascii_lowercase());
    } else {
        apply_declaration_normalized(style, flags, property, trimmed);
    }
}

pub(super) fn apply_declaration_normalized(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    v: &str,
) {
    match property {
        "display" => style.display = parse_display(v, style.display),
        "visibility" => {
            style.visibility = match v {
                "hidden" => Visibility::Hidden,
                "collapse" => Visibility::Collapse,
                _ => Visibility::Visible,
            };
            flags.visibility_set = true;
        }
        "opacity" => apply_opacity(style, v),
        "position" => style.position = parse_position(v, style.position),
        "z-index" if v == "auto" => style.z_index = None,
        "z-index" => style.z_index = parse_integer(v).or(style.z_index),
        "pointer-events" => {
            style.pointer_events_none = v == "none";
            flags.pointer_events_set = true;
        }
        "overflow-x" => style.overflow_x = Overflow::parse(v).unwrap_or(style.overflow_x),
        "overflow-y" => style.overflow_y = Overflow::parse(v).unwrap_or(style.overflow_y),
        "text-overflow" => {
            style.text_overflow_ellipsis = v == "ellipsis";
        }
        "box-sizing" => match v {
            "border-box" => style.border_box_sizing = true,
            "content-box" | "initial" | "unset" => style.border_box_sizing = false,
            _ => {}
        },
        "width" => set_size(&mut style.width, v, &flags.lengths),
        "height" => set_size(&mut style.height, v, &flags.lengths),
        "top" => set_length(&mut style.top, v, &flags.lengths),
        "right" => set_length(&mut style.right, v, &flags.lengths),
        "bottom" => set_length(&mut style.bottom, v, &flags.lengths),
        "left" => set_length(&mut style.left, v, &flags.lengths),
        "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => {
            apply_margin_side(style, property, v, &flags.lengths);
        }
        "padding-top" => apply_padding_side(style, 0, v, &flags.lengths),
        "padding-right" => apply_padding_side(style, 1, v, &flags.lengths),
        "padding-bottom" => apply_padding_side(style, 2, v, &flags.lengths),
        "padding-left" => apply_padding_side(style, 3, v, &flags.lengths),
        "color" => {
            let ctx = super::color_spaces::ColorParseContext {
                current_color: style.color,
                is_dark: super::color_value::is_dark_color_scheme(style),
            };
            if let Some(color) = super::color_spaces::parse_color_ext_with_context(v, ctx) {
                style.color = Some(color);
                flags.color_set = true;
            }
        }
        "font-size" => {
            if let Some(px) = parse_px_length(v, &flags.lengths).filter(|px| *px >= 0.0) {
                style.font_size = px;
                flags.font_size_set = true;
            }
        }
        "white-space"
        | "float"
        | "clear"
        | "writing-mode"
        | "unicode-bidi"
        | "text-transform"
        | "cursor"
        | "-webkit-text-security" => {
            apply_text_presentation_decl(style, flags, property, v);
        }
        "isolation"
        | "mix-blend-mode"
        | "transform"
        | "transform-origin"
        | "transform-style"
        | "perspective"
        | "backface-visibility"
        | "scroll-behavior" => {
            apply_transform_and_compositing_decl(style, property, v, &flags.lengths);
        }
        "overscroll-behavior" | "overscroll-behavior-x" | "overscroll-behavior-y" => {
            apply_overscroll_decl(style, property, v);
        }
        "column-count" | "column-width" | "columns" | "column-rule" | "column-rule-width"
        | "column-rule-style" | "column-rule-color" | "column-span" | "column-fill" => {
            apply_multicol_decl(style, property, v, &flags.lengths);
        }
        "contain" => {
            style.contain_paint =
                v.contains("paint") || v.contains("strict") || v.contains("content");
        }
        "background-color" => {
            if v == "currentcolor" {
                style.background = style.color;
            } else if let Some(color) = parse_color_with_current(v, style.color) {
                style.background = Some(color);
            }
        }
        p if apply_wave1_declaration(style, flags, p, v, v) => {}
        _ => apply_flex_grid_declaration(style, property, v, &flags.lengths),
    }
}

fn apply_transform_and_compositing_decl(
    style: &mut ComputedStyle,
    property: &str,
    v: &str,
    ctx: &LengthContext,
) {
    match property {
        "isolation" => {
            if let Some(iso) = Isolation::parse(v) {
                style.isolation = iso;
                style.isolation_isolate = iso == Isolation::Isolate;
            }
        }
        "mix-blend-mode" => {
            if let Some(mode) = MixBlendMode::parse(v) {
                style.mix_blend_mode = mode;
            }
        }
        "transform" => {
            if let Some(ops) = parse_transform_list(v, ctx) {
                style.has_transform = !ops.is_empty();
                style.transform_ops = ops;
            }
            if let Some(transform) = parse_transform(v, ctx) {
                style.has_transform = style.has_transform || v != "none";
                style.transform = transform;
            }
        }
        "transform-origin" => {
            if let Some(origin) = parse_transform_origin(v, ctx) {
                style.transform_origin = origin;
            }
        }
        "transform-style" => {
            if let Some(ts) = TransformStyle::parse(v) {
                style.transform_style = ts;
            }
        }
        "perspective" => {
            if v.eq_ignore_ascii_case("none") {
                style.perspective = None;
            } else if let Some(px) = parse_px_length(v, ctx).filter(|p| p.is_finite() && *p > 0.0) {
                style.perspective = Some(px);
            }
        }
        "backface-visibility" => {
            if let Some(bv) = BackfaceVisibility::parse(v) {
                style.backface_visibility = bv;
            }
        }
        "scroll-behavior" => {
            if let Some(sb) = ScrollBehavior::parse(v) {
                style.scroll_behavior = sb;
            }
        }
        _ => {}
    }
}

fn apply_margin_side(style: &mut ComputedStyle, property: &str, v: &str, ctx: &LengthContext) {
    let idx = match property {
        "margin-top" => 0,
        "margin-right" => 1,
        "margin-bottom" => 2,
        _ => 3,
    };
    if let Some(len) = parse_length_percentage(v, ctx) {
        style.margin_lengths[idx] = len;
    }
    let Some((px, is_auto)) = parse_margin_side(v, ctx) else {
        return;
    };
    let (dst, flag) = match idx {
        0 => (&mut style.margin.top, &mut style.margin_auto.top),
        1 => (&mut style.margin.right, &mut style.margin_auto.right),
        2 => (&mut style.margin.bottom, &mut style.margin_auto.bottom),
        _ => (&mut style.margin.left, &mut style.margin_auto.left),
    };
    *dst = px;
    *flag = is_auto;
}

fn apply_padding_side(style: &mut ComputedStyle, idx: usize, v: &str, ctx: &LengthContext) {
    if let Some(len) = parse_size(v, ctx) {
        style.padding_lengths[idx] = len;
    }
    let dst = match idx {
        0 => &mut style.padding.top,
        1 => &mut style.padding.right,
        2 => &mut style.padding.bottom,
        _ => &mut style.padding.left,
    };
    set_non_negative_px(dst, v, ctx);
}

/// Resolve an `image-set(...)` URL candidate from a CSS `background` or `background-image` value.
#[allow(dead_code)]
pub(super) fn resolve_background_image_set(value: &str, device_pixel_ratio: f32) -> Option<String> {
    resolve_image_set(value, device_pixel_ratio)
}

/// Assign a `<length-percentage>` or `auto`. An invalid value leaves `dst` unchanged.
pub(super) fn set_length(dst: &mut Length, value: &str, ctx: &LengthContext) {
    if let Some(length) = parse_length_percentage(value, ctx) {
        *dst = length;
    }
}

/// Assign a size that rejects negative values and clamps negative `calc()` results.
pub(super) fn set_size(dst: &mut Length, value: &str, ctx: &LengthContext) {
    if let Some(length) = parse_size(value, ctx) {
        *dst = length;
    }
}

/// Parse a non-negative `<length-percentage>` or `auto`.
pub(super) fn parse_size(value: &str, ctx: &LengthContext) -> Option<Length> {
    if value.trim_start().starts_with('-') && !value.contains('(') {
        return None;
    }
    parse_length_percentage(value, ctx).map(clamp_non_negative_length)
}

/// Assign a non-negative pixel length. An invalid value leaves `dst` unchanged.
pub(super) fn set_non_negative_px(dst: &mut f32, value: &str, ctx: &LengthContext) {
    if let Some(px) = parse_px_length(value, ctx)
        && (px >= 0.0 || value.contains('('))
    {
        *dst = px.max(0.0);
    }
}

pub(super) fn clamp_non_negative_length(len: Length) -> Length {
    match len {
        Length::Auto => Length::Auto,
        Length::Px(n) => Length::Px(n.max(0.0)),
        Length::Percent(n) => Length::Percent(n.max(0.0)),
        Length::Vw(n) => Length::Vw(n.max(0.0)),
        Length::Vh(n) => Length::Vh(n.max(0.0)),
        Length::Vmin(n) => Length::Vmin(n.max(0.0)),
        Length::Vmax(n) => Length::Vmax(n.max(0.0)),
        Length::Calc { px, pct } => Length::Calc { px, pct },
        other @ (Length::Math(_)
        | Length::MinContent
        | Length::MaxContent
        | Length::FitContent(_)) => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_url_shorthand_resets_prior_background_color() {
        let mut style = ComputedStyle::default();
        let mut flags = InheritedFlags::default();
        apply_declaration(&mut style, &mut flags, "background-color", "crimson");
        assert!(style.background.is_some());
        apply_declaration(
            &mut style,
            &mut flags,
            "background",
            "url('/hero.png') no-repeat",
        );
        assert_eq!(style.background, None);
        assert_eq!(style.background_gradient, None);
    }

    #[test]
    fn currentcolor_resolves_for_background_and_border() {
        let mut style = ComputedStyle::default();
        let mut flags = InheritedFlags::default();
        apply_declaration(&mut style, &mut flags, "color", "steelblue");
        apply_declaration(&mut style, &mut flags, "background-color", "currentcolor");
        apply_declaration(&mut style, &mut flags, "border", "1px solid currentcolor");
        assert_eq!(style.background, style.color);
        assert_eq!(style.border_color, style.color);
    }

    #[test]
    fn grid_gap_rejects_partial_invalid_pair() {
        let decls = parse_declaration_list("grid-gap: 10px -5px;");
        assert!(decls.is_empty());
        let valid = parse_declaration_list("grid-gap: 12px 10%;");
        assert_eq!(valid.len(), 2);
        assert_eq!(valid[0].property.as_ref(), "row-gap");
        assert_eq!(valid[0].value.as_ref(), "12px");
        assert_eq!(valid[1].property.as_ref(), "column-gap");
        assert_eq!(valid[1].value.as_ref(), "10%");
    }

    #[test]
    fn escaped_eof_in_declaration_value_matches_css_syntax_3() {
        for (input, expected) in [
            (r"--foo:foo\", "foo\u{FFFD}"),
            (r"--foo:1foo\", "1foo\u{FFFD}"),
            (r"--foo:url(foo\", "url(foo\u{FFFD})"),
            (r#"--foo:"foo\"#, r#""foo""#),
            (r"--foo:foo\\", r"foo\\"),
        ] {
            let decls = parse_declaration_list(input);
            assert_eq!(decls.len(), 1, "{input}");
            assert_eq!(decls[0].value.as_ref(), expected, "{input}");
        }
    }

    #[test]
    fn ignores_top_level_ambiguous_custom_property_rules() {
        assert!(is_ambiguous_custom_prop_prelude("--x:hover"));
        assert!(is_ambiguous_custom_prop_prelude("--foo-bar:is(.a)"));
        assert!(!is_ambiguous_custom_prop_prelude(".a"));
        assert!(!is_ambiguous_custom_prop_prelude("div:hover"));
        assert!(!is_ambiguous_custom_prop_prelude("--no-colon"));
        let mut layers = LayerRegistry::default();
        let mut properties = PropertyRegistry::default();
        let mut font_faces = FontFaceRegistry::default();
        let mut imports = Vec::new();
        let mut out = Vec::new();
        let mut next_order = 0usize;
        let mut ctx = ParseContext {
            env: &MediaEnv::default(),
            layers: &mut layers,
            properties: &mut properties,
            font_faces: &mut font_faces,
            imports: &mut imports,
            out: &mut out,
            next_order: &mut next_order,
            string_pool: FxHashMap::default(),
        };
        parse_stylesheet(
            ".a { color: red; } --x:hover { color: blue; } .b { color: green; }",
            &mut ctx,
        );
        assert_eq!(out.len(), 2);
    }
}
