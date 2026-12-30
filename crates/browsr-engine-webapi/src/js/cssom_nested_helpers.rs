//! Helpers for `@container` query serialization and inserted `CSSNestedDeclarations` rules.

use std::borrow::Cow;

use ecmar::{EcmaResult, JsValue, Vm};

use crate::js::dom_extras::camel_to_kebab;
use crate::js::ecmar_rt::{arg, arg_str, js_num, js_undef, throw_dom_exception};

use super::cssom_owner_sheet::sync_owner_style_element;
use super::cssom_rules::{SheetRefData, read_ref_data};
use super::cssom_rules_fmt::{
    css_text_for_rule, decl_entries, format_decl_list, format_nested_item_ctx,
    format_rule_css_text, is_group_at_rule_selector, is_valid_nested_insert, read_decls_from_rule,
    read_effective_nested_list, split_body_ordered, split_rule_block, strip_leading_comments,
};
use super::cssom_sheet::{CssStyleSheetData, split_top_level_rules, step_css_quote};

/// CSS name of a `CSSStyleDeclaration` property.
pub(super) fn css_prop_kebab(name: &str) -> Cow<'_, str> {
    if name == "cssFloat" {
        Cow::Borrowed("float")
    } else {
        camel_to_kebab(name)
    }
}

/// Serialize stylesheet rules for cascade sync, splicing inserted `CSSNestedDeclarations`.
pub(super) fn serialize_sheet_rules(data: &CssStyleSheetData) -> String {
    if data.inserted_nested_decls.is_empty() {
        return data.rules.join("\n");
    }
    let mut out = Vec::with_capacity(data.rules.len());
    for (ri, rule) in data.rules.iter().enumerate() {
        let Some(extra) = data.inserted_nested_decls.get(&ri) else {
            out.push(rule.clone());
            continue;
        };
        let Some((p, body, _)) = split_rule_block(rule) else {
            out.push(rule.clone());
            continue;
        };
        let sel = p.trim_end_matches('{').trim();
        let (decls, mut nested) = split_body_ordered(body, is_group_at_rule_selector(sel));
        let mut combined = extra.clone();
        combined.append(&mut nested);
        out.push(format_rule_css_text(sel, &decls, &combined));
    }
    out.join("\n")
}

/// Replace direct declarations in a rule block while preserving any nested rules.
pub(super) fn rewrite_rule_block_decls(item: &str, cleaned: &str) -> String {
    let Some((lp, lbody, _)) = split_rule_block(item) else {
        return format_decl_list(cleaned);
    };
    let lsel = lp.trim_end_matches('{').trim();
    let (_, lnested) = split_body_ordered(lbody, is_group_at_rule_selector(lsel));
    let decl_list: Vec<String> = decl_entries(cleaned)
        .map(|(k, v)| format!("{k}: {v};"))
        .collect();
    format_rule_css_text(lsel, &decl_list, &lnested)
}

/// Rewrite a nested `@media` rule's condition text and sync the owning `<style>` element.
pub(super) fn rewrite_nested_media_condition(
    vm: &mut Vm,
    d: SheetRefData,
    media_text: &str,
) -> EcmaResult<()> {
    let (owner, joined) = {
        let Some(data) = vm.host_data_mut::<CssStyleSheetData>(d.sheet) else {
            return Ok(());
        };
        let Some(ri) = d.rule_idx else {
            return Ok(());
        };
        let Some(ni) = d.nested_idx else {
            return Ok(());
        };
        let offset = data.inserted_nested_decls.get(&ri).map_or(0, Vec::len);
        let Some(adj) = ni.checked_sub(offset) else {
            return Ok(());
        };
        let next_sel = if media_text.trim().is_empty() {
            "@media".to_owned()
        } else {
            format!("@media {}", media_text.trim())
        };
        let Some(rule) = data.rules.get_mut(ri) else {
            return Ok(());
        };
        let Some((p, body, _)) = split_rule_block(rule) else {
            return Ok(());
        };
        let outer_sel = p.trim_end_matches('{').trim();
        let (decls, mut nested) = split_body_ordered(body, is_group_at_rule_selector(outer_sel));
        let Some(sub) = nested.get_mut(adj) else {
            return Ok(());
        };
        let Some((sp, sbody, _)) = split_rule_block(sub) else {
            return Ok(());
        };
        let ssel = sp.trim_end_matches('{').trim();
        if let Some(si) = d.sub_nested_idx {
            let (sdecls, mut snested) = split_body_ordered(sbody, is_group_at_rule_selector(ssel));
            let Some(leaf) = snested.get_mut(si) else {
                return Ok(());
            };
            let Some((_, lbody, _)) = split_rule_block(leaf) else {
                return Ok(());
            };
            let (ldecls, lnested) = split_body_ordered(lbody, true);
            *leaf = format_rule_css_text(&next_sel, &ldecls, &lnested);
            *sub = format_rule_css_text(ssel, &sdecls, &snested);
        } else {
            let (sdecls, snested) = split_body_ordered(sbody, true);
            *sub = format_rule_css_text(&next_sel, &sdecls, &snested);
        }
        *rule = format_rule_css_text(outer_sel, &decls, &nested);
        (
            data.owner.clone(),
            data.owner.is_some().then(|| serialize_sheet_rules(data)),
        )
    };
    if let Some(css) = joined {
        sync_owner_style_element(vm, owner, &css)?;
    }
    Ok(())
}

/// Validate a top-level style rule selector and strip redundant `*::` prefixes.
pub(super) fn validate_and_canonicalize_style_rule(rule: &str) -> Result<String, ()> {
    let Some((sel_raw, rest)) = rule.split_once('{') else {
        return Ok(rule.to_owned());
    };
    let sel = sel_raw.trim();
    if sel.is_empty() || sel.starts_with('@') {
        return Ok(rule.to_owned());
    }
    crate::css::parse_selector_list_strict(sel).map_err(|_| ())?;
    let canon = canonicalize_universal_pseudo(sel);
    if canon == sel {
        return Ok(rule.to_owned());
    }
    Ok(format!("{canon} {{{rest}"))
}

fn canonicalize_universal_pseudo(sel: &str) -> String {
    let mut out = String::with_capacity(sel.len());
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut prev: Option<char> = None;
    for (i, ch) in sel.char_indices() {
        let drop_star = ch == '*'
            && !escaped
            && quote.is_none()
            && sel[i + 1..].starts_with("::")
            && is_compound_start(prev);
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if quote == Some(ch) {
            quote = None;
        } else if quote.is_none() && matches!(ch, '"' | '\'') {
            quote = Some(ch);
        }
        if !drop_star {
            out.push(ch);
        }
        prev = Some(ch);
    }
    out
}

fn is_compound_start(prev: Option<char>) -> bool {
    prev.is_none_or(|p| p.is_ascii_whitespace() || matches!(p, ',' | '>' | '+' | '~' | '('))
}

/// Top-level CSS rule ordering class for `CSSStyleSheet.insertRule`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RuleCascadeClass {
    Charset,
    LayerStatement,
    Import,
    Other,
}

fn starts_with_at_keyword(rule: &str, kw: &str) -> bool {
    let Some(rest) = rule.get(..kw.len()) else {
        return false;
    };
    if !rest.eq_ignore_ascii_case(kw) {
        return false;
    }
    rule.as_bytes()
        .get(kw.len())
        .is_none_or(|b| b.is_ascii_whitespace() || matches!(b, b';' | b'"' | b'\'' | b'('))
}

/// Classify a rule string into its top-level stylesheet ordering bucket.
pub(super) fn classify_rule_cascade(rule: &str) -> RuleCascadeClass {
    let s = rule.trim();
    if starts_with_at_keyword(s, "@charset") {
        RuleCascadeClass::Charset
    } else if starts_with_at_keyword(s, "@import") {
        RuleCascadeClass::Import
    } else if starts_with_at_keyword(s, "@layer") && !s.contains('{') {
        RuleCascadeClass::LayerStatement
    } else {
        RuleCascadeClass::Other
    }
}

/// Insert a nested rule or `CSSNestedDeclarations` block into a style/grouping rule.
pub(super) fn style_rule_insert_rule(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let raw_rule = arg_str(vm, args, 0).trim().to_owned();
    if !is_valid_nested_insert(&raw_rule) {
        return Err(throw_dom_exception(
            vm,
            "SyntaxError",
            "invalid nested CSS rule",
        ));
    }
    if raw_rule.starts_with('@') && !is_group_at_rule_selector(&raw_rule) {
        return Err(throw_dom_exception(
            vm,
            "HierarchyRequestError",
            "at-rule is not allowed inside a nested rule",
        ));
    }
    let normalized = if raw_rule.contains('{') {
        raw_rule
    } else {
        format_decl_list(&raw_rule)
    };
    let parsed_idx = args
        .get(1)
        .copied()
        .filter(|v| !v.is_undefined())
        .map(|v| vm.to_number(v));
    let Some(d) = read_ref_data(vm, this) else {
        return Err(throw_dom_exception(
            vm,
            "InvalidStateError",
            "invalid CSSStyleRule",
        ));
    };
    let (res, owner, joined) = {
        let Some(data) = vm.host_data_mut::<CssStyleSheetData>(d.sheet) else {
            return Err(throw_dom_exception(
                vm,
                "InvalidStateError",
                "invalid stylesheet",
            ));
        };
        let r = insert_nested_rule_in_data(data, d.rule_idx, d.nested_idx, normalized, parsed_idx);
        (
            r,
            data.owner.clone(),
            data.owner.is_some().then(|| serialize_sheet_rules(data)),
        )
    };
    let idx = res.map_err(|(n, m)| throw_dom_exception(vm, n, m))?;
    if let Some(css) = joined {
        sync_owner_style_element(vm, owner, &css)?;
    }
    Ok(js_num(idx as f64))
}

/// Delete a nested rule or inserted `CSSNestedDeclarations` block from a style/grouping rule.
pub(super) fn style_rule_delete_rule(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let n = vm.to_number(arg(args, 0));
    let Some(d) = read_ref_data(vm, this) else {
        return Err(throw_dom_exception(
            vm,
            "InvalidStateError",
            "invalid CSSStyleRule",
        ));
    };
    let (res, owner, joined) = {
        let Some(data) = vm.host_data_mut::<CssStyleSheetData>(d.sheet) else {
            return Err(throw_dom_exception(
                vm,
                "InvalidStateError",
                "invalid stylesheet",
            ));
        };
        let r = delete_nested_rule_in_data(data, d.rule_idx, d.nested_idx, n);
        (
            r,
            data.owner.clone(),
            data.owner.is_some().then(|| serialize_sheet_rules(data)),
        )
    };
    res.map_err(|(name, msg)| throw_dom_exception(vm, name, msg))?;
    if let Some(css) = joined {
        sync_owner_style_element(vm, owner, &css)?;
    }
    Ok(js_undef())
}

/// Canonicalize `@container` query text by lowercasing known functional keywords like `style(`.
pub(super) fn normalize_container_query_text(raw: &str) -> String {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    let mut out = String::with_capacity(trimmed.len());
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            out.push(b as char);
            escaped = false;
            i += 1;
            continue;
        }
        if let Some(q) = quote {
            if b == b'\\' {
                escaped = true;
            } else if b == q {
                quote = None;
            }
            out.push(b as char);
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            out.push(b as char);
            i += 1;
            continue;
        }
        if i + 6 <= bytes.len()
            && bytes[i..i + 5].eq_ignore_ascii_case(b"style")
            && bytes[i + 5] == b'('
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
        {
            out.push_str("style(");
            i += 6;
            continue;
        }
        out.push(b as char);
        i += 1;
    }
    out
}

/// Split a `@container` prelude into `(container_name, container_query, condition_text)`.
pub(super) fn split_container_condition(raw: &str) -> (String, String, String) {
    let cond = normalize_container_query_text(raw);
    let trimmed = cond.trim();
    if trimmed.is_empty() {
        return (String::new(), String::new(), String::new());
    }
    let bytes = trimmed.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'(' {
        i += 1;
    }
    let first = &trimmed[..i];
    let rest = trimmed[i..].trim_start();
    if i > 0
        && !rest.is_empty()
        && bytes.get(i).is_some_and(u8::is_ascii_whitespace)
        && !matches!(
            first.to_ascii_lowercase().as_str(),
            "not" | "and" | "or" | "none"
        )
    {
        let query = rest.to_string();
        let full = format!("{first} {query}");
        (first.to_string(), query, full)
    } else {
        (String::new(), trimmed.to_string(), trimmed.to_string())
    }
}

/// Read effective nested rule texts for `(rule_idx, nested_idx)`, including inserted bare declarations.
pub(super) fn read_rule_nested_items(
    data: &CssStyleSheetData,
    ri: usize,
    nested_idx: Option<usize>,
) -> Vec<String> {
    let Some(rule) = data.rules.get(ri) else {
        return Vec::new();
    };
    if nested_idx.is_none()
        && let Some(extra) = data.inserted_nested_decls.get(&ri)
    {
        let mut items = extra.clone();
        items.extend(read_effective_nested_list(rule, None));
        return items;
    }
    let adjusted = nested_idx.map(|ni| {
        let offset = data.inserted_nested_decls.get(&ri).map_or(0, Vec::len);
        ni.checked_sub(offset)
    });
    match adjusted {
        Some(Some(adj)) => read_effective_nested_list(rule, Some(adj)),
        Some(None) => Vec::new(),
        None => read_effective_nested_list(rule, None),
    }
}

/// Read serialized `cssText` for a rule or nested rule, including inserted bare declarations.
pub(super) fn read_rule_nested_css_text(
    data: &CssStyleSheetData,
    ri: usize,
    nested_idx: Option<usize>,
    sub_nested_idx: Option<usize>,
) -> String {
    let Some(rule) = data.rules.get(ri) else {
        return String::new();
    };
    if let Some(ni) = nested_idx
        && let Some(extra) = data.inserted_nested_decls.get(&ri)
    {
        if ni < extra.len() {
            return format_nested_item_ctx(&extra[ni], true, false);
        }
        return css_text_for_rule(rule, Some(ni - extra.len()), sub_nested_idx);
    }
    css_text_for_rule(rule, nested_idx, sub_nested_idx)
}

/// Read declaration text for a rule or nested rule, including inserted bare declarations.
pub(super) fn read_rule_nested_decls(
    data: &CssStyleSheetData,
    ri: usize,
    kf_idx: Option<usize>,
    nested_idx: Option<usize>,
    sub_nested_idx: Option<usize>,
) -> String {
    let Some(rule) = data.rules.get(ri) else {
        return String::new();
    };
    if let Some(ni) = nested_idx
        && let Some(extra) = data.inserted_nested_decls.get(&ri)
    {
        if ni < extra.len() {
            return extra[ni].trim().to_owned();
        }
        return read_decls_from_rule(rule, kf_idx, Some(ni - extra.len()), sub_nested_idx);
    }
    read_decls_from_rule(rule, kf_idx, nested_idx, sub_nested_idx)
}

/// Insert a normalized nested rule or `CSSNestedDeclarations` block into `data`.
pub(super) fn insert_nested_rule_in_data(
    data: &mut CssStyleSheetData,
    rule_idx: Option<usize>,
    nested_idx: Option<usize>,
    normalized: String,
    parsed_idx: Option<f64>,
) -> Result<usize, (&'static str, &'static str)> {
    let Some(ri) = rule_idx else {
        return Err(("InvalidStateError", "invalid CSSStyleRule"));
    };
    let Some(rule) = data.rules.get_mut(ri) else {
        return Err(("InvalidStateError", "rule not found"));
    };
    let Some((p, body, _)) = split_rule_block(rule) else {
        return Err(("SyntaxError", "malformed rule block"));
    };
    let sel = p.trim_end_matches('{').trim();
    let is_group = is_group_at_rule_selector(sel);
    let (decls, mut nested) = split_body_ordered(body, is_group);

    if let Some(ni) = nested_idx {
        let offset = data.inserted_nested_decls.get(&ri).map_or(0, Vec::len);
        let Some(adj) = ni.checked_sub(offset) else {
            return Err(("InvalidStateError", "nested rule not found"));
        };
        let Some(sub) = nested.get_mut(adj) else {
            return Err(("InvalidStateError", "nested rule not found"));
        };
        let Some((sp, sbody, _)) = split_rule_block(sub) else {
            return Err(("SyntaxError", "malformed nested rule block"));
        };
        let ssel = sp.trim_end_matches('{').trim();
        let (sdecls, mut snested) = split_body_ordered(sbody, is_group_at_rule_selector(ssel));
        let idx = resolve_insert_index(parsed_idx, snested.len())?;
        snested.insert(idx, normalized);
        *sub = format_rule_css_text(ssel, &sdecls, &snested);
        *rule = format_rule_css_text(sel, &decls, &nested);
        return Ok(idx);
    }

    let extra_len = data.inserted_nested_decls.get(&ri).map_or(0, Vec::len);
    let total_len = extra_len + nested.len();
    let idx = resolve_insert_index(parsed_idx, total_len)?;
    if !is_group && !normalized.contains('{') && idx <= extra_len {
        data.inserted_nested_decls
            .entry(ri)
            .or_default()
            .insert(idx, normalized);
        return Ok(idx);
    }
    let body_idx = idx.saturating_sub(extra_len);
    nested.insert(body_idx, normalized);
    *rule = format_rule_css_text(sel, &decls, &nested);
    Ok(idx)
}

/// Delete a nested rule or inserted `CSSNestedDeclarations` block from `data`.
pub(super) fn delete_nested_rule_in_data(
    data: &mut CssStyleSheetData,
    rule_idx: Option<usize>,
    nested_idx: Option<usize>,
    n: f64,
) -> Result<(), (&'static str, &'static str)> {
    let Some(ri) = rule_idx else {
        return Err(("InvalidStateError", "invalid CSSStyleRule"));
    };
    let Some(rule) = data.rules.get_mut(ri) else {
        return Err(("InvalidStateError", "rule not found"));
    };
    let Some((p, body, _)) = split_rule_block(rule) else {
        return Err(("SyntaxError", "malformed rule block"));
    };
    let sel = p.trim_end_matches('{').trim();
    let (decls, mut nested) = split_body_ordered(body, is_group_at_rule_selector(sel));

    if let Some(ni) = nested_idx {
        let offset = data.inserted_nested_decls.get(&ri).map_or(0, Vec::len);
        let Some(adj) = ni.checked_sub(offset) else {
            return Err(("InvalidStateError", "nested rule not found"));
        };
        let Some(sub) = nested.get_mut(adj) else {
            return Err(("InvalidStateError", "nested rule not found"));
        };
        let Some((sp, sbody, _)) = split_rule_block(sub) else {
            return Err(("SyntaxError", "malformed nested rule block"));
        };
        let ssel = sp.trim_end_matches('{').trim();
        let (sdecls, mut snested) = split_body_ordered(sbody, is_group_at_rule_selector(ssel));
        let idx = resolve_delete_index(n, snested.len())?;
        snested.remove(idx);
        *sub = format_rule_css_text(ssel, &sdecls, &snested);
        *rule = format_rule_css_text(sel, &decls, &nested);
        return Ok(());
    }

    let extra_len = data.inserted_nested_decls.get(&ri).map_or(0, Vec::len);
    let idx = resolve_delete_index(n, extra_len + nested.len())?;
    if idx < extra_len
        && let Some(extra) = data.inserted_nested_decls.get_mut(&ri)
    {
        extra.remove(idx);
        if extra.is_empty() {
            data.inserted_nested_decls.remove(&ri);
        }
        return Ok(());
    }
    nested.remove(idx - extra_len);
    *rule = format_rule_css_text(sel, &decls, &nested);
    Ok(())
}

fn resolve_insert_index(
    parsed_idx: Option<f64>,
    len: usize,
) -> Result<usize, (&'static str, &'static str)> {
    match parsed_idx {
        Some(n) if n.is_finite() && n >= 0.0 && n.trunc() as usize <= len => Ok(n.trunc() as usize),
        Some(_) => Err(("IndexSizeError", "rule index out of range")),
        None => Ok(0),
    }
}

fn resolve_delete_index(n: f64, len: usize) -> Result<usize, (&'static str, &'static str)> {
    if !n.is_finite() || n < 0.0 || n.trunc() as usize >= len {
        return Err(("IndexSizeError", "rule index out of range"));
    }
    Ok(n.trunc() as usize)
}

/// Normalize spacing before a trailing `!important` annotation in a declaration value.
pub(super) fn normalize_decl_value(val: &str) -> String {
    let t = val.trim();
    const IMP: &str = "!important";
    if let Some(head) = t.len().checked_sub(IMP.len()).and_then(|i| {
        t.get(i..)
            .filter(|s| s.eq_ignore_ascii_case(IMP))
            .map(|_| t[..i].trim_end())
    }) && !head.is_empty()
    {
        return format!("{head} !important");
    }
    t.to_owned()
}

pub(super) fn is_font_face_width_keyword(tok: &str) -> bool {
    matches!(
        tok.to_ascii_lowercase().as_str(),
        "auto"
            | "normal"
            | "ultra-condensed"
            | "extra-condensed"
            | "condensed"
            | "semi-condensed"
            | "semi-expanded"
            | "expanded"
            | "extra-expanded"
            | "ultra-expanded"
    )
}

/// Strip leading CSS whitespace, `<CDO-token>` (`<!--`), and `<CDC-token>` (`-->`).
pub(super) fn strip_leading_cdo_cdc(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix("-->") {
            s = rest;
        } else if let Some(rest) = s.strip_prefix("<!--") {
            s = rest;
        } else {
            return s;
        }
    }
}

/// Return `true` when `raw` starts with a custom property declaration (`--<ident>:`).
pub(super) fn is_custom_prop_decl_text(raw: &str) -> bool {
    let s = strip_leading_comments(raw).trim_start();
    let Some(rest) = s.strip_prefix("--") else {
        return false;
    };
    let Some(colon_idx) = rest.find(':') else {
        return false;
    };
    let name = &rest[..colon_idx];
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Return `true` when a top-level qualified rule looks like a custom property declaration.
pub(super) fn is_ambiguous_custom_prop_rule(raw: &str) -> bool {
    raw.contains('{') && is_custom_prop_decl_text(raw)
}

/// Split a rule block body into `(item_text, is_custom_prop_decl)` entries.
///
/// Inside style rules (`!is_group_rule`), a `--<ident>:` sequence encountered before `{` is
/// consumed through the next top-level `;` or end-of-block instead of splitting at `{}`.
pub(super) fn split_style_body_items(body: &str, is_group_rule: bool) -> Vec<(String, bool)> {
    if is_group_rule {
        return split_top_level_rules(body)
            .into_iter()
            .map(|p| (p, false))
            .collect();
    }
    let mut out = Vec::new();
    let (mut start, mut depth, mut quote, mut escaped) = (0usize, 0usize, None, false);
    let mut chars = body.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if step_css_quote(&mut quote, &mut escaped, ch) {
            continue;
        }
        match ch {
            '{' if depth == 0 && is_custom_prop_decl_text(&body[start..idx]) => {
                let mut end = body.len();
                for (si, sch) in chars.by_ref() {
                    if step_css_quote(&mut quote, &mut escaped, sch) {
                        continue;
                    }
                    if sch == ';' {
                        end = si;
                        break;
                    }
                }
                let s = body[start..end].trim();
                if !s.is_empty() {
                    out.push((s.to_owned(), true));
                }
                start = end.saturating_add(1).min(body.len());
            }
            '{' => depth = depth.saturating_add(1),
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let s = body[start..=idx].trim();
                    if !s.is_empty() {
                        out.push((s.to_owned(), false));
                    }
                    start = idx + 1;
                }
            }
            ';' if depth == 0 => {
                let s = body[start..=idx].trim();
                if !s.is_empty() {
                    out.push((s.to_owned(), false));
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start < body.len() {
        let s = body[start..].trim();
        if !s.is_empty() {
            out.push((s.to_owned(), false));
        }
    }
    out
}

pub(super) fn is_non_neg_pct(tok: &str) -> bool {
    tok.strip_suffix('%')
        .and_then(|n| n.trim().parse::<f64>().ok())
        .is_some_and(|v| v.is_finite() && v >= 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_style_function_case_in_container_query() {
        assert_eq!(
            normalize_container_query_text("STYLE(--foo: bar)"),
            "style(--foo: bar)"
        );
        assert_eq!(
            normalize_container_query_text(r#"STYLE(--x: "STYLE(a)")"#),
            r#"style(--x: "STYLE(a)")"#
        );
    }

    #[test]
    fn inserted_nested_declarations_round_trip_on_empty_style_rule() {
        let mut data = CssStyleSheetData::default();
        data.rules = vec![".a {}".to_owned()];
        let idx = insert_nested_rule_in_data(
            &mut data,
            Some(0),
            None,
            "width: 100px; height: 200px;".to_owned(),
            None,
        )
        .expect("insert");
        assert_eq!(idx, 0);
        assert_eq!(
            read_rule_nested_items(&data, 0, None),
            vec!["width: 100px; height: 200px;"]
        );
        assert_eq!(
            read_rule_nested_css_text(&data, 0, Some(0), None),
            "width: 100px; height: 200px;"
        );
        assert_eq!(
            read_rule_nested_decls(&data, 0, None, Some(0), None),
            "width: 100px; height: 200px;"
        );
        delete_nested_rule_in_data(&mut data, Some(0), None, 0.0).expect("delete");
        assert!(read_rule_nested_items(&data, 0, None).is_empty());
    }

    #[test]
    fn serialize_sheet_rules_includes_inserted_nested_decls_after_direct_decls() {
        let mut data = CssStyleSheetData::default();
        data.rules = vec!["div { z-index: 1; & { z-index: 2; } }".to_owned()];
        insert_nested_rule_in_data(
            &mut data,
            Some(0),
            None,
            "z-index: 3;".to_owned(),
            Some(0.0),
        )
        .expect("insert");
        assert_eq!(
            serialize_sheet_rules(&data),
            "div {\n  z-index: 1;\n  z-index: 3;\n  & { z-index: 2; }\n}"
        );
    }

    #[test]
    fn rewrite_rule_block_decls_preserves_nested_rules() {
        let updated = rewrite_rule_block_decls(
            "div { color: red; & .child { background: blue; } }",
            "color: green;",
        );
        assert_eq!(
            updated,
            "div {\n  color: green;\n  & .child { background: blue; }\n}"
        );
    }

    #[test]
    fn strips_leading_cdo_and_cdc_tokens() {
        assert_eq!(
            strip_leading_cdo_cdc("-->\n\n--foo { color: blue; }"),
            "--foo { color: blue; }"
        );
        assert_eq!(strip_leading_cdo_cdc("<!-- --> .a { }"), ".a { }");
        assert_eq!(strip_leading_cdo_cdc("-->"), "");
    }

    #[test]
    fn detects_ambiguous_custom_prop_rules_and_splits_nested_body() {
        assert!(is_ambiguous_custom_prop_rule("--x:hover { }"));
        assert!(is_ambiguous_custom_prop_rule("--x:hover { ] }"));
        assert!(!is_ambiguous_custom_prop_rule(".a { }"));
        assert!(!is_ambiguous_custom_prop_rule("--x: 1;"));
        let items = split_style_body_items(".a { }\n    --x:hover { }\n    .b { }", false);
        assert_eq!(
            items,
            vec![
                (".a { }".to_owned(), false),
                ("--x:hover { }\n    .b { }".to_owned(), true),
            ]
        );
    }
}
