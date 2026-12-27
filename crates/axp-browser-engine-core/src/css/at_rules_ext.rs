//! CSS `@import`, `@supports`, `@container`, and `@scope` rule parsing and evaluation.

use crate::dom::{NO_NODE, SlabDom};

use super::property_table::validate_property_value;
use super::selector::{
    CompoundSelector, PseudoClass, Selector, SelectorList, parse_selector_list_strict,
    selector_list_matches, selector_list_matches_with_scope,
};

/// Parsed CSS `@import` rule metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportRule {
    /// Imported stylesheet URL or relative path.
    pub url: String,
    /// Optional cascade layer name from `layer(...)` (empty string for anonymous `layer`).
    pub layer: Option<String>,
    /// Optional `@supports(...)` condition text.
    pub supports: Option<String>,
    /// Optional trailing `@media` query text.
    pub media: Option<String>,
}

/// Parsed CSS `@container` query prelude.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerQuery {
    /// Optional target container name.
    pub name: Option<String>,
    /// Query condition string (for example `(min-width: 400px)`).
    pub condition: String,
}

/// Resolved dimensions of an ancestor CSS containment box.
#[derive(Debug, Clone, PartialEq)]
pub struct ContainerSize {
    /// Optional `container-name` declared on the ancestor.
    pub name: Option<String>,
    /// Container inline/horizontal width in CSS pixels.
    pub width: f32,
    /// Container block/vertical height in CSS pixels.
    pub height: f32,
    /// Optional `container-type` declared on the ancestor (for example `inline-size`).
    pub container_type: Option<String>,
}

use super::container_style::{
    StyleQueryMetrics, eval_style_range, is_block_axis_feature, is_inline_size_only,
};

/// Parsed CSS `@scope (<root>) to (<limit>)` rule prelude.
#[derive(Debug, Clone)]
pub struct ScopeRule {
    /// Root boundary selector list (inclusive).
    pub(crate) root: SelectorList,
    /// Optional donut limit selector list (exclusive).
    pub(crate) limit: Option<SelectorList>,
    /// Raw limit selector text (used when matching `:scope`-relative limits).
    pub(crate) limit_raw: Option<String>,
    /// Parent element slot of the owning `<style>` element for implicit (prelude-less) `@scope`.
    pub(crate) owner_parent: Option<u32>,
    /// Enclosing `@scope` rule when nested.
    pub(crate) parent: Option<Box<ScopeRule>>,
}

impl ScopeRule {
    /// Stamp `owner_parent` onto this rule and every enclosing `@scope` in its chain.
    pub(crate) fn set_owner_parent(&mut self, owner_parent: Option<u32>) {
        self.owner_parent = owner_parent;
        if let Some(ref mut parent) = self.parent {
            parent.set_owner_parent(owner_parent);
        }
    }
}

/// Parse an `@import` prelude (without leading `@import` or trailing `;`).
///
/// Supports `url("...")` or `"..."` followed by optional `layer(...)`, `supports(...)`,
/// and trailing media query conditions.
#[must_use]
pub fn parse_import_rule(prelude: &str) -> Option<ImportRule> {
    let trimmed = prelude.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (url, mut rest) = parse_import_url(trimmed)?;
    let mut layer: Option<String> = None;
    let mut supports: Option<String> = None;

    loop {
        rest = rest.trim_start();
        if let Some((arg, after)) = strip_fn_call(rest, "layer") {
            layer = Some(arg.trim().to_owned());
            rest = after;
            continue;
        }
        if let Some(after) = strip_bare_keyword(rest, "layer") {
            layer = Some(String::new());
            rest = after;
            continue;
        }
        if let Some((arg, after)) = strip_fn_call(rest, "supports") {
            supports = Some(arg.trim().to_owned());
            rest = after;
            continue;
        }
        break;
    }

    let media_trimmed = rest.trim();
    let media = (!media_trimmed.is_empty()).then(|| media_trimmed.to_owned());
    Some(ImportRule {
        url,
        layer,
        supports,
        media,
    })
}

fn parse_import_url(src: &str) -> Option<(String, &str)> {
    if let Some((arg, after)) = strip_fn_call(src, "url") {
        let url = unquote(arg);
        return (!url.is_empty()).then(|| (url.to_owned(), after));
    }
    let first = *src.as_bytes().first()?;
    if first != b'"' && first != b'\'' {
        return None;
    }
    let quote = first as char;
    let mut escaped = false;
    for (idx, ch) in src[1..].char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == quote {
            let url = src[1..1 + idx].trim();
            return (!url.is_empty()).then(|| (url.to_owned(), &src[1 + idx + 1..]));
        }
    }
    None
}

/// Evaluate a CSS `@supports` feature query.
///
/// Supports `(property: value)`, `selector(...)`, `not`, `and`, `or`, and parenthesized groups.
#[must_use]
pub fn eval_supports_query(query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return false;
    }
    let or_parts = split_top_level_keyword(trimmed, "or");
    if or_parts.len() > 1 {
        return or_parts.into_iter().any(eval_supports_query);
    }
    let and_parts = split_top_level_keyword(trimmed, "and");
    if and_parts.len() > 1 {
        return and_parts.into_iter().all(eval_supports_query);
    }
    if let Some(after) = strip_bare_keyword(trimmed, "not") {
        return !eval_supports_query(after);
    }
    if let Some((sel_inner, after)) = strip_fn_call(trimmed, "selector") {
        return after.trim().is_empty() && parse_selector_list_strict(sel_inner).is_ok();
    }
    if let Some(inner) = strip_outer_parens(trimmed) {
        let inner_t = inner.trim();
        if !inner_t.starts_with('(')
            && let Some((prop, val)) = inner_t.split_once(':')
            && is_supports_prop_name(prop.trim())
        {
            return supports_declaration(prop.trim(), val.trim());
        }
        return eval_supports_query(inner_t);
    }
    if !trimmed.starts_with('(')
        && let Some((prop, val)) = trimmed.split_once(':')
        && is_supports_prop_name(prop.trim())
    {
        return supports_declaration(prop.trim(), val.trim());
    }
    false
}

fn is_supports_prop_name(prop: &str) -> bool {
    !prop.is_empty() && prop.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn supports_declaration(property: &str, value: &str) -> bool {
    if value.eq_ignore_ascii_case("revert-rule")
        && (super::property_table::is_supported_property(property)
            || super::property_table::is_valid_custom_property_name(property))
    {
        return true;
    }
    validate_property_value(property, value)
}

/// Parse an `@container` rule prelude into an optional container name and condition.
#[must_use]
pub fn parse_container_prelude(prelude: &str) -> Option<ContainerQuery> {
    let trimmed = prelude.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('(') {
        return Some(ContainerQuery {
            name: None,
            condition: trimmed.to_owned(),
        });
    }
    if let Some((first, rest)) = trimmed.split_once(|c: char| c.is_ascii_whitespace() || c == '(') {
        let kw = first.trim();
        let cond_start = if trimmed[kw.len()..].starts_with('(') {
            &trimmed[kw.len()..]
        } else {
            rest
        };
        let cond = cond_start.trim();
        if kw.eq_ignore_ascii_case("not") || kw.eq_ignore_ascii_case("style") {
            return Some(ContainerQuery {
                name: None,
                condition: trimmed.to_owned(),
            });
        }
        if !cond.is_empty() {
            return Some(ContainerQuery {
                name: Some(kw.to_owned()),
                condition: cond.to_owned(),
            });
        }
    }
    None
}

/// Evaluate a [`ContainerQuery`] against ancestor [`ContainerSize`] records (nearest-first).
#[must_use]
pub fn eval_container_query(query: &ContainerQuery, ancestors: &[ContainerSize]) -> bool {
    eval_container_query_with_style(query, ancestors, None)
}

pub(super) fn eval_container_query_with_style(
    query: &ContainerQuery,
    ancestors: &[ContainerSize],
    style_metrics: Option<StyleQueryMetrics>,
) -> bool {
    eval_container_query_full(query, ancestors, style_metrics, None)
}

pub(super) fn eval_container_query_full(
    query: &ContainerQuery,
    ancestors: &[ContainerSize],
    style_metrics: Option<StyleQueryMetrics>,
    custom_props: Option<&super::custom_props::CustomPropScope>,
) -> bool {
    let target = ancestors.iter().find(|c| match query.name.as_deref() {
        None => true,
        Some(want) => c
            .name
            .as_deref()
            .is_some_and(|h| h.eq_ignore_ascii_case(want)),
    });
    eval_container_condition(&query.condition, target, style_metrics, custom_props) == Some(true)
}

fn eval_container_condition(
    cond: &str,
    size: Option<&ContainerSize>,
    sm: Option<StyleQueryMetrics>,
    props: Option<&super::custom_props::CustomPropScope>,
) -> Option<bool> {
    let trimmed = cond.trim();
    if trimmed.is_empty() {
        return Some(false);
    }
    let or_parts = split_top_level_keyword(trimmed, "or");
    if or_parts.len() > 1 {
        let mut any_true = false;
        for p in or_parts {
            any_true |= eval_container_condition(p, size, sm, props)?;
        }
        return Some(any_true);
    }
    let and_parts = split_top_level_keyword(trimmed, "and");
    if and_parts.len() > 1 {
        let mut all_true = true;
        for p in and_parts {
            all_true &= eval_container_condition(p, size, sm, props)?;
        }
        return Some(all_true);
    }
    if let Some(after) = strip_bare_keyword(trimmed, "not") {
        return eval_container_condition(after, size, sm, props).map(|b| !b);
    }
    if let Some((arg, after)) = strip_fn_call(trimmed, "style")
        && after.trim().is_empty()
    {
        let inner = arg.trim();
        if inner.starts_with("--") {
            return super::container_style::eval_style_custom_prop(inner, props);
        }
        return eval_style_range(inner, sm.unwrap_or_default());
    }
    let inner = strip_outer_parens(trimmed)?.trim();
    if inner.contains(':') || has_range_op(inner) {
        return eval_container_feature(inner, size?);
    }
    if inner.eq_ignore_ascii_case("orientation") {
        let s = size?;
        return if is_inline_size_only(s) {
            None
        } else {
            Some(s.width > 0.0 && s.height > 0.0)
        };
    }
    eval_container_condition(inner, size, sm, props)
}

fn eval_container_feature(feature: &str, size: &ContainerSize) -> Option<bool> {
    if let Some((name, val)) = feature.split_once(':') {
        let n = name.trim().to_ascii_lowercase();
        if is_inline_size_only(size) && is_block_axis_feature(&n) {
            return None;
        }
        let v = val.trim().to_ascii_lowercase();
        return Some(match n.as_str() {
            "min-width" | "min-inline-size" => parse_px_len(&v).is_some_and(|px| size.width >= px),
            "max-width" | "max-inline-size" => parse_px_len(&v).is_some_and(|px| size.width <= px),
            "width" | "inline-size" => {
                parse_px_len(&v).is_some_and(|px| (size.width - px).abs() <= 0.5)
            }
            "min-height" | "min-block-size" => parse_px_len(&v).is_some_and(|px| size.height >= px),
            "max-height" | "max-block-size" => parse_px_len(&v).is_some_and(|px| size.height <= px),
            "height" | "block-size" => {
                parse_px_len(&v).is_some_and(|px| (size.height - px).abs() <= 0.5)
            }
            "orientation" => match v.as_str() {
                "landscape" => size.width >= size.height,
                "portrait" => size.height > size.width,
                _ => false,
            },
            "aspect-ratio" => {
                size.height > 0.0
                    && parse_ratio(&v)
                        .is_some_and(|r| ((size.width / size.height) - r).abs() <= 0.01)
            }
            "min-aspect-ratio" => {
                size.height > 0.0
                    && parse_ratio(&v).is_some_and(|r| (size.width / size.height) >= r)
            }
            "max-aspect-ratio" => {
                size.height > 0.0
                    && parse_ratio(&v).is_some_and(|r| (size.width / size.height) <= r)
            }
            _ => false,
        });
    }
    eval_container_range(feature, size)
}

fn eval_container_range(feature: &str, size: &ContainerSize) -> Option<bool> {
    let inline_only = is_inline_size_only(size);
    let check_axis =
        |tok: &str| inline_only && is_block_axis_feature(&tok.trim().to_ascii_lowercase());
    if let Some((lhs, op1, mid, op2, rhs)) = split_double_range(feature) {
        if check_axis(mid) {
            return None;
        }
        let actual = container_range_actual(mid, size)?;
        let is_ratio = mid.trim().eq_ignore_ascii_case("aspect-ratio");
        let (lo, hi) = (
            parse_range_target(lhs, is_ratio)?,
            parse_range_target(rhs, is_ratio)?,
        );
        return Some(cmp_range(lo, op1, actual) && cmp_range(actual, op2, hi));
    }
    for op in [">=", "<=", ">", "<", "="] {
        if let Some((lhs, rhs)) = feature.split_once(op) {
            if check_axis(lhs) || check_axis(rhs) {
                return None;
            }
            if let Some(actual) = container_range_actual(lhs, size) {
                let is_ratio = lhs.trim().eq_ignore_ascii_case("aspect-ratio");
                return Some(cmp_range(actual, op, parse_range_target(rhs, is_ratio)?));
            }
            if let Some(actual) = container_range_actual(rhs, size) {
                let is_ratio = rhs.trim().eq_ignore_ascii_case("aspect-ratio");
                return Some(cmp_range(parse_range_target(lhs, is_ratio)?, op, actual));
            }
            return Some(false);
        }
    }
    Some(false)
}

fn container_range_actual(token: &str, size: &ContainerSize) -> Option<f32> {
    match token.trim().to_ascii_lowercase().as_str() {
        "width" | "inline-size" => Some(size.width),
        "height" | "block-size" => Some(size.height),
        "aspect-ratio" if size.height > 0.0 => Some(size.width / size.height),
        _ => None,
    }
}

fn parse_range_target(token: &str, is_ratio: bool) -> Option<f32> {
    if is_ratio {
        parse_ratio(token.trim())
    } else {
        parse_px_len(token.trim())
    }
}

pub(super) fn cmp_range(lhs: f32, op: &str, rhs: f32) -> bool {
    match op {
        ">=" => lhs >= rhs,
        "<=" => lhs <= rhs,
        ">" => lhs > rhs,
        "<" => lhs < rhs,
        "=" => (lhs - rhs).abs() <= 0.5,
        _ => false,
    }
}

pub(super) fn split_double_range(feature: &str) -> Option<(&str, &str, &str, &str, &str)> {
    let find_op = |s: &str| {
        [">=", "<=", ">", "<", "="]
            .into_iter()
            .filter_map(|op| s.find(op).map(|i| (i, op)))
            .min_by_key(|&(i, _)| i)
    };
    let (i1, op1) = find_op(feature)?;
    let rest1 = &feature[i1 + op1.len()..];
    let (i2, op2) = find_op(rest1)?;
    Some((
        feature[..i1].trim(),
        op1,
        rest1[..i2].trim(),
        op2,
        rest1[i2 + op2.len()..].trim(),
    ))
}

fn has_range_op(s: &str) -> bool {
    s.contains(">=") || s.contains("<=") || s.contains('>') || s.contains('<') || s.contains('=')
}

/// Parse an `@scope (<root>) to (<limit>)` rule prelude.
#[must_use]
pub fn parse_scope_prelude(prelude: &str) -> Option<ScopeRule> {
    let trimmed = prelude.trim();
    if trimmed.is_empty() {
        return Some(ScopeRule {
            root: SelectorList {
                selectors: Vec::new(),
            },
            limit: None,
            limit_raw: None,
            owner_parent: None,
            parent: None,
        });
    }
    let to_parts = split_top_level_keyword(trimmed, "to");
    let starts_with_to = trimmed
        .get(..2)
        .is_some_and(|head| head.eq_ignore_ascii_case("to"))
        && trimmed
            .as_bytes()
            .get(2)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'(');
    let (root_raw, limit_part) = if starts_with_to {
        ("", to_parts.first().copied())
    } else {
        (to_parts.first()?.trim(), to_parts.get(1).copied())
    };
    let root = if root_raw.is_empty() {
        SelectorList {
            selectors: Vec::new(),
        }
    } else {
        let root_sel = strip_outer_parens(root_raw).unwrap_or(root_raw).trim();
        let normalized_root = normalize_scope_selector(root_sel);
        parse_selector_list_strict(&normalized_root).ok()?
    };
    let (limit, limit_raw) = if let Some(raw) = limit_part {
        let limit_sel = strip_outer_parens(raw.trim()).unwrap_or(raw.trim()).trim();
        let normalized_limit = normalize_scope_selector(limit_sel);
        let parsed = Some(parse_selector_list_strict(&normalized_limit).ok()?);
        (parsed, Some(normalized_limit))
    } else {
        (None, None)
    };
    Some(ScopeRule {
        root,
        limit,
        limit_raw,
        owner_parent: None,
        parent: None,
    })
}

/// Replace `&` nesting selectors with `:scope` and prefix leading combinators with `:scope`.
pub(super) fn prefix_relative_scope_body(raw: &str) -> String {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    for (i, ch) in raw.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(prefix_relative_scope(&raw[start..i]));
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(prefix_relative_scope(&raw[start..]));
    parts.join(", ")
}

fn normalize_scope_selector(raw: &str) -> String {
    prefix_relative_scope_body(&raw.trim().replace('&', ":scope"))
}

fn prefix_relative_scope(sel: &str) -> String {
    let t = sel.trim();
    if t.starts_with('>') || t.starts_with('+') || t.starts_with('~') {
        format!(":scope {t}")
    } else {
        t.to_owned()
    }
}

/// Return `true` when `slot_idx` lies inside `scope` (at or beneath an active root,
/// without crossing any limit belonging to that root).
#[cfg(test)]
#[must_use]
pub(crate) fn element_in_scope(dom: &SlabDom, slot_idx: u32, scope: &ScopeRule) -> bool {
    !matching_scope_roots_with_distance(dom, slot_idx, scope, true).is_empty()
}

/// Return all active `@scope` root slots containing `slot_idx` along with their DOM hop
/// distance from `slot_idx` (nearest first; distance `0` is `slot_idx` itself).
///
/// When `include_root_self` is `true`, `slot_idx` itself is included if it matches `scope.root`
/// and is not blocked by `scope`'s limit.
#[must_use]
pub(crate) fn matching_scope_roots_with_distance(
    dom: &SlabDom,
    slot_idx: u32,
    scope: &ScopeRule,
    include_root_self: bool,
) -> Vec<(u32, usize)> {
    let mut roots = Vec::new();
    let mut path = Vec::new();
    let mut cur = slot_idx;
    let mut steps = 0usize;
    while cur != NO_NODE && steps < 256 {
        path.push(cur);
        if (include_root_self || cur != slot_idx) && scope_root_matches(dom, cur, scope) {
            let blocked = path
                .iter()
                .any(|&node| scope_limit_matches_at(dom, node, cur, scope));
            if !blocked {
                roots.push((cur, steps));
            }
        }
        let Some(slot) = dom.get(cur) else {
            break;
        };
        cur = slot.parent;
        steps += 1;
    }
    roots
}

/// Return `true` when `sel` references `:scope` at top level or inside functional pseudo-classes.
#[must_use]
pub(crate) fn selector_uses_scope(sel: &Selector) -> bool {
    compound_uses_scope(&sel.subject) || sel.links.iter().any(|(_, c)| compound_uses_scope(c))
}

fn compound_uses_scope(compound: &CompoundSelector) -> bool {
    compound.pseudos.iter().any(pseudo_uses_scope)
}

fn pseudo_uses_scope(pseudo: &PseudoClass) -> bool {
    match pseudo {
        PseudoClass::Scope => true,
        PseudoClass::Is(list) | PseudoClass::Where(list) | PseudoClass::Not(list) => {
            list.iter().any(selector_uses_scope)
        }
        PseudoClass::Has(rel_list) => rel_list
            .iter()
            .any(|rel| selector_uses_scope(&rel.selector)),
        PseudoClass::NthChildOf(expr) | PseudoClass::NthLastChildOf(expr) => expr
            .of_selectors
            .as_deref()
            .is_some_and(|list| list.iter().any(selector_uses_scope)),
        _ => false,
    }
}

fn scope_root_matches(dom: &SlabDom, candidate: u32, scope: &ScopeRule) -> bool {
    let Some(ref parent) = scope.parent else {
        if scope.root.selectors.is_empty() {
            return scope.owner_parent == Some(candidate);
        }
        return selector_list_matches(dom, candidate, &scope.root);
    };
    if scope.root.selectors.is_empty() {
        if let Some(owner) = scope.owner_parent
            && candidate != owner
        {
            return false;
        }
        return !matching_scope_roots_with_distance(dom, candidate, parent, true).is_empty();
    }
    let outer_roots = matching_scope_roots_with_distance(dom, candidate, parent, true);
    outer_roots.into_iter().any(|(outer_root, _)| {
        selector_list_matches_with_scope(dom, candidate, &scope.root, Some(outer_root))
    })
}

fn scope_limit_matches_at(dom: &SlabDom, node: u32, root: u32, scope: &ScopeRule) -> bool {
    let matches_list = |list: &SelectorList| {
        list.selectors.iter().any(|sel| {
            // Per CSS Cascade 6 §2.5.4, `<scope-end>` without `:scope` is implicitly
            // `:scope <scope-end>`, which cannot match the scope root itself.
            if node == root && !selector_uses_scope(sel) {
                return false;
            }
            let single = SelectorList {
                selectors: vec![sel.clone()],
            };
            selector_list_matches_with_scope(dom, node, &single, Some(root))
        })
    };
    if let Some(ref limit) = scope.limit {
        return matches_list(limit);
    }
    scope
        .limit_raw
        .as_deref()
        .is_some_and(|raw| parse_selector_list_strict(raw).is_ok_and(|l| matches_list(&l)))
}

fn parse_px_len(value: &str) -> Option<f32> {
    let t = value.trim();
    if let Some(px) = t.strip_suffix("px") {
        let n = px.trim().parse::<f32>().ok()?;
        return n.is_finite().then_some(n);
    }
    if let Some(em) = t.strip_suffix("rem").or_else(|| t.strip_suffix("em")) {
        let n = em.trim().parse::<f32>().ok()?;
        let scaled = n * 16.0;
        return scaled.is_finite().then_some(scaled);
    }
    let n = t.parse::<f32>().ok()?;
    n.is_finite().then_some(n)
}

fn parse_ratio(value: &str) -> Option<f32> {
    let t = value.trim();
    if let Some((num, den)) = t.split_once('/') {
        let a = num.trim().parse::<f32>().ok()?;
        let b = den.trim().parse::<f32>().ok()?;
        return (a.is_finite() && b.is_finite() && b.abs() > f32::EPSILON).then_some(a / b);
    }
    let n = t.parse::<f32>().ok()?;
    n.is_finite().then_some(n)
}

fn strip_fn_call<'a>(src: &'a str, name: &str) -> Option<(&'a str, &'a str)> {
    let trimmed = src.trim_start();
    if trimmed.len() <= name.len()
        || !trimmed
            .get(..name.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(name))
        || trimmed.as_bytes().get(name.len()) != Some(&b'(')
    {
        return None;
    }
    let inner_start = name.len() + 1;
    let close = find_matching_paren(&trimmed[inner_start..])?;
    let arg = &trimmed[inner_start..inner_start + close];
    let after = &trimmed[inner_start + close + 1..];
    Some((arg, after))
}

pub(super) fn strip_outer_parens(src: &str) -> Option<&str> {
    let trimmed = src.trim();
    if !trimmed.starts_with('(') {
        return None;
    }
    let close = find_matching_paren(&trimmed[1..])?;
    if 1 + close + 1 == trimmed.len() {
        Some(&trimmed[1..1 + close])
    } else {
        None
    }
}

fn strip_bare_keyword<'a>(src: &'a str, kw: &str) -> Option<&'a str> {
    let t = src.trim_start();
    let after = t
        .get(..kw.len())
        .filter(|h| h.eq_ignore_ascii_case(kw))
        .and_then(|_| t.get(kw.len()..))?;
    (after.is_empty() || after.starts_with(|c: char| c.is_ascii_whitespace() || c == '('))
        .then(|| after.trim_start())
}

pub(super) fn split_top_level_keyword<'a>(src: &'a str, kw: &str) -> Vec<&'a str> {
    let bytes = src.as_bytes();
    let kw_bytes = kw.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth = depth.saturating_add(1),
            b')' => depth = depth.saturating_sub(1),
            _ if depth == 0 && i + kw_bytes.len() <= bytes.len() => {
                let matches_kw = bytes[i..i + kw_bytes.len()].eq_ignore_ascii_case(kw_bytes);
                let left_ok = i == 0 || bytes[i - 1].is_ascii_whitespace() || bytes[i - 1] == b')';
                let right_ok = i + kw_bytes.len() == bytes.len()
                    || bytes[i + kw_bytes.len()].is_ascii_whitespace()
                    || bytes[i + kw_bytes.len()] == b'(';
                if matches_kw && left_ok && right_ok {
                    let seg = src[start..i].trim();
                    if !seg.is_empty() {
                        parts.push(seg);
                    }
                    i += kw_bytes.len();
                    start = i;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    let tail = src[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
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
            '(' => depth = depth.saturating_add(1),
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

fn unquote(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })
        .unwrap_or(trimmed)
        .trim()
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;

    use super::*;

    fn slot_by_id(dom: &SlabDom, id: &str) -> u32 {
        (0..dom.len() as u32)
            .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some(id))
            .expect("slot with id")
    }

    #[test]
    fn parses_import_rules_with_layer_supports_and_media() {
        let rule = parse_import_rule(
            r#"url("theme.css") layer(theme) supports(display: grid) screen and (min-width: 600px)"#,
        )
        .expect("import rule");
        assert_eq!(rule.url, "theme.css");
        assert_eq!(rule.layer.as_deref(), Some("theme"));
        assert_eq!(rule.supports.as_deref(), Some("display: grid"));
        assert_eq!(rule.media.as_deref(), Some("screen and (min-width: 600px)"));

        let simple = parse_import_rule(r#""reset.css""#).expect("simple import");
        assert_eq!(simple.url, "reset.css");
        assert_eq!(simple.layer, None);
        assert_eq!(simple.supports, None);
        assert_eq!(simple.media, None);
    }

    #[test]
    fn evaluates_supports_queries() {
        assert!(eval_supports_query("(display: grid)"));
        assert!(eval_supports_query("(display: flex) and (gap: 8px)"));
        assert!(!eval_supports_query("(display: masonry)"));
        assert!(eval_supports_query("not (display: masonry)"));
        assert!(eval_supports_query(
            "(display: masonry) or selector(:has(.a))"
        ));
    }

    #[test]
    fn evaluates_container_queries() {
        let ancestors = vec![ContainerSize {
            name: Some("card".to_owned()),
            width: 500.0,
            height: 250.0,
            container_type: Some("size".to_owned()),
        }];
        let q1 = parse_container_prelude("card (min-width: 400px)").expect("q1");
        assert!(eval_container_query(&q1, &ancestors));

        let q2 = parse_container_prelude("(max-width: 400px)").expect("q2");
        assert!(!eval_container_query(&q2, &ancestors));

        let q3 = parse_container_prelude("(aspect-ratio: 2/1)").expect("q3");
        assert!(eval_container_query(&q3, &ancestors));

        let q4 = parse_container_prelude("(width >= 500px) and (inline-size < 600px)").expect("q4");
        assert!(eval_container_query(&q4, &ancestors));
    }

    #[test]
    fn evaluates_scope_donut_boundaries() {
        let html = r#"<section id="root" class="card">
            <p id="inside">ok</p>
            <div id="hole" class="nested">
                <p id="excluded">skip</p>
            </div>
        </section>
        <p id="outside">no</p>"#;
        let dom = parse_html_chunked(html);
        let scope = parse_scope_prelude("(.card) to (.nested)").expect("scope");

        assert!(element_in_scope(&dom, slot_by_id(&dom, "root"), &scope));
        assert!(element_in_scope(&dom, slot_by_id(&dom, "inside"), &scope));
        assert!(!element_in_scope(&dom, slot_by_id(&dom, "hole"), &scope));
        assert!(!element_in_scope(
            &dom,
            slot_by_id(&dom, "excluded"),
            &scope
        ));
        assert!(!element_in_scope(&dom, slot_by_id(&dom, "outside"), &scope));
    }

    #[test]
    fn evaluates_nested_scope_rules() {
        let html = r#"<div id="a" class="a">
            <div id="direct-b" class="b"><span id="s1"></span></div>
            <div id="mid"><div id="deep-b" class="b"><span id="s2"></span></div></div>
            <span id="s3"></span>
        </div>
        <div id="outside-b" class="b"><span id="s4"></span></div>"#;
        let dom = parse_html_chunked(html);
        let outer = parse_scope_prelude("(.a)").expect("outer");
        let mut inner = parse_scope_prelude("(.b)").expect("inner");
        inner.parent = Some(Box::new(outer.clone()));

        assert!(element_in_scope(&dom, slot_by_id(&dom, "s1"), &inner));
        assert!(element_in_scope(&dom, slot_by_id(&dom, "s2"), &inner));
        assert!(!element_in_scope(&dom, slot_by_id(&dom, "s3"), &inner));
        assert!(!element_in_scope(&dom, slot_by_id(&dom, "s4"), &inner));

        let mut rel = parse_scope_prelude("(:scope > .b)").expect("rel");
        rel.parent = Some(Box::new(outer));
        assert!(element_in_scope(&dom, slot_by_id(&dom, "s1"), &rel));
        assert!(!element_in_scope(&dom, slot_by_id(&dom, "s2"), &rel));
    }

    #[test]
    fn evaluates_container_orientation_feature() {
        let landscape = vec![ContainerSize {
            name: None,
            width: 200.0,
            height: 100.0,
            container_type: Some("size".to_owned()),
        }];
        let q_land = parse_container_prelude("(orientation: landscape)").expect("q_land");
        assert!(eval_container_query(&q_land, &landscape));
        let q_port = parse_container_prelude("(orientation: portrait)").expect("q_port");
        assert!(!eval_container_query(&q_port, &landscape));
        let q_bool = parse_container_prelude("(orientation)").expect("q_bool");
        assert!(eval_container_query(&q_bool, &landscape));
    }

    #[test]
    fn rejects_block_axis_queries_on_inline_size_container() {
        let inline_only = vec![ContainerSize {
            name: None,
            width: 200.0,
            height: 100.0,
            container_type: Some("inline-size".to_owned()),
        }];
        for q_true in [
            "(width > 0px)",
            "(inline-size > 0px)",
            "not (width < 0px)",
            "not (inline-size < 0px)",
        ] {
            let q = parse_container_prelude(q_true).expect(q_true);
            assert!(
                eval_container_query(&q, &inline_only),
                "expected true: {q_true}"
            );
        }
        for q_false in [
            "(height > 0px)",
            "((height > 0px) or (width > 0px))",
            "((width > 0px) or (height > 0px))",
            "((orientation: landscape) or (width > 0px))",
            "((width > 0px) or (orientation: landscape))",
            "((height > 0px) or (orientation: landscape))",
            "(block-size > 0px)",
            "not (height < 0px)",
            "not (block-size < 0px)",
            "not (orientation)",
        ] {
            let q = parse_container_prelude(q_false).expect(q_false);
            assert!(
                !eval_container_query(&q, &inline_only),
                "expected false: {q_false}"
            );
        }
    }

    #[test]
    fn evaluates_style_range_queries_with_metrics() {
        let m_init = StyleQueryMetrics {
            font_size: 16.0,
            root_font_size: 16.0,
            line_height: 22.4,
            root_line_height: 19.2,
        };
        let q_rem = parse_container_prelude("style(1rem > 20px)").expect("rem");
        let q_em = parse_container_prelude("style(1em > 20px)").expect("em");
        let q_rlh1 = parse_container_prelude("style(1rlh > 28px)").expect("rlh1");
        let q_rlh2 = parse_container_prelude("style(1rlh > 30px)").expect("rlh2");
        let q_lh1 = parse_container_prelude("style(1lh > 40px)").expect("lh1");
        let q_lh2 = parse_container_prelude("style(1lh > 45px)").expect("lh2");
        assert!(!eval_container_query_with_style(&q_rem, &[], Some(m_init)));
        assert!(!eval_container_query_with_style(&q_rlh1, &[], Some(m_init)));

        let m_root_fs = StyleQueryMetrics {
            root_font_size: 24.0,
            root_line_height: 28.8,
            ..m_init
        };
        assert!(eval_container_query_with_style(
            &q_rem,
            &[],
            Some(m_root_fs)
        ));
        assert!(!eval_container_query_with_style(
            &q_em,
            &[],
            Some(m_root_fs)
        ));
        assert!(eval_container_query_with_style(
            &q_rlh1,
            &[],
            Some(m_root_fs)
        ));
        assert!(!eval_container_query_with_style(
            &q_rlh2,
            &[],
            Some(m_root_fs)
        ));

        let m_root_lh = StyleQueryMetrics {
            root_line_height: 36.0,
            ..m_root_fs
        };
        assert!(eval_container_query_with_style(
            &q_rlh2,
            &[],
            Some(m_root_lh)
        ));

        let m_em = StyleQueryMetrics {
            font_size: 24.0,
            ..m_root_lh
        };
        assert!(eval_container_query_with_style(&q_em, &[], Some(m_em)));

        let m_lh1 = StyleQueryMetrics {
            line_height: 42.0,
            ..m_root_lh
        };
        assert!(eval_container_query_with_style(&q_lh1, &[], Some(m_lh1)));
        assert!(!eval_container_query_with_style(&q_lh2, &[], Some(m_lh1)));

        let m_lh2 = StyleQueryMetrics {
            line_height: 48.0,
            ..m_root_lh
        };
        assert!(eval_container_query_with_style(&q_lh2, &[], Some(m_lh2)));
    }
}
