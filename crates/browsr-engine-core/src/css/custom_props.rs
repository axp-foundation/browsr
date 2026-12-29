//! CSS custom property (`--*`) resolution and bounded `var()` expansion.

use super::property_registry::{PropertyRegistry, validate_syntax_value};
use super::style_map::FxHashMap;
use super::types::{Declaration, VarPart};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Maximum recursive `var()` expansion depth.
pub(crate) const MAX_VAR_DEPTH: usize = 16;

/// Maximum recursive nesting depth accepted when pre-parsing `var()` templates.
const MAX_VAR_TEMPLATE_PARSE_DEPTH: usize = 64;

/// Monotonic unique ID generator for [`CustomPropScope`] cache keys.
static NEXT_SCOPE_ID: AtomicU64 = AtomicU64::new(1);

/// Maximum output byte length produced by `var()` expansion.
pub(crate) const MAX_VAR_OUTPUT_BYTES: usize = 4_096;

/// Maximum number of `var()` expansion steps allowed per declaration value.
const MAX_VAR_STEPS: usize = 256;

/// Parent-chained delta scope for CSS custom properties (`--*`).
///
/// Elements that declare or override custom properties allocate only their own
/// changed entries in an `FxHashMap`, avoiding cloning the full inherited map.
#[derive(Debug, Clone)]
pub struct CustomPropScope {
    id: u64,
    parent: Option<Arc<CustomPropScope>>,
    /// Element-local overrides. `None` shadows a non-inherited `@property`
    /// that has no `initial-value`.
    own: FxHashMap<Arc<str>, Option<Arc<str>>>,
}

impl CustomPropScope {
    /// Wrap a non-empty delta map chained onto an optional `parent` scope.
    #[must_use]
    pub(super) fn new(
        parent: Option<Arc<CustomPropScope>>,
        own: FxHashMap<Arc<str>, Option<Arc<str>>>,
    ) -> Arc<Self> {
        let id = NEXT_SCOPE_ID.fetch_add(1, Ordering::Relaxed);
        Arc::new(Self { id, parent, own })
    }

    /// Return the unique monotonic identifier of this scope instance.
    #[must_use]
    pub(super) fn id(&self) -> u64 {
        self.id
    }

    /// Look up `(canonical_key, value)` for `key`, walking from this scope to ancestors.
    fn get_entry(&self, key: &str) -> Option<(&str, &str)> {
        let mut current = Some(self);
        while let Some(scope) = current {
            if let Some((k, v)) = scope.own.get_key_value(key) {
                return v.as_deref().map(|val| (k.as_ref(), val));
            }
            current = scope.parent.as_deref();
        }
        None
    }

    /// Look up the effective value of `key`, walking from this scope to ancestors.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.get_entry(key).map(|(_, val)| val)
    }

    /// Materialize all effective `(name, value)` pairs from this scope and its ancestors.
    ///
    /// Child overrides shadow ancestor definitions. Shadowed non-inherited entries
    /// are omitted.
    #[must_use]
    pub fn to_entries(&self) -> Vec<(&str, &str)> {
        let mut seen: FxHashMap<&str, ()> = FxHashMap::default();
        let mut out = Vec::new();
        let mut current = Some(self);
        while let Some(scope) = current {
            for (k, v) in &scope.own {
                if seen.insert(k.as_ref(), ()).is_none()
                    && let Some(val) = v.as_deref()
                {
                    out.push((k.as_ref(), val));
                }
            }
            current = scope.parent.as_deref();
        }
        out
    }
}

/// CSS-wide keywords recognized on custom properties (`--*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CustomPropWideKeyword {
    /// Reset to the initial value (guaranteed-invalid for unregistered properties).
    Initial,
    /// Inherit the parent element's computed value.
    Inherit,
    /// Inherit if the property inherits, otherwise reset to initial value.
    Unset,
    /// Roll back to the previous origin (behaves like `unset` for custom properties).
    Revert,
    /// Roll back to the previous cascade layer (or `unset` when none exists).
    RevertLayer,
    /// Roll back to the previous rule's declaration for this property.
    RevertRule,
}

/// Parse a CSS-wide keyword (ASCII case-insensitive) for custom property declarations.
#[must_use]
pub(crate) fn parse_custom_prop_wide_keyword(value: &str) -> Option<CustomPropWideKeyword> {
    let trimmed = value.trim();
    if trimmed.eq_ignore_ascii_case("initial") {
        Some(CustomPropWideKeyword::Initial)
    } else if trimmed.eq_ignore_ascii_case("inherit") {
        Some(CustomPropWideKeyword::Inherit)
    } else if trimmed.eq_ignore_ascii_case("unset") {
        Some(CustomPropWideKeyword::Unset)
    } else if trimmed.eq_ignore_ascii_case("revert") {
        Some(CustomPropWideKeyword::Revert)
    } else if trimmed.eq_ignore_ascii_case("revert-layer") {
        Some(CustomPropWideKeyword::RevertLayer)
    } else if trimmed.eq_ignore_ascii_case("revert-rule") {
        Some(CustomPropWideKeyword::RevertRule)
    } else {
        None
    }
}

/// Return `true` if `value` contains an ASCII case-insensitive `var(` call.
pub(crate) fn contains_var_call(value: &str) -> bool {
    find_var_call(value).is_some()
}

/// Return `true` if `value` contains an ASCII case-insensitive `ident(` call.
pub(crate) fn contains_ident_call(value: &str) -> bool {
    find_ident_call(value).is_some()
}

/// Pre-parse `var(--name[, fallback])` calls in `value` once at parse time.
///
/// Malformed syntax is encoded as [`VarPart::Invalid`] at the exact position
/// where evaluation would fail, so defined outer variables still bypass unused
/// malformed fallbacks.
pub(super) fn parse_var_template(value: &str) -> Arc<[VarPart]> {
    parse_var_template_inner(value, 0)
}

fn parse_var_template_inner(input: &str, depth: usize) -> Arc<[VarPart]> {
    if depth > MAX_VAR_TEMPLATE_PARSE_DEPTH {
        return Arc::from([VarPart::Invalid]);
    }
    let mut parts = Vec::new();
    let mut rest = input;
    while let Some(var_pos) = find_var_call(rest) {
        if var_pos > 0 {
            parts.push(VarPart::Text(Arc::from(&rest[..var_pos])));
        }
        let args_start = var_pos + 4;
        let Some(close_rel) = find_matching_paren(&rest[args_start..]) else {
            parts.push(VarPart::Invalid);
            return Arc::from(parts);
        };
        let inner = &rest[args_start..args_start + close_rel];
        let (raw_name, fallback) = split_first_top_level_comma(inner);
        let name = raw_name.trim();
        let valid_name = (name.starts_with("--") && name.len() > 2)
            || contains_ident_call(name)
            || contains_var_call(name);
        if !valid_name {
            parts.push(VarPart::Invalid);
            return Arc::from(parts);
        }
        let parsed_fb = fallback.map(|fb| parse_var_template_inner(fb.trim(), depth + 1));
        parts.push(VarPart::Ref {
            name: Arc::from(name),
            fallback: parsed_fb,
        });
        rest = &rest[args_start + close_rel + 1..];
    }
    if !rest.is_empty() {
        parts.push(VarPart::Text(Arc::from(rest)));
    }
    Arc::from(parts)
}

/// Resolve a pre-parsed [`VarPart`] template using `props` without string scanning.
pub(super) fn resolve_var_template(
    parts: &[VarPart],
    props: Option<&CustomPropScope>,
) -> Option<String> {
    let mut out = String::new();
    let mut active = Vec::new();
    let mut remaining_steps = MAX_VAR_STEPS;
    resolve_template_into(parts, props, &mut active, 0, &mut remaining_steps, &mut out)?;
    Some(out)
}

fn resolve_template_into<'a>(
    parts: &'a [VarPart],
    props: Option<&'a CustomPropScope>,
    active: &mut Vec<&'a str>,
    depth: usize,
    remaining_steps: &mut usize,
    out: &mut String,
) -> Option<()> {
    for part in parts {
        match part {
            VarPart::Invalid => return None,
            VarPart::Text(text) => {
                if contains_ident_call(text.as_ref()) {
                    resolve_into(text.as_ref(), props, active, depth, remaining_steps, out)?;
                } else {
                    push_bounded(out, text.as_ref())?;
                }
            }
            VarPart::Ref { name, fallback } => {
                if *remaining_steps == 0 {
                    return None;
                }
                *remaining_steps -= 1;
                let entry = lookup_var_entry(name.as_ref(), props, active, depth, remaining_steps)?;
                if let Some((canon_key, raw_val)) = entry {
                    active.push(canon_key);
                    let res = resolve_into(raw_val, props, active, depth + 1, remaining_steps, out);
                    active.pop();
                    res?;
                } else {
                    let fb = fallback.as_deref()?;
                    resolve_template_into(fb, props, active, depth + 1, remaining_steps, out)?;
                }
            }
        }
    }
    Some(())
}

/// Resolve all `var(--name[, fallback])` references in `value` using `props`.
///
/// Returns `None` when a reference is unresolved without a fallback, forms a cycle,
/// exceeds `MAX_VAR_DEPTH`, exceeds `MAX_VAR_OUTPUT_BYTES`, exceeds `MAX_VAR_STEPS`,
/// or has malformed syntax.
pub(crate) fn resolve_var_references(
    value: &str,
    props: Option<&CustomPropScope>,
) -> Option<String> {
    if !contains_var_call(value) && !contains_ident_call(value) {
        return Some(value.to_owned());
    }
    let mut out = String::with_capacity(value.len().min(MAX_VAR_OUTPUT_BYTES));
    let mut active = Vec::new();
    let mut remaining_steps = MAX_VAR_STEPS;
    resolve_into(value, props, &mut active, 0, &mut remaining_steps, &mut out)?;
    Some(out)
}

fn lookup_var_entry<'a>(
    raw_name: &'a str,
    props: Option<&'a CustomPropScope>,
    active: &mut Vec<&'a str>,
    depth: usize,
    remaining_steps: &mut usize,
) -> Option<Option<(&'a str, &'a str)>> {
    let is_dyn = contains_ident_call(raw_name) || contains_var_call(raw_name);
    let buf;
    let name = if is_dyn {
        let mut tmp = String::new();
        resolve_into(raw_name, props, active, depth, remaining_steps, &mut tmp)?;
        buf = tmp.trim().to_owned();
        buf.as_str()
    } else {
        raw_name
    };
    if !name.starts_with("--") || name.len() <= 2 {
        return is_dyn.then_some(None);
    }
    if depth >= MAX_VAR_DEPTH || active.contains(&name) {
        return None;
    }
    Some(props.and_then(|scope| scope.get_entry(name)))
}

fn find_next_subst(s: &str) -> Option<(usize, bool)> {
    match (find_var_call(s), find_ident_call(s)) {
        (Some(v), Some(i)) if i < v => Some((i, true)),
        (Some(v), _) => Some((v, false)),
        (None, Some(i)) => Some((i, true)),
        (None, None) => None,
    }
}

fn push_ident_tokens_simple(src: &str, out: &mut String) -> Option<()> {
    use cssparser::{Parser, Token};
    let mut parser = Parser::new(src);
    while !parser.is_exhausted() {
        match parser.next().ok()? {
            Token::QuotedString(s) => out.push_str(s.as_ref()),
            Token::Ident(s) => out.push_str(s.as_ref()),
            Token::Number { value, .. } if value.is_finite() => {
                out.push_str(&super::units::format_finite_css_num(*value));
            }
            _ => return None,
        }
    }
    Some(())
}

fn eval_ident_fn<'a>(
    inner: &'a str,
    props: Option<&'a CustomPropScope>,
    active: &mut Vec<&'a str>,
    depth: usize,
    remaining_steps: &mut usize,
) -> Option<String> {
    use cssparser::{ParseError, Parser, Token};

    if depth > MAX_VAR_DEPTH || *remaining_steps == 0 {
        return None;
    }
    *remaining_steps -= 1;
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut out = String::new();
    let mut parser = Parser::new(trimmed);
    while !parser.is_exhausted() {
        let start = parser.position();
        let tok = parser.next().ok()?.clone();
        match tok {
            Token::QuotedString(s) => out.push_str(s.as_ref()),
            Token::Ident(s) => out.push_str(s.as_ref()),
            Token::Number { value, .. } if value.is_finite() => {
                out.push_str(&super::units::format_finite_css_num(value));
            }
            Token::Function(fname) => {
                let is_ident = fname.eq_ignore_ascii_case("ident");
                let is_var = fname.eq_ignore_ascii_case("var");
                let _ = parser.parse_nested_block(|n| {
                    while n.next().is_ok() {}
                    Ok::<_, ParseError<()>>(())
                });
                let slice = parser.slice_from(start);
                if is_ident {
                    let close_rel = find_matching_paren(slice.get(6..)?)?;
                    let val = eval_ident_fn(
                        &slice[6..6 + close_rel],
                        props,
                        active,
                        depth + 1,
                        remaining_steps,
                    )?;
                    out.push_str(&val);
                } else if is_var {
                    let mut buf = String::new();
                    resolve_into(slice, props, active, depth + 1, remaining_steps, &mut buf)?;
                    push_ident_tokens_simple(&buf, &mut out)?;
                } else {
                    let ctx = super::units::LengthContext::default();
                    let n = super::units::parse_number_with_ctx(slice, &ctx)?;
                    out.push_str(&super::units::format_finite_css_num(n));
                }
            }
            _ => return None,
        }
    }
    (!out.is_empty() && out.len() <= MAX_VAR_OUTPUT_BYTES).then_some(out)
}

fn resolve_into<'a>(
    input: &'a str,
    props: Option<&'a CustomPropScope>,
    active: &mut Vec<&'a str>,
    depth: usize,
    remaining_steps: &mut usize,
    out: &mut String,
) -> Option<()> {
    let mut rest = input;
    while let Some((pos, is_ident)) = find_next_subst(rest) {
        if *remaining_steps == 0 {
            return None;
        }
        *remaining_steps -= 1;
        push_bounded(out, &rest[..pos])?;
        let args_start = pos + if is_ident { 6 } else { 4 };
        let close_rel = find_matching_paren(&rest[args_start..])?;
        let inner = &rest[args_start..args_start + close_rel];
        if is_ident {
            let val = eval_ident_fn(inner, props, active, depth + 1, remaining_steps)?;
            push_bounded(out, &val)?;
            rest = &rest[args_start + close_rel + 1..];
            continue;
        }
        let (raw_name, fallback) = split_first_top_level_comma(inner);
        let entry = lookup_var_entry(raw_name.trim(), props, active, depth, remaining_steps)?;
        if let Some((canon_key, raw_val)) = entry {
            active.push(canon_key);
            let res = resolve_into(raw_val, props, active, depth + 1, remaining_steps, out);
            active.pop();
            res?;
        } else {
            let fb = fallback?.trim();
            resolve_into(fb, props, active, depth + 1, remaining_steps, out)?;
        }
        rest = &rest[args_start + close_rel + 1..];
    }
    push_bounded(out, rest)
}

fn push_bounded(out: &mut String, chunk: &str) -> Option<()> {
    if chunk.is_empty() {
        return Some(());
    }
    let prev_len = out.len();
    super::token_serialize::push_token_fragment(out, chunk);
    if out.len() > MAX_VAR_OUTPUT_BYTES {
        out.truncate(prev_len);
        return None;
    }
    Some(())
}

fn find_var_call(s: &str) -> Option<usize> {
    find_fn_call(s, b"var")
}

fn find_ident_call(s: &str) -> Option<usize> {
    find_fn_call(s, b"ident")
}

fn matches_fn_name_at(bytes: &[u8], start: usize, name: &[u8]) -> bool {
    name.iter()
        .enumerate()
        .all(|(i, &ch)| (bytes[start + i] | 0x20) == ch)
        && (start == 0 || !is_ident_char(bytes[start - 1]))
}

fn find_fn_call(s: &str, name: &[u8]) -> Option<usize> {
    let bytes = s.as_bytes();
    let n = name.len();
    if bytes.len() <= n {
        return None;
    }
    let has_quote = bytes.contains(&b'"') || bytes.contains(&b'\'');
    let (mut idx, mut quote, mut escaped) = (if has_quote { 0 } else { n }, None::<u8>, false);
    while idx < bytes.len() {
        let b = bytes[idx];
        if escaped {
            escaped = false;
        } else if let Some(q) = quote {
            escaped = b == b'\\';
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'(' && idx >= n && matches_fn_name_at(bytes, idx - n, name) {
            return Some(idx - n);
        }
        idx += 1;
    }
    None
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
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

fn split_first_top_level_comma(s: &str) -> (&str, Option<&str>) {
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
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => return (&s[..idx], Some(&s[idx + 1..])),
            _ => {}
        }
    }
    (s, None)
}

/// Collect custom property declarations in cascade order, resolving CSS-wide keywords
/// and registered `@property` defaults.
pub(super) fn collect_custom_props<'a>(
    parent_props: Option<&Arc<CustomPropScope>>,
    registry: &PropertyRegistry,
    normal_sheet: impl Iterator<Item = (&'a Declaration, Option<usize>)>,
    normal_inline: impl Iterator<Item = (&'a Declaration, Option<usize>)>,
    important_sheet: impl Iterator<Item = (&'a Declaration, Option<usize>)>,
    important_inline: impl Iterator<Item = (&'a Declaration, Option<usize>)>,
) -> Option<Arc<CustomPropScope>> {
    let parent_scope = parent_props.map(Arc::as_ref);
    type LayerHistoryEntry = (Arc<str>, Option<usize>, Option<Arc<str>>);
    let mut own: Option<FxHashMap<Arc<str>, Option<Arc<str>>>> = None;
    let mut layer_hist: Vec<LayerHistoryEntry> = Vec::new();
    let mut has_var_in_delta = false;

    let mut record = |(decl, layer_rank): (&'a Declaration, Option<usize>)| {
        if !decl.property.starts_with("--") {
            return;
        }
        let prop_name = Arc::clone(&decl.property);
        let raw_val = decl.value.as_ref();
        let wide = parse_custom_prop_wide_keyword(raw_val).or_else(|| {
            if decl.has_var {
                let resolved = match decl.var_template.as_deref() {
                    Some(tpl) => resolve_var_template(tpl, parent_scope)?,
                    None => resolve_var_references(raw_val, parent_scope)?,
                };
                parse_custom_prop_wide_keyword(&resolved)
            } else {
                None
            }
        });
        let reg = registry.get(&prop_name);
        let new_val: Option<Arc<str>> = if let Some(kw) = wide {
            let inherits = reg.is_none_or(|d| d.inherits);
            let initial = reg.and_then(|d| d.initial_value.as_deref().map(Arc::from));
            let inherited = parent_scope.and_then(|p| p.get(&prop_name)).map(Arc::from);
            match kw {
                CustomPropWideKeyword::Initial => initial,
                CustomPropWideKeyword::Inherit => inherited,
                CustomPropWideKeyword::Unset | CustomPropWideKeyword::Revert => {
                    if inherits {
                        inherited
                    } else {
                        initial
                    }
                }
                CustomPropWideKeyword::RevertLayer => layer_hist
                    .iter()
                    .rev()
                    .find(|(k, lr, _)| k.as_ref() == prop_name.as_ref() && *lr != layer_rank)
                    .map(|(_, _, v)| v.clone())
                    .unwrap_or(if inherits { inherited } else { initial }),
                CustomPropWideKeyword::RevertRule => return,
            }
        } else {
            if let Some(def) = reg
                && !validate_syntax_value(def.syntax, raw_val)
            {
                return;
            }
            if decl.has_var || contains_ident_call(raw_val) {
                has_var_in_delta = true;
            }
            Some(Arc::clone(&decl.value))
        };
        layer_hist.push((Arc::clone(&prop_name), layer_rank, new_val.clone()));
        let map = own.get_or_insert_with(FxHashMap::default);
        map.insert(prop_name, new_val);
    };
    for item in normal_sheet {
        record(item);
    }
    for item in normal_inline {
        record(item);
    }
    for item in important_sheet {
        record(item);
    }
    for item in important_inline {
        record(item);
    }

    if !registry.is_empty() {
        apply_registry_custom_props(parent_scope, registry, &mut own);
    }

    let mut delta = own?;
    if has_var_in_delta {
        resolve_delta_var_values(parent_props, &mut delta);
    }
    delta.retain(|k, v| parent_scope.and_then(|p| p.get(k)) != v.as_deref());
    if delta.is_empty() {
        return None;
    }
    Some(CustomPropScope::new(parent_props.cloned(), delta))
}

fn resolve_delta_var_values(
    parent_props: Option<&Arc<CustomPropScope>>,
    delta: &mut FxHashMap<Arc<str>, Option<Arc<str>>>,
) {
    let (cyclic_names, has_intra_delta_edge) = find_cyclic_custom_props(delta);
    for cyclic_name in cyclic_names {
        delta.insert(cyclic_name, None);
    }
    let owned_scope =
        has_intra_delta_edge.then(|| CustomPropScope::new(parent_props.cloned(), delta.clone()));
    let lookup_scope = owned_scope
        .as_deref()
        .or_else(|| parent_props.map(Arc::as_ref));
    let mut out = String::new();
    for (key, val) in delta.iter_mut() {
        let Some(raw) = val.as_deref() else {
            continue;
        };
        if !contains_var_call(raw) && !contains_ident_call(raw) {
            continue;
        }
        out.clear();
        let mut active = vec![key.as_ref()];
        let mut remaining_steps = MAX_VAR_STEPS;
        let resolved = resolve_into(
            raw,
            lookup_scope,
            &mut active,
            0,
            &mut remaining_steps,
            &mut out,
        );
        let unchanged = matches!(resolved, Some(())) && out.as_str() == raw;
        if !unchanged {
            *val = resolved.map(|()| Arc::from(out.as_str()));
        }
    }
}

fn find_cyclic_custom_props(
    delta: &FxHashMap<Arc<str>, Option<Arc<str>>>,
) -> (Vec<Arc<str>>, bool) {
    let mut self_cyclic: Vec<Arc<str>> = Vec::new();
    let mut has_intra_delta_edge = false;
    let mut deps: FxHashMap<&str, Vec<&str>> = FxHashMap::default();
    let mut refs = Vec::new();
    for (name, val) in delta {
        let Some(raw) = val.as_deref() else {
            continue;
        };
        if !contains_var_call(raw) {
            continue;
        }
        if contains_ident_call(raw) {
            has_intra_delta_edge = true;
        }
        refs.clear();
        collect_top_level_var_refs(raw, &mut refs);
        let mut local_edges = Vec::new();
        for &r in &refs {
            if r == name.as_ref() {
                self_cyclic.push(Arc::clone(name));
            } else if delta.contains_key(r) {
                has_intra_delta_edge = true;
                local_edges.push(r);
            }
        }
        if !local_edges.is_empty() {
            deps.insert(name.as_ref(), local_edges);
        }
    }
    if !has_intra_delta_edge {
        return (self_cyclic, false);
    }
    let mut state: FxHashMap<&str, u8> =
        FxHashMap::with_capacity_and_hasher(deps.len(), Default::default());
    let mut stack: Vec<&str> = Vec::with_capacity(deps.len());
    let mut cyclic: FxHashMap<&str, ()> = FxHashMap::default();
    for name in deps.keys().copied() {
        if state.get(name).copied().unwrap_or(0) == 0 {
            dfs_custom_prop_cycles(name, &deps, &mut state, &mut stack, &mut cyclic);
        }
    }
    for name in delta.keys() {
        if cyclic.contains_key(name.as_ref()) {
            self_cyclic.push(Arc::clone(name));
        }
    }
    (self_cyclic, true)
}

fn dfs_custom_prop_cycles<'a>(
    node: &'a str,
    deps: &FxHashMap<&'a str, Vec<&'a str>>,
    state: &mut FxHashMap<&'a str, u8>,
    stack: &mut Vec<&'a str>,
    cyclic: &mut FxHashMap<&'a str, ()>,
) {
    state.insert(node, 1);
    stack.push(node);
    if let Some(neighbors) = deps.get(node) {
        for &next in neighbors {
            let Some((&target, _)) = deps.get_key_value(next) else {
                continue;
            };
            match state.get(target).copied().unwrap_or(0) {
                1 => {
                    if let Some(pos) = stack.iter().position(|&s| s == target) {
                        for &c in &stack[pos..] {
                            cyclic.insert(c, ());
                        }
                    }
                }
                0 => dfs_custom_prop_cycles(target, deps, state, stack, cyclic),
                _ => {}
            }
        }
    }
    stack.pop();
    state.insert(node, 2);
}

fn collect_top_level_var_refs<'a>(input: &'a str, out: &mut Vec<&'a str>) {
    let mut rest = input;
    while let Some(var_pos) = find_var_call(rest) {
        let args_start = var_pos + 4;
        let Some(close_rel) = find_matching_paren(&rest[args_start..]) else {
            return;
        };
        let inner = &rest[args_start..args_start + close_rel];
        let (raw_name, _) = split_first_top_level_comma(inner);
        let name = raw_name.trim();
        if name.starts_with("--") && name.len() > 2 && !out.contains(&name) {
            out.push(name);
        }
        rest = &rest[args_start + close_rel + 1..];
    }
}

fn apply_registry_custom_props(
    parent_scope: Option<&CustomPropScope>,
    registry: &PropertyRegistry,
    own: &mut Option<FxHashMap<Arc<str>, Option<Arc<str>>>>,
) {
    if let Some(parent) = parent_scope {
        for (name, init) in registry.non_inherited() {
            if own.as_ref().is_some_and(|m| m.contains_key(name.as_ref())) {
                continue;
            }
            let Some(parent_val) = parent.get(name.as_ref()) else {
                continue;
            };
            if init.as_deref() != Some(parent_val) {
                own.get_or_insert_with(FxHashMap::default)
                    .insert(Arc::clone(name), init.clone());
            }
        }
    }
    for (name, init) in registry.with_initial() {
        if own.as_ref().is_none_or(|m| !m.contains_key(name.as_ref()))
            && parent_scope.and_then(|p| p.get(name.as_ref())).is_none()
        {
            own.get_or_insert_with(FxHashMap::default)
                .insert(Arc::clone(name), Some(Arc::clone(init)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props(pairs: &[(&str, &str)]) -> Arc<CustomPropScope> {
        let mut own = FxHashMap::default();
        for (k, v) in pairs {
            own.insert(Arc::from(*k), Some(Arc::from(*v)));
        }
        CustomPropScope::new(None, own)
    }

    #[test]
    fn custom_prop_scope_inherits_and_overrides_without_mutating_parent() {
        let parent = props(&[("--a", "10px"), ("--b", "var(--a)")]);
        let mut child_own = FxHashMap::default();
        child_own.insert(Arc::from("--a"), Some(Arc::from("24px")));
        child_own.insert(Arc::from("--c"), Some(Arc::from("red")));
        let child = CustomPropScope::new(Some(Arc::clone(&parent)), child_own);

        assert_eq!(parent.get("--a"), Some("10px"));
        assert_eq!(parent.get("--c"), None);
        assert_eq!(child.get("--a"), Some("24px"));
        assert_eq!(child.get("--b"), Some("var(--a)"));
        assert_eq!(child.get("--c"), Some("red"));
        assert_eq!(
            resolve_var_references("var(--b)", Some(&parent)).as_deref(),
            Some("10px")
        );
        assert_eq!(
            resolve_var_references("var(--b)", Some(&child)).as_deref(),
            Some("24px")
        );

        let mut grand_own = FxHashMap::default();
        grand_own.insert(Arc::from("--c"), None);
        let grand = CustomPropScope::new(Some(Arc::clone(&child)), grand_own);
        assert_eq!(grand.get("--c"), None);
        assert_eq!(child.get("--c"), Some("red"));
        let entries = grand.to_entries();
        assert!(entries.contains(&("--a", "24px")));
        assert!(entries.contains(&("--b", "var(--a)")));
        assert!(!entries.iter().any(|(k, _)| *k == "--c"));
    }

    #[test]
    fn resolves_chained_and_fallback_vars() {
        let map = props(&[("--primary", "var(--brand)"), ("--brand", "#112233")]);
        assert_eq!(
            resolve_var_references("var(--primary)", Some(&map)).as_deref(),
            Some("#112233")
        );
        assert_eq!(
            resolve_var_references("var(--missing, var(--brand))", Some(&map)).as_deref(),
            Some("#112233")
        );
        assert_eq!(
            resolve_var_references("1px solid var(--missing, red)", Some(&map)).as_deref(),
            Some("1px solid red")
        );
        assert_eq!(resolve_var_references("var(--missing)", Some(&map)), None);
        assert_eq!(
            resolve_var_references("var(--missing, blue)", None).as_deref(),
            Some("blue")
        );
    }

    #[test]
    fn rejects_cycles_and_billion_laughs_expansion() {
        let cycle = props(&[("--a", "var(--b)"), ("--b", "var(--a)")]);
        assert_eq!(resolve_var_references("var(--a)", Some(&cycle)), None);

        let mut bomb_own = FxHashMap::default();
        bomb_own.insert(Arc::from("--x0"), Some(Arc::from("0123456789abcdef")));
        for i in 1..=12 {
            bomb_own.insert(
                Arc::from(format!("--x{i}")),
                Some(Arc::from(format!("var(--x{}) var(--x{})", i - 1, i - 1))),
            );
        }
        let bomb = CustomPropScope::new(None, bomb_own);
        assert_eq!(resolve_var_references("var(--x12)", Some(&bomb)), None);

        let mut empty_own = FxHashMap::default();
        empty_own.insert(Arc::from("--e0"), Some(Arc::from("")));
        for i in 1..=10 {
            empty_own.insert(
                Arc::from(format!("--e{i}")),
                Some(Arc::from(format!("var(--e{})var(--e{})", i - 1, i - 1))),
            );
        }
        let empty_bomb = CustomPropScope::new(None, empty_own);
        assert_eq!(
            resolve_var_references("var(--e10)", Some(&empty_bomb)),
            None
        );
    }

    #[test]
    fn preserves_non_var_ident_prefixes_and_quoted_strings() {
        assert_eq!(
            resolve_var_references("myvar(--x)", None).as_deref(),
            Some("myvar(--x)")
        );
        assert_eq!(
            resolve_var_references("\"var(--foo)\"", None).as_deref(),
            Some("\"var(--foo)\"")
        );
        assert_eq!(
            resolve_var_references("'escaped \\' var(--foo)'", None).as_deref(),
            Some("'escaped \\' var(--foo)'")
        );
    }

    #[test]
    fn cyclic_custom_props_allow_non_cyclic_fallbacks() {
        let reg = PropertyRegistry::default();
        let make_decl = |p: &str, v: &str| {
            let has_var = contains_var_call(v);
            Declaration {
                property: Arc::from(p),
                value: Arc::from(v),
                normalized_value: Arc::from(v),
                important: false,
                has_var,
                var_template: has_var.then(|| parse_var_template(v)),
                wide: crate::css::types::CssWideKeyword::None,
                flags: crate::css::types::DeclFlags::from_bits(
                    crate::css::types::DeclFlags::IS_CUSTOM,
                ),
                longhand_id: crate::css::types::NO_LONGHAND,
            }
        };
        // target4: A <-> B cycle; C falls back to 13px
        let d4 = [
            make_decl("--varA", "var(--varB)"),
            make_decl("--varB", "var(--varA)"),
            make_decl("--varC", "var(--varB,13px)"),
        ];
        let s4 = collect_custom_props(
            None,
            &reg,
            d4.iter().map(|d| (d, None)),
            std::iter::empty(),
            std::iter::empty(),
            std::iter::empty(),
        )
        .expect("scope 4");
        assert_eq!(s4.get("--varA"), None);
        assert_eq!(s4.get("--varB"), None);
        assert_eq!(s4.get("--varC"), Some("13px"));

        // target5: A <-> B <-> C all cyclic
        let d5 = [
            make_decl("--varA", "var(--varB)"),
            make_decl("--varB", "var(--varA) var(--varC)"),
            make_decl("--varC", "var(--varB,13px)"),
        ];
        let s5 = collect_custom_props(
            None,
            &reg,
            d5.iter().map(|d| (d, None)),
            std::iter::empty(),
            std::iter::empty(),
            std::iter::empty(),
        );
        assert!(s5.is_none());

        // target6: C only referenced inside fallback of B -> C falls back to 13px
        let d6 = [
            make_decl("--varA", "var(--varB)"),
            make_decl("--varB", "var(--varA) var(--varDoesNotExist,var(--varC))"),
            make_decl("--varC", "var(--varB,13px)"),
        ];
        let s6 = collect_custom_props(
            None,
            &reg,
            d6.iter().map(|d| (d, None)),
            std::iter::empty(),
            std::iter::empty(),
            std::iter::empty(),
        )
        .expect("scope 6");
        assert_eq!(s6.get("--varA"), None);
        assert_eq!(s6.get("--varB"), None);
        assert_eq!(s6.get("--varC"), Some("13px"));

        // target8: self-cycle on A; B falls back to 7px
        let d8 = [
            make_decl("--varA", "var(--varA, 9px)"),
            make_decl("--varB", "var(--varA, 7px)"),
        ];
        let s8 = collect_custom_props(
            None,
            &reg,
            d8.iter().map(|d| (d, None)),
            std::iter::empty(),
            std::iter::empty(),
            std::iter::empty(),
        )
        .expect("scope 8");
        assert_eq!(s8.get("--varA"), None);
        assert_eq!(s8.get("--varB"), Some("7px"));
    }

    #[test]
    fn var_template_matches_resolve_var_references_across_edge_cases() {
        let map = props(&[
            ("--brand", "#112233"),
            ("--alias", "var(--brand)"),
            ("--cyc-a", "var(--cyc-b)"),
            ("--cyc-b", "var(--cyc-a)"),
            ("--empty", ""),
        ]);
        let cases = [
            "var(--brand)",
            "var(--alias)",
            "1px solid var(--missing, var(--brand))",
            "var(--missing, var(--also-missing, 4px 8px))",
            "var(--missing)",
            "var(--missing, )",
            "var(--empty, fallback)",
            "var(--cyc-a)",
            "var(--cyc-a, green)",
            "var(--unclosed",
            "var(not-custom)",
            "var(--brand, var(bad))",
            "var(--missing, var(bad))",
            "myvar(--brand) \"var(--missing)\" var(--brand)",
        ];
        for case in cases {
            let tpl = parse_var_template(case);
            assert_eq!(
                resolve_var_template(&tpl, Some(&map)),
                resolve_var_references(case, Some(&map)),
                "mismatch for {case:?}"
            );
        }
    }

    #[test]
    fn resolves_ident_function_in_custom_props_and_var_names() {
        let map = props(&[("--target", "PASS"), ("--prefix", "--")]);
        assert_eq!(
            resolve_var_references("ident(\"x\")", Some(&map)).as_deref(),
            Some("x")
        );
        assert_eq!(
            resolve_var_references("var(ident(\"--target\"))", Some(&map)).as_deref(),
            Some("PASS")
        );
        assert_eq!(
            resolve_var_references("var(ident(var(--prefix) \"target\"))", Some(&map)).as_deref(),
            Some("PASS")
        );
        assert_eq!(
            resolve_var_references("var(ident(\"bad\"))", Some(&map)),
            None
        );
        assert_eq!(
            resolve_var_references("var(ident(\"bad\"), PASS)", Some(&map)).as_deref(),
            Some("PASS")
        );
        let tpl = parse_var_template("var(ident(\"--target\"))");
        assert_eq!(
            resolve_var_template(&tpl, Some(&map)).as_deref(),
            Some("PASS")
        );
        let tpl_fb = parse_var_template("var(ident(\"bad\"), PASS)");
        assert_eq!(
            resolve_var_template(&tpl_fb, Some(&map)).as_deref(),
            Some("PASS")
        );

        let reg = PropertyRegistry::default();
        let make_decl = |p: &str, v: &str| {
            let has_var = contains_var_call(v);
            Declaration {
                property: Arc::from(p),
                value: Arc::from(v),
                normalized_value: Arc::from(v),
                important: false,
                has_var,
                var_template: has_var.then(|| parse_var_template(v)),
                wide: crate::css::types::CssWideKeyword::None,
                flags: crate::css::types::DeclFlags::from_bits(
                    crate::css::types::DeclFlags::IS_CUSTOM,
                ),
                longhand_id: crate::css::types::NO_LONGHAND,
            }
        };
        let decls = [
            make_decl("--myprop3", "PASS"),
            make_decl(
                "--var-with-ident-fn",
                "var(ident(\"--myprop\" calc(3 * sign(1em - 1px))), FAIL2)",
            ),
        ];
        let scope = collect_custom_props(
            None,
            &reg,
            decls.iter().map(|d| (d, None)),
            std::iter::empty(),
            std::iter::empty(),
            std::iter::empty(),
        )
        .expect("same-scope ident() resolution");
        assert_eq!(scope.get("--var-with-ident-fn"), Some("PASS"));
    }

    #[test]
    fn revert_rule_in_var_fallback_preserves_previous_rule_value() {
        let reg = PropertyRegistry::default();
        let make_decl = |p: &str, v: &str| {
            let has_var = contains_var_call(v);
            Declaration {
                property: Arc::from(p),
                value: Arc::from(v),
                normalized_value: Arc::from(v),
                important: false,
                has_var,
                var_template: has_var.then(|| parse_var_template(v)),
                wide: crate::css::types::CssWideKeyword::None,
                flags: crate::css::types::DeclFlags::from_bits(
                    crate::css::types::DeclFlags::IS_CUSTOM,
                ),
                longhand_id: crate::css::types::NO_LONGHAND,
            }
        };
        let decls = [
            make_decl("--x", "PASS"),
            make_decl("--x", "var(--unknown, revert-rule)"),
        ];
        let scope = collect_custom_props(
            None,
            &reg,
            decls.iter().map(|d| (d, None)),
            std::iter::empty(),
            std::iter::empty(),
            std::iter::empty(),
        )
        .expect("revert-rule keeps prior value");
        assert_eq!(scope.get("--x"), Some("PASS"));
    }
}
