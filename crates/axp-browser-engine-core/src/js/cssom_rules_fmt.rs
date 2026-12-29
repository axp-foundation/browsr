//! Rule block splitting, nested rule formatting, and declaration helpers for CSSOM rules.

use crate::css::{
    is_supported_property, is_valid_custom_property_name, parse_an_plus_b,
    parse_selector_list_strict, validate_property_value,
};

use super::cssom_nested_helpers::{
    is_font_face_width_keyword, is_non_neg_pct, normalize_decl_value,
};
use super::cssom_sheet::{normalize_escaped_eof, split_top_level_rules, step_css_quote};

/// Validate and canonically serialize `:nth-child(...)` / `:nth-of-type(...)` /
/// `:nth-last-child(...)` / `:nth-last-of-type(...)` `An+B` expressions in a selector.
pub(super) fn normalize_nth_selectors(selector: &str) -> Option<String> {
    parse_selector_list_strict(selector).ok()?;
    const NTH_FNS: [&str; 4] = [
        ":nth-last-of-type(",
        ":nth-last-child(",
        ":nth-of-type(",
        ":nth-child(",
    ];
    let mut out = String::with_capacity(selector.len());
    let mut rest = selector;
    while !rest.is_empty() {
        let mut found: Option<(usize, usize)> = None;
        let lower = rest.to_ascii_lowercase();
        for f in NTH_FNS {
            if let Some(pos) = lower.find(f)
                && found.is_none_or(|(best, _)| pos < best)
            {
                found = Some((pos, f.len()));
            }
        }
        let Some((pos, prefix_len)) = found else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..pos + prefix_len]);
        let after = &rest[pos + prefix_len..];
        let close = after.find(')')?;
        let arg = after[..close].trim();
        let (anb_part, of_part) = split_nth_of_clause(arg);
        let parsed = parse_an_plus_b(anb_part)?;
        out.push_str(&parsed.to_css_string());
        if let Some(of_sel) = of_part {
            out.push_str(" of ");
            out.push_str(of_sel.trim());
        }
        out.push(')');
        rest = &after[close + 1..];
    }
    Some(out)
}

fn split_nth_of_clause(arg: &str) -> (&str, Option<&str>) {
    let lower = arg.to_ascii_lowercase();
    if let Some(idx) = lower.find(" of ") {
        (&arg[..idx], Some(&arg[idx + 4..]))
    } else {
        (arg, None)
    }
}

pub(super) fn extract_selector_text(rule: &str) -> &str {
    rule.split_once('{').map_or("", |(sel, _)| sel.trim())
}

pub(super) fn parse_array_index(key: &str) -> Option<usize> {
    (!key.is_empty()
        && key.bytes().all(|b| b.is_ascii_digit())
        && (key.len() == 1 || !key.starts_with('0')))
    .then(|| key.parse().ok())
    .flatten()
}

#[allow(dead_code)]
pub(super) fn parse_keyframes_rule(rule: &str) -> Option<(String, &str)> {
    let rest = rule.trim().strip_prefix('@')?;
    let kw_len = rest
        .bytes()
        .position(|b| b.is_ascii_whitespace() || matches!(b, b'{' | b'"' | b'\''))?;
    let kw = &rest[..kw_len];
    if !kw.eq_ignore_ascii_case("keyframes") && !kw.eq_ignore_ascii_case("-webkit-keyframes") {
        return None;
    }
    let (prelude, body_plus) = rest[kw_len..].split_once('{')?;
    let body = body_plus.rsplit_once('}')?.0;
    let raw = prelude.trim();
    let name = raw
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(raw);
    Some((name.to_owned(), body))
}

pub(super) fn split_rule_block(rule: &str) -> Option<(&str, &str, &str)> {
    let open = rule.find('{')?;
    let mut depth = 1usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (rel_idx, ch) in rule[open + 1..].char_indices() {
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
            '{' => depth = depth.saturating_add(1),
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let close = open + 1 + rel_idx;
                    return Some((&rule[..=open], &rule[open + 1..close], &rule[close..]));
                }
            }
            _ => {}
        }
    }
    Some((&rule[..=open], &rule[open + 1..], ""))
}

pub(super) fn decl_entries(decls: &str) -> impl DoubleEndedIterator<Item = (&str, &str)> {
    decls.split(';').filter_map(|p| {
        let (k, v) = p.trim().split_once(':')?;
        let (k, v) = (k.trim(), v.trim());
        (!k.is_empty() && !v.is_empty()).then_some((k, v))
    })
}

pub(super) fn key_eq(a: &str, b: &str) -> bool {
    if b.starts_with("--") {
        a == b
    } else {
        a.eq_ignore_ascii_case(b)
    }
}

pub(super) fn get_decl(decls: &str, name: &str) -> String {
    let key = name.trim();
    decl_entries(decls)
        .rev()
        .find(|(k, _)| key_eq(k, key))
        .map_or_else(String::new, |(_, v)| {
            let val = super::cssom_rule_style::strip_important(v).0;
            normalize_escaped_eof(val).into_owned()
        })
}

pub(super) fn get_decl_priority(decls: &str, name: &str) -> &'static str {
    let key = name.trim();
    decl_entries(decls)
        .rev()
        .find(|(k, _)| key_eq(k, key))
        .filter(|(_, v)| super::cssom_rule_style::strip_important(v).1)
        .map_or("", |_| "important")
}

pub(super) fn set_decl(decls: &str, name: &str, value: &str, important: bool) -> Option<String> {
    let (key, val) = (name.trim(), value.trim());
    let ok = if val.is_empty() {
        is_supported_property(key) || is_valid_custom_property_name(key)
    } else {
        validate_property_value(key, val)
    };
    if !ok {
        return None;
    }
    let mut parts: Vec<String> = decl_entries(decls)
        .filter(|(k, _)| !key_eq(k, key))
        .map(|(k, v)| format!("{k}: {v}"))
        .collect();
    if !val.is_empty() {
        let k = if key.starts_with("--") {
            key.to_owned()
        } else {
            key.to_ascii_lowercase()
        };
        let suffix = if important { " !important" } else { "" };
        parts.push(format!("{k}: {val}{suffix}"));
    }
    Some(parts.join("; "))
}

pub(super) fn format_decl_list(raw: &str) -> String {
    decl_entries(raw)
        .map(|(k, v)| format!("{k}: {};", normalize_decl_value(v)))
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn split_body_parts(body: &str) -> (Vec<String>, Vec<String>) {
    let mut decls = Vec::new();
    let mut nested = Vec::new();
    for part in split_top_level_rules(body) {
        if part.contains('{') {
            nested.push(part);
        } else {
            let trimmed = part.trim_end_matches(';').trim();
            if !trimmed.is_empty() && trimmed.contains(':') {
                decls.push(format!("{trimmed};"));
            }
        }
    }
    (decls, nested)
}

pub(super) fn split_body_ordered(body: &str, is_group_rule: bool) -> (Vec<String>, Vec<String>) {
    let mut decls = Vec::new();
    let mut nested = Vec::new();
    let mut pending = Vec::new();
    let mut seen_rule = is_group_rule;
    for part in split_top_level_rules(body) {
        if part.contains('{') {
            if !pending.is_empty() {
                if seen_rule {
                    nested.push(format_decl_list(&pending.join(" ")));
                } else {
                    decls.append(&mut pending);
                }
                pending.clear();
            }
            seen_rule = true;
            nested.push(part);
        } else {
            let trimmed = part.trim_end_matches(';').trim();
            if !trimmed.is_empty() && trimmed.contains(':') {
                pending.push(format!("{trimmed};"));
            }
        }
    }
    if !pending.is_empty() {
        if seen_rule {
            let formatted = format_decl_list(&pending.join(" "));
            if !formatted.is_empty() {
                nested.push(formatted);
            }
        } else {
            decls.extend(pending);
        }
    }
    (decls, nested)
}

pub(super) fn is_group_at_rule_selector(selector: &str) -> bool {
    let Some(rest) = selector.trim_start().strip_prefix('@') else {
        return false;
    };
    let kw = rest
        .split(|c: char| c.is_ascii_whitespace() || c == '(')
        .next()
        .unwrap_or_default();
    kw.eq_ignore_ascii_case("media")
        || kw.eq_ignore_ascii_case("supports")
        || kw.eq_ignore_ascii_case("container")
        || kw.eq_ignore_ascii_case("scope")
        || kw.eq_ignore_ascii_case("layer")
        || kw.eq_ignore_ascii_case("starting-style")
        || kw.eq_ignore_ascii_case("document")
}

pub(super) fn is_media_selector(sel: &str) -> bool {
    let lower = sel.trim().to_ascii_lowercase();
    lower == "@media"
        || (lower.starts_with("@media")
            && sel
                .trim()
                .as_bytes()
                .get(6)
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'('))
}

pub(super) fn media_condition_from_selector(sel: &str) -> String {
    let t = sel.trim();
    t.get(6..).map_or_else(String::new, |s| s.trim().to_owned())
}

pub(super) fn format_rule_css_text(selector: &str, decls: &[String], nested: &[String]) -> String {
    let is_group = is_group_at_rule_selector(selector);
    if nested.is_empty() {
        if decls.is_empty() {
            return if is_group {
                format!("{selector} {{\n}}")
            } else {
                format!("{selector} {{ }}")
            };
        }
        if is_group {
            return format!("{selector} {{\n  {}\n}}", decls.join(" "));
        }
        return format!("{selector} {{ {} }}", decls.join(" "));
    }
    let mut lines = Vec::with_capacity(decls.len() + nested.len() + 2);
    lines.push(format!("{selector} {{"));
    if is_group {
        if !decls.is_empty() {
            lines.push(format!("  {}", decls.join(" ")));
        }
    } else {
        for d in decls {
            lines.push(format!("  {d}"));
        }
    }
    for n in nested {
        lines.push(format!("  {}", format_nested_block(n)));
    }
    lines.push("}".to_owned());
    lines.join("\n")
}

pub(super) fn format_nested_block(css: &str) -> String {
    format_nested_item_ctx(css, false, false)
}

pub(super) fn format_nested_item_ctx(
    css: &str,
    inside_style_rule: bool,
    inside_scope: bool,
) -> String {
    let Some((prelude, body, _)) = split_rule_block(css) else {
        return format_decl_list(css);
    };
    let raw_sel = prelude.trim_end_matches('{').trim();
    let is_at = raw_sel.starts_with('@');
    let sel = if !is_at && inside_style_rule && !inside_scope {
        crate::css::canonicalize_nested_selector(raw_sel)
    } else {
        raw_sel.to_owned()
    };
    let (decls, nested) = split_body_parts(body);
    let formatted_decls: Vec<String> = decls
        .iter()
        .map(|d| {
            let f = format_decl_list(d);
            if f.is_empty() { d.clone() } else { f }
        })
        .collect();
    format_rule_css_text(&sel, &formatted_decls, &nested)
}

pub(super) fn strip_nested_blocks(input: &str) -> String {
    let mut out = String::new();
    let (mut depth, mut seg_start, mut quote, mut escaped) = (0usize, 0usize, None, false);
    for (idx, ch) in input.char_indices() {
        if step_css_quote(&mut quote, &mut escaped, ch) {
            continue;
        }
        match ch {
            '{' => {
                if depth == 0 {
                    let head = &input[seg_start..idx];
                    if let Some(semi) = head.rfind(';') {
                        out.push_str(&head[..=semi]);
                    }
                }
                depth = depth.saturating_add(1);
            }
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    seg_start = idx + 1;
                }
            }
            _ => {}
        }
    }
    if depth == 0 && seg_start < input.len() {
        out.push_str(&input[seg_start..]);
    }
    out.trim().to_owned()
}

pub(super) fn is_valid_nested_insert(rule: &str) -> bool {
    let trimmed = rule.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Some((prelude, _)) = trimmed.split_once('{') {
        let sel = prelude.trim();
        if sel.is_empty() || !trimmed.ends_with('}') {
            return false;
        }
        return !sel.starts_with('%');
    }
    decl_entries(trimmed).any(|(k, v)| validate_property_value(k, v))
}

pub(super) fn css_text_for_rule(
    rule: &str,
    nested_idx: Option<usize>,
    sub_nested_idx: Option<usize>,
) -> String {
    let Some(ni) = nested_idx else {
        return format_nested_block(rule);
    };
    let Some((prelude, body, _)) = split_rule_block(rule) else {
        return String::new();
    };
    let outer_sel = prelude.trim_end_matches('{').trim();
    let outer_is_style = !outer_sel.is_empty() && !outer_sel.starts_with('@');
    let outer_is_scope = is_scope_selector(outer_sel);
    let (_, nested) = split_body_ordered(body, is_group_at_rule_selector(outer_sel));
    let Some(sub) = nested.get(ni) else {
        return String::new();
    };
    let Some(si) = sub_nested_idx else {
        return format_nested_item_ctx(sub, outer_is_style, outer_is_scope);
    };
    let Some((sp, sbody, _)) = split_rule_block(sub) else {
        return String::new();
    };
    let sub_sel = sp.trim_end_matches('{').trim();
    let sub_is_scope = is_scope_selector(sub_sel);
    let (_, snested) = split_body_ordered(sbody, is_group_at_rule_selector(sub_sel));
    snested.get(si).map_or_else(String::new, |leaf| {
        format_nested_item_ctx(leaf, outer_is_style && !sub_is_scope, sub_is_scope)
    })
}

pub(super) fn selector_for_rule(
    rule: &str,
    nested_idx: Option<usize>,
    sub_nested_idx: Option<usize>,
) -> String {
    let Some(ni) = nested_idx else {
        return extract_selector_text(rule).to_owned();
    };
    let outer_sel = extract_selector_text(rule);
    let outer_is_style = !outer_sel.is_empty() && !outer_sel.starts_with('@');
    let outer_is_scope = is_scope_selector(outer_sel);
    let list = read_nested_list_at(rule, None);
    let Some(sub) = list.get(ni) else {
        return String::new();
    };
    let Some(si) = sub_nested_idx else {
        let raw = extract_selector_text(sub);
        if outer_is_style && !outer_is_scope && !raw.starts_with('@') {
            return crate::css::canonicalize_nested_selector(raw);
        }
        return raw.to_owned();
    };
    let sub_sel = extract_selector_text(sub);
    let sub_is_scope = is_scope_selector(sub_sel);
    read_nested_list_at(sub, None)
        .get(si)
        .map_or_else(String::new, |leaf| {
            let raw = extract_selector_text(leaf);
            if outer_is_style && !sub_is_scope && !raw.starts_with('@') {
                crate::css::canonicalize_nested_selector(raw)
            } else {
                raw.to_owned()
            }
        })
}

/// Return `true` when `name` is `@font-face` `font-stretch` or its alias `font-width`.
pub(super) fn is_font_face_width_desc(name: &str) -> bool {
    let k = name.trim();
    k.eq_ignore_ascii_case("font-stretch") || k.eq_ignore_ascii_case("font-width")
}

/// Validate a `@font-face` `font-stretch` / `font-width` descriptor value.
pub(super) fn is_valid_font_face_width(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.contains(',') {
        return false;
    }
    let toks: Vec<&str> = trimmed.split_ascii_whitespace().collect();
    match toks.as_slice() {
        [single] => is_font_face_width_keyword(single) || is_non_neg_pct(single),
        [a, b] => is_non_neg_pct(a) && is_non_neg_pct(b),
        _ => false,
    }
}

/// Read the effective `@font-face` `font-stretch` / `font-width` descriptor value.
pub(super) fn read_font_face_width_decl(decls: &str) -> String {
    decl_entries(decls)
        .rev()
        .find(|(k, v)| is_font_face_width_desc(k) && is_valid_font_face_width(v))
        .map_or_else(String::new, |(_, v)| v.to_owned())
}

/// Write or remove a `@font-face` `font-stretch` / `font-width` descriptor.
pub(super) fn set_font_face_width_decl(decls: &str, value: &str) -> Option<String> {
    let val = value.trim();
    if !val.is_empty() && !is_valid_font_face_width(val) {
        return None;
    }
    let mut parts: Vec<String> = decl_entries(decls)
        .filter(|(k, _)| !is_font_face_width_desc(k))
        .map(|(k, v)| format!("{k}: {v}"))
        .collect();
    if !val.is_empty() {
        parts.push(format!("font-stretch: {val}"));
    }
    Some(parts.join("; "))
}

pub(super) fn serialize_font_feature_settings(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("normal") {
        return Some("normal".to_owned());
    }
    let mut out = Vec::new();
    for part in trimmed.split(',') {
        let seg = part.trim();
        let first = seg.as_bytes().first().copied()?;
        if first != b'"' && first != b'\'' {
            return None;
        }
        let close = seg[1..].find(first as char)? + 1;
        let tag = &seg[1..close];
        if tag.len() != 4 || !tag.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
            return None;
        }
        let rest = seg[close + 1..].trim();
        if rest.is_empty() || rest.eq_ignore_ascii_case("on") {
            out.push(format!("\"{tag}\""));
        } else if rest.eq_ignore_ascii_case("off") {
            out.push(format!("\"{tag}\" 0"));
        } else if let Ok(n) = rest.parse::<u32>() {
            out.push(if n == 1 {
                format!("\"{tag}\"")
            } else {
                format!("\"{tag}\" {n}")
            });
        } else {
            return None;
        }
    }
    (!out.is_empty()).then(|| out.join(", "))
}

fn rule_at(
    vm: &mut ecmar::Vm,
    sheet: ecmar::Handle,
    idx: usize,
    missing: ecmar::JsValue,
) -> ecmar::EcmaResult<ecmar::JsValue> {
    let (cached, text) = {
        let Some(d) = vm.host_data::<super::cssom_sheet::CssStyleSheetData>(sheet) else {
            return Ok(missing);
        };
        let c = d.rule_objects.get(idx).copied().flatten();
        let t = d.rules.get(idx).cloned();
        (c, t)
    };
    if let Some(h) = cached {
        return Ok(ecmar::JsValue::from_handle(h));
    }
    let Some(t) = text else {
        return Ok(missing);
    };
    let h = super::cssom_rules::build_css_rule_obj(vm, sheet, idx, &t)?;
    if let Some(d) = vm.host_data_mut::<super::cssom_sheet::CssStyleSheetData>(sheet) {
        if d.rule_objects.len() < d.rules.len() {
            d.rule_objects.resize(d.rules.len(), None);
        }
        if let Some(slot) = d.rule_objects.get_mut(idx) {
            *slot = Some(h);
        }
    }
    Ok(ecmar::JsValue::from_handle(h))
}

/// Build a live `CSSRuleList` proxy backed by `sheet`.
pub(super) fn build_css_rule_list_proxy(
    vm: &mut ecmar::Vm,
    sheet: ecmar::Handle,
) -> ecmar::EcmaResult<ecmar::Handle> {
    use super::cssom_rules::{SheetRefData, read_ref_data, wrap_proxy};
    use super::cssom_sheet::CssStyleSheetData;
    use crate::js::ecmar_rt::{
        alloc_array, arg, define_method, define_symbol_iterator, install_host_data_object, js_null,
        js_undef,
    };
    use crate::js::idl_core_ctors::core_iface_proto;

    let proto = core_iface_proto(vm, "CSSRuleList").or_else(|| vm.object_proto());
    let data = SheetRefData {
        sheet,
        rule_idx: None,
        kf_idx: None,
        nested_idx: None,
        sub_nested_idx: None,
        is_font_face: false,
    };
    let target = install_host_data_object(vm, proto, data)?;
    define_method(
        vm,
        target,
        "item",
        Box::new(|vm, this, args| {
            let Some(d) = read_ref_data(vm, this) else {
                return Ok(js_null());
            };
            let n = vm.to_number(arg(args, 0));
            if !n.is_finite() || n < 0.0 {
                return Ok(js_null());
            }
            rule_at(vm, d.sheet, n.trunc() as usize, js_null())
        }),
    )?;
    define_symbol_iterator(
        vm,
        target,
        Box::new(|vm, this, _args| {
            let Some(d) = read_ref_data(vm, this) else {
                return Ok(js_undef());
            };
            let len = vm
                .host_data::<CssStyleSheetData>(d.sheet)
                .map_or(0, |s| s.rules.len());
            let mut vals = Vec::with_capacity(len);
            for i in 0..len {
                vals.push(rule_at(vm, d.sheet, i, js_undef())?);
            }
            let arr = alloc_array(vm, vals)?;
            if let Ok(iter_fn) = vm.get_property(ecmar::JsValue::from_handle(arr), "values") {
                return vm.call_value(iter_fn, ecmar::JsValue::from_handle(arr), &[]);
            }
            Ok(ecmar::JsValue::from_handle(arr))
        }),
    )?;
    wrap_proxy(vm, target, rule_list_proxy_get, None)
}

fn rule_list_proxy_get(
    vm: &mut ecmar::Vm,
    _this: ecmar::JsValue,
    args: &[ecmar::JsValue],
) -> ecmar::EcmaResult<ecmar::JsValue> {
    use super::cssom_rules::read_ref_data;
    use super::cssom_sheet::CssStyleSheetData;
    use crate::js::ecmar_rt::{
        arg, arg_str, get_prop, get_property_with_receiver, js_num, js_undef,
    };

    let target = arg(args, 0);
    let Some(tobj) = target.as_handle() else {
        return Ok(js_undef());
    };
    if let Some(h) = arg(args, 1).as_handle()
        && h.kind() == ecmar::HeapKind::Symbol
        && let Some(sym) = vm.heap.symbol(h)
    {
        let receiver = args.get(2).copied().unwrap_or(target);
        return get_property_with_receiver(
            vm,
            tobj,
            &format!("\u{0001}__sym_{}", sym.id),
            receiver,
        );
    }
    let Some(d) = read_ref_data(vm, target) else {
        return Ok(js_undef());
    };
    let prop = arg_str(vm, args, 1);
    if prop == "length" {
        let len = vm
            .host_data::<CssStyleSheetData>(d.sheet)
            .map_or(0, |s| s.rules.len());
        return Ok(js_num(len as f64));
    }
    if let Some(idx) = parse_array_index(&prop) {
        return rule_at(vm, d.sheet, idx, js_undef());
    }
    get_prop(vm, tobj, &prop)
}

pub(super) fn read_prop_val_fmt(is_font_face: bool, decls: &str, name: &str) -> String {
    if is_font_face && is_font_face_width_desc(name) {
        return read_font_face_width_decl(decls);
    }
    let raw = get_decl(decls, name);
    if is_font_face && name.trim().eq_ignore_ascii_case("font-feature-settings") && !raw.is_empty()
    {
        return serialize_font_feature_settings(&raw).unwrap_or_default();
    }
    raw
}

pub(super) fn write_prop_val_fmt(
    is_font_face: bool,
    decls: &str,
    name: &str,
    value: &str,
    important: bool,
) -> Option<String> {
    if is_font_face && is_font_face_width_desc(name) {
        return set_font_face_width_decl(decls, value);
    }
    if is_font_face && name.trim().eq_ignore_ascii_case("font-feature-settings") {
        let ser = if value.trim().is_empty() {
            String::new()
        } else {
            serialize_font_feature_settings(value)?
        };
        return set_decl(decls, name, &ser, important);
    }
    set_decl(decls, name, value, important)
}

pub(super) fn is_scope_selector(sel: &str) -> bool {
    let lower = sel.to_ascii_lowercase();
    lower == "@scope"
        || (lower.starts_with("@scope")
            && sel
                .as_bytes()
                .get(6)
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'('))
}

pub(super) fn read_nested_list_at(rule: &str, nested_idx: Option<usize>) -> Vec<String> {
    let Some((prelude, body, _)) = split_rule_block(rule) else {
        return Vec::new();
    };
    let sel = prelude.trim_end_matches('{').trim();
    let is_style = !sel.is_empty() && !sel.starts_with('@');
    let (_, mut nested) = split_body_ordered(body, is_group_at_rule_selector(sel));
    if is_style {
        nested.retain(|item| {
            if !item.contains('{') {
                return true;
            }
            let item_sel = extract_selector_text(item);
            if item_sel.starts_with('@') {
                return true;
            }
            crate::css::is_valid_nested_style_selector(item_sel)
        });
    }
    if let Some(ni) = nested_idx {
        let Some(sub) = nested.get(ni) else {
            return Vec::new();
        };
        return read_nested_list_at(sub, None);
    }
    nested
}

pub(super) fn read_effective_nested_list(rule: &str, nested_idx: Option<usize>) -> Vec<String> {
    read_nested_list_at(rule, nested_idx)
}

pub(super) fn read_decls_from_rule(
    rule: &str,
    kf_idx: Option<usize>,
    nested_idx: Option<usize>,
    sub_nested_idx: Option<usize>,
) -> String {
    let Some((prelude, body, _)) = split_rule_block(rule) else {
        return String::new();
    };
    if let Some(ni) = nested_idx {
        let sel = prelude.trim_end_matches('{').trim();
        let (_, nested) = split_body_ordered(body, is_group_at_rule_selector(sel));
        let Some(sub) = nested.get(ni) else {
            return String::new();
        };
        let target = if let Some(si) = sub_nested_idx {
            let Some((sp, sbody, _)) = split_rule_block(sub) else {
                return String::new();
            };
            let ssel = sp.trim_end_matches('{').trim();
            let (_, snested) = split_body_ordered(sbody, is_group_at_rule_selector(ssel));
            let Some(leaf) = snested.get(si) else {
                return String::new();
            };
            return split_rule_block(leaf)
                .map_or_else(|| leaf.trim().to_owned(), |(_, b, _)| b.trim().to_owned());
        } else {
            sub.as_str()
        };
        return split_rule_block(target)
            .map_or_else(|| target.trim().to_owned(), |(_, b, _)| b.trim().to_owned());
    }
    match kf_idx {
        None => split_body_parts(body).0.join(" "),
        Some(i) => split_top_level_rules(body)
            .get(i)
            .and_then(|kf| split_rule_block(kf).map(|(_, b, _)| b.trim().to_owned()))
            .unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_group_rules_with_decls_and_missing_braces() {
        assert_eq!(
            format_nested_block("@media screen {}"),
            "@media screen {\n}"
        );
        assert_eq!(format_nested_block("div { }"), "div { }");
        assert_eq!(
            format_nested_block("div { @media screen { color: red; background-color: green; } }"),
            "div {\n  @media screen {\n  color: red; background-color: green;\n}\n}"
        );
        assert_eq!(
            format_nested_block("div { @media screen { color: red; & { color: blue; }"),
            "div {\n  @media screen {\n  color: red;\n  & { color: blue; }\n}\n}"
        );
        assert_eq!(
            format_nested_block("div { @media screen { & { color: red; &:hover { } } }"),
            "div {\n  @media screen {\n  & {\n  color: red;\n  &:hover { }\n}\n}\n}"
        );
        assert_eq!(
            format_nested_block("div {\n  @media screen {\n}\n}"),
            "div {\n  @media screen {\n}\n}"
        );
    }

    #[test]
    fn splits_ordered_nested_declarations_and_ampersand_prefix() {
        let (decls, nested) = split_body_ordered(
            "--a:1; --b:1; & { --c:1; } --d:1; --e:1; & { --f:1; } --g:1;",
            false,
        );
        assert_eq!(decls, vec!["--a:1;", "--b:1;"]);
        assert_eq!(
            nested,
            vec!["& { --c:1; }", "--d: 1; --e: 1;", "& { --f:1; }", "--g: 1;",]
        );
        assert_eq!(format_nested_item_ctx(".b { }", true, false), "& .b { }");
        assert_eq!(format_nested_item_ctx(".b { }", true, true), ".b { }");
        assert_eq!(
            format_nested_item_ctx("color:hover {}", true, false),
            "& color:hover { }"
        );
    }

    #[test]
    fn strip_nested_blocks_skips_braces_in_quoted_strings() {
        assert_eq!(
            strip_nested_blocks(r#"content: "}"; background-color: red;"#),
            r#"content: "}"; background-color: red;"#
        );
        assert_eq!(
            strip_nested_blocks(r#"content: "{"; span { color: blue; } color: green;"#),
            r#"content: "{"; color: green;"#
        );
    }

    #[test]
    fn format_decl_list_normalizes_colon_and_important_spacing() {
        assert_eq!(format_decl_list("--var1:red;"), "--var1: red;");
        assert_eq!(
            format_decl_list("--var2:red!important;"),
            "--var2: red !important;"
        );
        assert_eq!(
            format_decl_list("--var2: red  !IMPORTANT;"),
            "--var2: red !important;"
        );
        assert_eq!(
            format_decl_list("color:blue;margin:0"),
            "color: blue; margin: 0;"
        );
        assert_eq!(
            format_nested_item_ctx("& { --x:1; }", true, false),
            "& { --x: 1; }"
        );
    }

    #[test]
    fn get_decl_normalizes_escaped_eof() {
        assert_eq!(get_decl(r"--foo:foo\", "--foo"), "foo\u{FFFD}");
        assert_eq!(get_decl(r"--foo:1foo\", "--foo"), "1foo\u{FFFD}");
        assert_eq!(get_decl(r"--foo:url(foo\", "--foo"), "url(foo\u{FFFD})");
        assert_eq!(get_decl(r#"--foo:"foo\"#, "--foo"), r#""foo""#);
    }

    #[test]
    fn decl_strips_important_and_tracks_priority() {
        assert_eq!(get_decl("--var2:red!important;", "--var2"), "red");
        assert_eq!(
            get_decl_priority("--var2:red!important;", "--var2"),
            "important"
        );
        assert_eq!(get_decl("--var1:red;", "--var1"), "red");
        assert_eq!(get_decl_priority("--var1:red;", "--var1"), "");
        assert_eq!(get_decl("color: blue !IMPORTANT;", "color"), "blue");
        assert_eq!(
            get_decl_priority("color: blue !IMPORTANT;", "color"),
            "important"
        );
        assert_eq!(
            set_decl("--var2:red!important;", "--var2", "pink", true).as_deref(),
            Some("--var2: pink !important")
        );
        assert_eq!(
            set_decl("--var2: pink !important", "--var2", "blue", false).as_deref(),
            Some("--var2: blue")
        );
        assert_eq!(
            set_decl("--var2: blue", "--var2", "", false).as_deref(),
            Some("")
        );
    }
}
