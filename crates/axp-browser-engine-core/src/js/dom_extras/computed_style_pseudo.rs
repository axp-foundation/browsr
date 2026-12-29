//! Pseudo-element argument validation and highlight rule overlay for `getComputedStyle`.

use std::collections::HashMap;

use crate::css::{
    Color, ColorParseContext, ContainerSize, Length, MediaEnv, StyleMap,
    compute_styles_with_media_and_extra, eval_container_query, eval_supports_query, format_px,
    parse_color_ext_with_context, parse_container_prelude, parse_selector_list_strict,
    selector_list_matches,
};
use crate::dom::SlabDom;

use super::computed_style::ComputedStyleData;
use super::computed_style_ext::format_color;

pub(super) enum PseudoEltKind {
    None,
    Invalid,
    Highlight(String),
    Generated(&'static str),
    Other,
}

pub(super) fn parse_pseudo_elt_arg(raw: &str) -> PseudoEltKind {
    let s = raw.trim();
    if s.is_empty() {
        return PseudoEltKind::None;
    }
    if let Some(rest) = s.strip_prefix("::") {
        if rest.is_empty() || rest.starts_with(':') {
            return PseudoEltKind::Invalid;
        }
        let lower = rest.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "selection" | "target-text" | "search-text" | "spelling-error" | "grammar-error"
        ) {
            return PseudoEltKind::Highlight(format!("::{lower}"));
        }
        if let Some(inner) = rest
            .strip_prefix("highlight(")
            .and_then(|t| t.strip_suffix(')'))
        {
            if is_valid_pseudo_ident(inner) {
                return PseudoEltKind::Highlight(format!("::highlight({inner})"));
            }
            return PseudoEltKind::Invalid;
        }
        if matches!(
            lower.as_str(),
            "first-line" | "first-letter" | "marker" | "column"
        ) {
            return PseudoEltKind::Highlight(format!("::{lower}"));
        }
        if lower == "before" {
            return PseudoEltKind::Generated("::before");
        }
        if lower == "after" {
            return PseudoEltKind::Generated("::after");
        }
        if matches!(
            lower.as_str(),
            "placeholder" | "backdrop" | "file-selector-button" | "cue"
        ) {
            return PseudoEltKind::Other;
        }
        if let Some(inner) = rest.strip_prefix("part(").and_then(|t| t.strip_suffix(')'))
            && is_valid_pseudo_ident(inner)
        {
            return PseudoEltKind::Other;
        }
        return PseudoEltKind::Invalid;
    }
    if let Some(rest) = s.strip_prefix(':') {
        let lower = rest.to_ascii_lowercase();
        if matches!(lower.as_str(), "first-line" | "first-letter") {
            return PseudoEltKind::Highlight(format!("::{lower}"));
        }
        if lower == "before" {
            return PseudoEltKind::Generated("::before");
        }
        if lower == "after" {
            return PseudoEltKind::Generated("::after");
        }
        return PseudoEltKind::Invalid;
    }
    PseudoEltKind::Invalid
}

/// CSS Pseudo-Elements 4 §2.2 allowed-property whitelist for `::first-line`.
fn is_first_line_allowed_property(prop: &str) -> bool {
    matches!(
        prop,
        "color"
            | "opacity"
            | "word-spacing"
            | "letter-spacing"
            | "line-height"
            | "vertical-align"
            | "text-transform"
            | "text-shadow"
            | "text-justify"
            | "text-underline-position"
            | "text-indent"
            | "white-space"
            | "tab-size"
            | "word-wrap"
            | "overflow-wrap"
    ) || prop == "font"
        || prop.starts_with("font-")
        || prop == "background"
        || prop.starts_with("background-")
        || prop == "text-decoration"
        || prop.starts_with("text-decoration-")
        || prop == "animation"
        || prop.starts_with("animation-")
}

/// CSS Pseudo-Elements 4 §2.1 allowed-property whitelist for `::first-letter`.
fn is_first_letter_allowed_property(prop: &str) -> bool {
    matches!(
        prop,
        "color"
            | "opacity"
            | "float"
            | "box-shadow"
            | "word-spacing"
            | "letter-spacing"
            | "line-height"
            | "vertical-align"
            | "text-transform"
            | "text-shadow"
            | "text-justify"
            | "text-underline-position"
            | "text-indent"
            | "white-space"
            | "word-wrap"
            | "overflow-wrap"
            | "initial-letter"
            | "initial-letter-align"
    ) || prop == "font"
        || prop.starts_with("font-")
        || prop == "background"
        || prop.starts_with("background-")
        || prop == "margin"
        || prop.starts_with("margin-")
        || prop == "padding"
        || prop.starts_with("padding-")
        || prop == "border"
        || prop.starts_with("border-")
        || prop == "text-decoration"
        || prop.starts_with("text-decoration-")
        || prop == "animation"
        || prop.starts_with("animation-")
}

fn strip_pseudo_suffix<'a>(selector: &'a str, pseudo: &str) -> Option<&'a str> {
    let trimmed = selector.trim();
    if let Some(base) = trimmed.strip_suffix(pseudo) {
        return Some(base.trim());
    }
    if let Some(single) = pseudo.strip_prefix(':')
        && matches!(
            pseudo,
            "::first-line" | "::first-letter" | "::before" | "::after"
        )
        && let Some(base) = trimmed.strip_suffix(single)
        && !base.ends_with(':')
    {
        return Some(base.trim());
    }
    None
}

fn is_valid_pseudo_ident(ident: &str) -> bool {
    let mut chars = ident.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_' || first == '-')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || !c.is_ascii())
}

fn is_highlight_pseudo(pseudo: &str) -> bool {
    matches!(
        pseudo,
        "::selection" | "::target-text" | "::search-text" | "::spelling-error" | "::grammar-error"
    ) || pseudo.starts_with("::highlight(")
}

fn ancestor_chain_root_to_self(dom: &SlabDom, slot: u32) -> Vec<u32> {
    let mut chain = Vec::new();
    let mut cur = slot;
    let mut hops = 0usize;
    while hops < 256 {
        let Some(node) = dom.get(cur) else {
            break;
        };
        if !matches!(node.kind, crate::dom::NodeKind::Element { .. }) {
            break;
        }
        chain.push(cur);
        if node.parent == cur {
            break;
        }
        cur = node.parent;
        hops = hops.saturating_add(1);
    }
    chain.reverse();
    chain
}

struct PseudoRuleCtx<'a> {
    dom: &'a SlabDom,
    target_slot: u32,
    pseudo: &'a str,
    highlight_ctx: ColorParseContext,
    ancestors: &'a [ContainerSize],
    originating_props: &'a HashMap<String, String>,
    originating_font_size: f32,
    root_font_size: f32,
    env: MediaEnv,
}

fn advance_quoted(bytes: &[u8], i: &mut usize, quote: &mut Option<u8>) -> bool {
    let b = bytes[*i];
    if let Some(q) = *quote {
        if b == b'\\' && *i + 1 < bytes.len() {
            *i += 2;
        } else {
            if b == q {
                *quote = None;
            }
            *i += 1;
        }
        return true;
    }
    if b == b'"' || b == b'\'' {
        *quote = Some(b);
        *i += 1;
        return true;
    }
    false
}

fn strip_css_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let bytes = css.as_bytes();
    let (mut seg_start, mut i, mut quote) = (0usize, 0usize, None);
    while i < bytes.len() {
        if advance_quoted(bytes, &mut i, &mut quote) {
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            out.push_str(&css[seg_start..i]);
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            seg_start = i;
            continue;
        }
        i += 1;
    }
    out.push_str(&css[seg_start..]);
    out
}

fn next_css_block(input: &str) -> Option<(&str, &str, &str)> {
    let bytes = input.as_bytes();
    let (mut i, mut prelude_start, mut quote) = (0usize, 0usize, None);
    while i < bytes.len() {
        if advance_quoted(bytes, &mut i, &mut quote) {
            continue;
        }
        match bytes[i] {
            b';' => prelude_start = i + 1,
            b'{' => {
                let prelude = input[prelude_start..i].trim();
                let body_start = i + 1;
                let end = find_matching_brace(bytes, body_start)?;
                return Some((prelude, &input[body_start..end], &input[end + 1..]));
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn find_matching_brace(bytes: &[u8], body_start: usize) -> Option<usize> {
    let (mut depth, mut j, mut quote) = (1usize, body_start, None);
    while j < bytes.len() {
        if advance_quoted(bytes, &mut j, &mut quote) {
            continue;
        }
        match bytes[j] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(j);
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

fn split_at_rule(prelude: &str) -> Option<(String, &str)> {
    let rest = prelude.strip_prefix('@')?.trim_start();
    let end = rest
        .find(|c: char| c.is_ascii_whitespace() || c == '(')
        .unwrap_or(rest.len());
    Some((rest[..end].to_ascii_lowercase(), rest[end..].trim()))
}

fn split_css_declarations(body: &str) -> Vec<&str> {
    let bytes = body.as_bytes();
    let mut out = Vec::new();
    let (mut start, mut i, mut quote, mut paren) = (0usize, 0usize, None, 0usize);
    while i < bytes.len() {
        if advance_quoted(bytes, &mut i, &mut quote) {
            continue;
        }
        match bytes[i] {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b';' if paren == 0 => {
                let seg = body[start..i].trim();
                if !seg.is_empty() {
                    out.push(seg);
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    let tail = body[start..].trim();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

fn parse_px_value(raw: &str) -> Option<f32> {
    raw.trim()
        .strip_suffix("px")
        .and_then(|n| n.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
}

fn resolve_pseudo_length_px(
    raw: &str,
    em_base: f32,
    rem_base: f32,
    ancestors: &[ContainerSize],
    env: MediaEnv,
) -> Option<f32> {
    let t = raw.trim().to_ascii_lowercase();
    if t == "0" {
        return Some(0.0);
    }
    let cw = ancestors.first().map_or(env.viewport_width, |c| c.width);
    let ch = ancestors.first().map_or(env.viewport_height, |c| c.height);
    let units = [
        ("cqmin", cw.min(ch) / 100.0),
        ("cqmax", cw.max(ch) / 100.0),
        ("cqw", cw / 100.0),
        ("cqh", ch / 100.0),
        ("cqi", cw / 100.0),
        ("cqb", ch / 100.0),
        ("rem", rem_base),
        ("em", em_base),
        ("px", 1.0),
    ];
    for (suffix, scale) in units {
        if let Some(num) = t.strip_suffix(suffix) {
            let v = num.trim().parse::<f32>().ok()?;
            let px = v * scale;
            return px.is_finite().then_some(px);
        }
    }
    None
}

fn set_computed_prop(data: &mut ComputedStyleData, prop: &str, value: String) {
    if !data.props.contains_key(prop) {
        data.ordered_keys.push(prop.to_owned());
    }
    data.props.insert(prop.to_owned(), value);
}

fn format_box_shorthand(t: &str, r: &str, b: &str, l: &str) -> String {
    if t == r && r == b && b == l {
        t.to_owned()
    } else if t == b && r == l {
        format!("{t} {r}")
    } else if r == l {
        format!("{t} {r} {b}")
    } else {
        format!("{t} {r} {b} {l}")
    }
}

fn try_apply_scroll_margin_shorthand(
    prop: &str,
    val: &str,
    em_base: f32,
    ctx: &PseudoRuleCtx<'_>,
    data: &mut ComputedStyleData,
) -> bool {
    if val.eq_ignore_ascii_case("inherit") {
        let keys: &[&str] = match prop {
            "scroll-margin" => &[
                "scroll-margin",
                "scroll-margin-top",
                "scroll-margin-right",
                "scroll-margin-bottom",
                "scroll-margin-left",
            ],
            "scroll-margin-block" => &[
                "scroll-margin-block",
                "scroll-margin-block-start",
                "scroll-margin-block-end",
            ],
            "scroll-margin-inline" => &[
                "scroll-margin-inline",
                "scroll-margin-inline-start",
                "scroll-margin-inline-end",
            ],
            _ => return false,
        };
        for &k in keys {
            if let Some(orig) = ctx.originating_props.get(k) {
                set_computed_prop(data, k, orig.clone());
            }
        }
        return true;
    }
    let resolved: Option<Vec<String>> = val
        .split_ascii_whitespace()
        .map(|tok| {
            resolve_pseudo_length_px(tok, em_base, ctx.root_font_size, ctx.ancestors, ctx.env)
                .map(format_px)
        })
        .collect();
    let Some(parts) = resolved else {
        return false;
    };
    match prop {
        "scroll-margin" => {
            let (t, r, b, l) = match parts.as_slice() {
                [a] => (a.as_str(), a.as_str(), a.as_str(), a.as_str()),
                [a, b] => (a.as_str(), b.as_str(), a.as_str(), b.as_str()),
                [a, b, c] => (a.as_str(), b.as_str(), c.as_str(), b.as_str()),
                [a, b, c, d] => (a.as_str(), b.as_str(), c.as_str(), d.as_str()),
                _ => return false,
            };
            set_computed_prop(data, "scroll-margin-top", t.to_owned());
            set_computed_prop(data, "scroll-margin-right", r.to_owned());
            set_computed_prop(data, "scroll-margin-bottom", b.to_owned());
            set_computed_prop(data, "scroll-margin-left", l.to_owned());
            set_computed_prop(data, "scroll-margin", format_box_shorthand(t, r, b, l));
            true
        }
        "scroll-margin-block" | "scroll-margin-inline" => {
            let (s, e) = match parts.as_slice() {
                [a] => (a.as_str(), a.as_str()),
                [a, b] => (a.as_str(), b.as_str()),
                _ => return false,
            };
            let (start_k, end_k) = if prop == "scroll-margin-block" {
                ("scroll-margin-block-start", "scroll-margin-block-end")
            } else {
                ("scroll-margin-inline-start", "scroll-margin-inline-end")
            };
            set_computed_prop(data, start_k, s.to_owned());
            set_computed_prop(data, end_k, e.to_owned());
            let canon = if s == e {
                s.to_owned()
            } else {
                format!("{s} {e}")
            };
            set_computed_prop(data, prop, canon);
            true
        }
        _ => false,
    }
}

fn apply_pseudo_declaration(
    prop: &str,
    val: &str,
    ctx: &PseudoRuleCtx<'_>,
    data: &mut ComputedStyleData,
) {
    let em_base = if prop == "font-size" {
        ctx.originating_font_size
    } else {
        data.props
            .get("font-size")
            .and_then(|s| parse_px_value(s))
            .unwrap_or(ctx.originating_font_size)
    };
    if matches!(
        prop,
        "scroll-margin" | "scroll-margin-block" | "scroll-margin-inline"
    ) && try_apply_scroll_margin_shorthand(prop, val, em_base, ctx, data)
    {
        return;
    }
    if val.eq_ignore_ascii_case("inherit") {
        if let Some(orig) = ctx.originating_props.get(prop) {
            set_computed_prop(data, prop, orig.clone());
        }
        return;
    }
    let serialized = if matches!(
        prop,
        "color" | "background-color" | "text-decoration-color" | "caret-color"
    ) {
        parse_color_ext_with_context(val, ctx.highlight_ctx)
            .map(|c| {
                format_color(Color {
                    r: c.r,
                    g: c.g,
                    b: c.b,
                    a: c.a,
                })
            })
            .unwrap_or_else(|| val.to_owned())
    } else if let Some(px) =
        resolve_pseudo_length_px(val, em_base, ctx.root_font_size, ctx.ancestors, ctx.env)
    {
        format_px(px)
    } else {
        val.to_owned()
    };
    set_computed_prop(data, prop, serialized);
}

fn walk_pseudo_rules(css: &str, ctx: &PseudoRuleCtx<'_>, data: &mut ComputedStyleData) {
    let is_first_line = ctx.pseudo == "::first-line";
    let is_first_letter = ctx.pseudo == "::first-letter";
    let mut rest = css;
    while let Some((prelude, body, next)) = next_css_block(rest) {
        rest = next;
        if let Some((name, args)) = split_at_rule(prelude) {
            match name.as_str() {
                "container" => {
                    if let Some(query) = parse_container_prelude(args)
                        && eval_container_query(&query, ctx.ancestors)
                    {
                        walk_pseudo_rules(body, ctx, data);
                    }
                }
                "supports" => {
                    if eval_supports_query(args) {
                        walk_pseudo_rules(body, ctx, data);
                    }
                }
                "layer" => walk_pseudo_rules(body, ctx, data),
                _ => {}
            }
            continue;
        }
        let matched = prelude.split(',').any(|sel_part| {
            let Some(base) = strip_pseudo_suffix(sel_part, ctx.pseudo) else {
                return false;
            };
            let target = if base.is_empty() { "*" } else { base };
            parse_selector_list_strict(target)
                .is_ok_and(|list| selector_list_matches(ctx.dom, ctx.target_slot, &list))
        });
        if !matched {
            continue;
        }
        for decl in split_css_declarations(body) {
            let Some((prop, val)) = decl.split_once(':') else {
                continue;
            };
            let prop = prop.trim().to_ascii_lowercase();
            let val = val.trim();
            if prop.is_empty() || val.is_empty() {
                continue;
            }
            if (is_first_line && !is_first_line_allowed_property(&prop))
                || (is_first_letter && !is_first_letter_allowed_property(&prop))
            {
                continue;
            }
            apply_pseudo_declaration(&prop, val, ctx, data);
        }
    }
}

fn ancestor_container_sizes(
    dom: &SlabDom,
    slot: u32,
    styles: &StyleMap,
    env: MediaEnv,
) -> Vec<ContainerSize> {
    let mut chain = Vec::new();
    let Some(start_node) = dom.get(slot) else {
        return Vec::new();
    };
    if start_node.parent == slot {
        return Vec::new();
    }
    let mut cur = start_node.parent;
    let mut hops = 0usize;
    while hops < 256 {
        let Some(node) = dom.get(cur) else {
            break;
        };
        if !matches!(node.kind, crate::dom::NodeKind::Element { .. }) {
            break;
        }
        chain.push(cur);
        if node.parent == cur {
            break;
        }
        cur = node.parent;
        hops = hops.saturating_add(1);
    }
    chain.reverse();

    let mut containers: Vec<ContainerSize> = Vec::new();
    for anc in chain {
        let Some(st) = styles.get(&anc) else {
            continue;
        };
        let Some(ct) = st.container_type.as_deref() else {
            continue;
        };
        if ct.trim().eq_ignore_ascii_case("normal") || ct.trim().is_empty() {
            continue;
        }
        let parent_w = containers.last().map_or(env.viewport_width, |c| c.width);
        let parent_h = containers.last().map_or(env.viewport_height, |c| c.height);
        let width = match st.width {
            Length::Px(px) => px,
            Length::Percent(pct) => parent_w * pct / 100.0,
            Length::Calc { px, pct } => parent_w * pct / 100.0 + px,
            Length::Auto => parent_w,
            other => other
                .resolve_viewport_px(env.viewport_width, env.viewport_height)
                .unwrap_or(parent_w),
        };
        let height = match st.height {
            Length::Px(px) => px,
            Length::Percent(pct) => parent_h * pct / 100.0,
            Length::Calc { px, pct } => parent_h * pct / 100.0 + px,
            Length::Auto => env.viewport_height,
            other => other
                .resolve_viewport_px(env.viewport_width, env.viewport_height)
                .unwrap_or(env.viewport_height),
        };
        containers.push(ContainerSize {
            name: st.container_name.clone(),
            width,
            height,
            container_type: st.container_type.clone(),
        });
    }
    containers.reverse();
    containers
}

fn root_font_size_from_styles(dom: &SlabDom, slot: u32, styles: &StyleMap) -> f32 {
    ancestor_chain_root_to_self(dom, slot)
        .first()
        .and_then(|root| styles.get(root))
        .map_or(16.0, |st| st.font_size)
}

fn apply_pseudo_rules_for_target(
    ctx: &PseudoRuleCtx<'_>,
    sheets: &[String],
    data: &mut ComputedStyleData,
) {
    for css in sheets {
        walk_pseudo_rules(css, ctx, data);
    }
}

pub(super) fn apply_highlight_pseudo_rules(
    dom: &SlabDom,
    slot: u32,
    pseudo: &str,
    adopted: &[String],
    data: &mut ComputedStyleData,
) {
    if pseudo == "::marker" {
        for (prop, val) in [
            ("unicode-bidi", "isolate"),
            ("font-variant-numeric", "tabular-nums"),
            ("text-transform", "none"),
            ("text-indent", "0px"),
        ] {
            set_computed_prop(data, prop, val.to_owned());
        }
    }
    let originating_props = data.props.clone();
    let originating_font_size = originating_props
        .get("font-size")
        .and_then(|s| parse_px_value(s))
        .unwrap_or(16.0);
    let originating_color = originating_props
        .get("color")
        .and_then(|c| parse_color_ext_with_context(c, ColorParseContext::default()));
    let highlight_ctx = ColorParseContext {
        current_color: originating_color,
        is_dark: false,
    };
    let mut sheets: Vec<String> = dom
        .style_slots()
        .iter()
        .map(|&s| strip_css_comments(&dom.text_content(s)))
        .collect();
    sheets.extend(adopted.iter().map(|s| strip_css_comments(s)));

    let needs_styles = sheets.iter().any(|s| {
        let lower = s.to_ascii_lowercase();
        lower.contains("@container") || lower.contains("cq") || lower.contains("rem")
    });
    let env = MediaEnv::default();
    let extra: Vec<&str> = adopted.iter().map(String::as_str).collect();
    let styles = needs_styles.then(|| compute_styles_with_media_and_extra(dom, &env, &extra));
    let root_font_size = styles
        .as_ref()
        .map_or(16.0, |st| root_font_size_from_styles(dom, slot, st));

    let targets = if is_highlight_pseudo(pseudo) {
        ancestor_chain_root_to_self(dom, slot)
    } else {
        vec![slot]
    };
    for target_slot in targets {
        let ancestors = styles
            .as_ref()
            .map(|st| ancestor_container_sizes(dom, target_slot, st, env))
            .unwrap_or_default();
        let ctx = PseudoRuleCtx {
            dom,
            target_slot,
            pseudo,
            highlight_ctx,
            ancestors: &ancestors,
            originating_props: &originating_props,
            originating_font_size,
            root_font_size,
            env,
        };
        apply_pseudo_rules_for_target(&ctx, &sheets, data);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn highlight_pseudo_search_text_and_currentcolor() {
        assert!(matches!(
            parse_pseudo_elt_arg("::search-text"),
            PseudoEltKind::Highlight(ref s) if s == "::search-text"
        ));
        let dom = crate::dom::parse_html_chunked(
            "<!doctype html><html><head><style>\
             .target::search-text { color: currentcolor; background-color: currentcolor; }\
             .target::search-text:current { color: red; background-color: red; }\
             </style></head><body><div class=\"target\"></div></body></html>",
        );
        let div = (0..dom.len() as u32)
            .find(|&s| dom.attr(s, "class") == Some("target"))
            .unwrap();

        let mut props = HashMap::new();
        props.insert("color".to_owned(), "rgb(0, 255, 0)".to_owned());
        props.insert("background-color".to_owned(), "rgb(0, 128, 0)".to_owned());
        let mut data = ComputedStyleData {
            props,
            ordered_keys: vec!["color".to_owned(), "background-color".to_owned()],
        };
        apply_highlight_pseudo_rules(&dom, div, "::search-text", &[], &mut data);
        assert_eq!(
            data.props.get("color").map(String::as_str),
            Some("rgb(0, 255, 0)")
        );
        assert_eq!(
            data.props.get("background-color").map(String::as_str),
            Some("rgb(0, 255, 0)")
        );
    }

    #[test]
    fn parse_and_strip_before_after_single_and_double_colon() {
        assert!(matches!(
            parse_pseudo_elt_arg(":before"),
            PseudoEltKind::Generated("::before")
        ));
        assert!(matches!(
            parse_pseudo_elt_arg("::before"),
            PseudoEltKind::Generated("::before")
        ));
        assert!(matches!(
            parse_pseudo_elt_arg(":after"),
            PseudoEltKind::Generated("::after")
        ));
        assert!(matches!(
            parse_pseudo_elt_arg("::AFTER"),
            PseudoEltKind::Generated("::after")
        ));
        assert_eq!(strip_pseudo_suffix("div:before", "::before"), Some("div"));
        assert_eq!(strip_pseudo_suffix("div::before", "::before"), Some("div"));
        assert_eq!(strip_pseudo_suffix("div:after", "::after"), Some("div"));
        assert_eq!(strip_pseudo_suffix("div::after", "::after"), Some("div"));
    }

    #[test]
    fn highlight_pseudo_inherits_currentcolor_from_ancestor() {
        let dom = crate::dom::parse_html_chunked(
            "<!doctype html><html><head><style>\
             #target { background-color: green; color: lime; }\
             #target::selection { color: currentcolor; background-color: currentcolor; }\
             #target::target-text { color: currentcolor; background-color: currentcolor; }\
             #target::search-text { color: currentcolor; background-color: currentcolor; }\
             #target::search-text:current { color: red; background-color: red; }\
             #target::spelling-error { color: currentcolor; background-color: currentcolor; }\
             #target::grammar-error { color: currentcolor; background-color: currentcolor; }\
             #target::highlight(foo) { color: currentcolor; background-color: currentcolor; }\
             </style></head><body><div id=\"target\"><span id=\"child\"></span></div></body></html>",
        );
        let child = (0..dom.len() as u32)
            .find(|&s| dom.attr(s, "id") == Some("child"))
            .unwrap();
        for pseudo in [
            "::selection",
            "::target-text",
            "::search-text",
            "::spelling-error",
            "::grammar-error",
            "::highlight(foo)",
        ] {
            let mut props = HashMap::new();
            props.insert("color".to_owned(), "rgb(0, 255, 0)".to_owned());
            props.insert("background-color".to_owned(), "rgba(0, 0, 0, 0)".to_owned());
            let mut data = ComputedStyleData {
                props,
                ordered_keys: vec!["color".to_owned(), "background-color".to_owned()],
            };
            apply_highlight_pseudo_rules(&dom, child, pseudo, &[], &mut data);
            assert_eq!(
                data.props.get("color").map(String::as_str),
                Some("rgb(0, 255, 0)"),
                "{pseudo} color"
            );
            assert_eq!(
                data.props.get("background-color").map(String::as_str),
                Some("rgb(0, 255, 0)"),
                "{pseudo} background-color"
            );
        }
    }

    #[test]
    fn column_pseudo_parses_expands_scroll_margin_and_resolves_em_and_inherit() {
        assert!(matches!(
            parse_pseudo_elt_arg("::column"),
            PseudoEltKind::Highlight(ref s) if s == "::column"
        ));
        let dom = crate::dom::parse_html_chunked(
            "<!doctype html><html><head><style>\
             #mc { font-size: 20px; }\
             #mc::column {\
               font-size: 2em;\
               scroll-snap-align: start;\
               scroll-snap-stop: always;\
               scroll-margin: 2px;\
             }\
             #mc2::column {\
               font-size: inherit;\
               scroll-margin: 1em 2em;\
             }\
             </style></head><body><div id=\"mc\"></div><div id=\"mc2\"></div></body></html>",
        );
        let mc = (0..dom.len() as u32)
            .find(|&s| dom.attr(s, "id") == Some("mc"))
            .unwrap();
        let mut props = HashMap::new();
        props.insert("font-size".to_owned(), "20px".to_owned());
        let mut data = ComputedStyleData {
            props,
            ordered_keys: vec!["font-size".to_owned()],
        };
        apply_highlight_pseudo_rules(&dom, mc, "::column", &[], &mut data);
        assert_eq!(
            data.props.get("font-size").map(String::as_str),
            Some("40px")
        );
        assert_eq!(
            data.props.get("scroll-snap-align").map(String::as_str),
            Some("start")
        );
        assert_eq!(
            data.props.get("scroll-snap-stop").map(String::as_str),
            Some("always")
        );
        assert_eq!(
            data.props.get("scroll-margin").map(String::as_str),
            Some("2px")
        );
        assert_eq!(
            data.props.get("scroll-margin-top").map(String::as_str),
            Some("2px")
        );
        assert_eq!(
            data.props.get("scroll-margin-left").map(String::as_str),
            Some("2px")
        );

        let mc2 = (0..dom.len() as u32)
            .find(|&s| dom.attr(s, "id") == Some("mc2"))
            .unwrap();
        let mut props2 = HashMap::new();
        props2.insert("font-size".to_owned(), "10px".to_owned());
        let mut data2 = ComputedStyleData {
            props: props2,
            ordered_keys: vec!["font-size".to_owned()],
        };
        apply_highlight_pseudo_rules(&dom, mc2, "::column", &[], &mut data2);
        assert_eq!(
            data2.props.get("font-size").map(String::as_str),
            Some("10px")
        );
        assert_eq!(
            data2.props.get("scroll-margin").map(String::as_str),
            Some("10px 20px")
        );
        assert_eq!(
            data2.props.get("scroll-margin-top").map(String::as_str),
            Some("10px")
        );
        assert_eq!(
            data2.props.get("scroll-margin-right").map(String::as_str),
            Some("20px")
        );
    }

    #[test]
    fn container_query_pseudo_highlight_matches_and_resolves_cqw() {
        let dom = crate::dom::parse_html_chunked(
            "<!doctype html><html><head><style>\
             #container { container-type: inline-size; width: 300px; height: 200px; }\
             #target::highlight(foo) { color: red; }\
             @container (width >= 300px) {\
               #target::highlight(foo) { color: green; }\
               #target::highlight(bar) { text-underline-offset: 10cqw; }\
             }\
             @container (width >= 500px) {\
               #target::highlight(foo) { color: blue; }\
             }\
             </style></head><body>\
             <div id=\"container\"><div id=\"target\"></div></div>\
             </body></html>",
        );
        let target = (0..dom.len() as u32)
            .find(|&s| dom.attr(s, "id") == Some("target"))
            .unwrap();

        let mut foo_data = ComputedStyleData {
            props: HashMap::new(),
            ordered_keys: Vec::new(),
        };
        apply_highlight_pseudo_rules(&dom, target, "::highlight(foo)", &[], &mut foo_data);
        assert_eq!(
            foo_data.props.get("color").map(String::as_str),
            Some("rgb(0, 128, 0)")
        );

        let mut bar_data = ComputedStyleData {
            props: HashMap::new(),
            ordered_keys: Vec::new(),
        };
        apply_highlight_pseudo_rules(&dom, target, "::highlight(bar)", &[], &mut bar_data);
        assert_eq!(
            bar_data
                .props
                .get("text-underline-offset")
                .map(String::as_str),
            Some("30px")
        );
    }
}
