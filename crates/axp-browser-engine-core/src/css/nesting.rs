//! CSS Nesting flattening (`&` parent selector substitution and implicit descendant nesting).

/// One source-ordered item inside a CSS style rule or `@scope` block body.
pub(super) enum StyleBlockItem {
    /// Contiguous direct declarations appearing in source order.
    Decls(String),
    /// Nested style rule or nested at-rule block `(prelude, body)`.
    Nested { prelude: String, body: String },
}

/// Split a style rule block body into source-ordered direct declaration runs and nested blocks.
#[must_use]
pub(super) fn split_style_block_ordered(block: &str) -> Vec<StyleBlockItem> {
    let mut items = Vec::new();
    let mut decls = String::new();
    let chars: Vec<(usize, char)> = block.char_indices().collect();
    let mut i = 0usize;
    let mut seg_start = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    while i < chars.len() {
        let (byte_idx, ch) = chars[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match ch {
            '/' if chars.get(i + 1).is_some_and(|&(_, next)| next == '*') => {
                i = skip_comment(&chars, i + 2);
                continue;
            }
            '"' | '\'' => quote = Some(ch),
            ';' => {
                let end = byte_idx + ch.len_utf8();
                decls.push_str(&block[seg_start..end]);
                seg_start = end;
            }
            '{' => {
                let prelude = strip_css_comments(&block[seg_start..byte_idx]);
                if let Some((body, next_i)) = scan_braced_body(block, &chars, i + 1) {
                    if !decls.trim().is_empty() {
                        items.push(StyleBlockItem::Decls(std::mem::take(&mut decls)));
                    }
                    if !prelude.is_empty() {
                        items.push(StyleBlockItem::Nested { prelude, body });
                    }
                    i = next_i;
                    seg_start = chars.get(i).map_or(block.len(), |&(b, _)| b);
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }

    if seg_start < block.len() {
        decls.push_str(&block[seg_start..]);
    }
    if !decls.trim().is_empty() {
        items.push(StyleBlockItem::Decls(decls));
    }
    items
}

/// Split a style rule block body into `(direct_declarations, nested_blocks)`.
///
/// Each entry in `nested_blocks` is `(prelude, block_body)` for either a nested selector
/// rule or a nested `@media`/`@supports`/`@container`/`@scope` rule.
#[must_use]
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn split_style_block(block: &str) -> (String, Vec<(String, String)>) {
    let mut decls = String::new();
    let mut nested = Vec::new();
    for item in split_style_block_ordered(block) {
        match item {
            StyleBlockItem::Decls(d) => decls.push_str(&d),
            StyleBlockItem::Nested { prelude, body } => nested.push((prelude, body)),
        }
    }
    (decls, nested)
}

fn skip_comment(chars: &[(usize, char)], start_idx: usize) -> usize {
    let mut i = start_idx;
    while i < chars.len() {
        if chars[i].1 == '*' && chars.get(i + 1).is_some_and(|&(_, next)| next == '/') {
            return i + 2;
        }
        i += 1;
    }
    chars.len()
}

fn strip_css_comments(input: &str) -> String {
    let chars: Vec<(usize, char)> = input.char_indices().collect();
    let mut out = String::with_capacity(input.len());
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut i = 0usize;
    while i < chars.len() {
        let (_, ch) = chars[i];
        if escaped {
            out.push(ch);
            escaped = false;
            i += 1;
            continue;
        }
        if let Some(q) = quote {
            out.push(ch);
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            out.push(ch);
            i += 1;
            continue;
        }
        if ch == '/' && chars.get(i + 1).is_some_and(|&(_, next)| next == '*') {
            i = skip_comment(&chars, i + 2);
            continue;
        }
        out.push(ch);
        i += 1;
    }
    out.trim().to_owned()
}

fn scan_braced_body(
    block: &str,
    chars: &[(usize, char)],
    start_idx: usize,
) -> Option<(String, usize)> {
    let body_start = chars.get(start_idx)?.0;
    let mut depth = 1usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut i = start_idx;

    while i < chars.len() {
        let (byte_idx, ch) = chars[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match ch {
            '/' if chars.get(i + 1).is_some_and(|&(_, next)| next == '*') => {
                i = skip_comment(chars, i + 2);
                continue;
            }
            '"' | '\'' => quote = Some(ch),
            '{' => depth = depth.saturating_add(1),
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((block[body_start..byte_idx].to_owned(), i + 1));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Resolve a nested selector list against its parent selector list using CSS Nesting rules.
///
/// - If a nested selector contains `&` outside quoted strings, every unquoted `&` is replaced
///   with the parent selector (wrapped in `:is(...)` when the parent is a comma-separated list).
/// - Otherwise, the nested selector is treated as an implicit descendant (`parent nested`).
#[must_use]
pub(super) fn resolve_nested_selector(parent: &str, nested: &str) -> String {
    let parent_trimmed = parent.trim();
    let parent_sub =
        if has_top_level_comma(parent_trimmed) || has_top_level_combinator(parent_trimmed) {
            format!(":is({parent_trimmed})")
        } else {
            parent_trimmed.to_owned()
        };

    let mut resolved = Vec::new();
    for raw in super::values::split_top_level_commas(nested) {
        let part = raw.trim();
        if part.is_empty() {
            continue;
        }
        let (replaced, had_ampersand) = replace_ampersand_outside_quotes(part, &parent_sub);
        if had_ampersand {
            resolved.push(replaced);
        } else {
            resolved.push(format!("{parent_sub} {part}"));
        }
    }
    resolved.join(", ")
}

pub(super) fn replace_ampersand_outside_quotes(part: &str, parent_sub: &str) -> (String, bool) {
    let mut out = String::with_capacity(part.len());
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut had_ampersand = false;

    for ch in part.chars() {
        if escaped {
            out.push(ch);
            escaped = false;
            continue;
        }
        if let Some(q) = quote {
            out.push(ch);
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                out.push(ch);
            }
            '&' => {
                had_ampersand = true;
                out.push_str(parent_sub);
            }
            _ => out.push(ch),
        }
    }
    (out, had_ampersand)
}

fn has_top_level_comma(s: &str) -> bool {
    let mut depth = 0usize;
    for ch in s.chars() {
        match ch {
            '(' | '[' => depth = depth.saturating_add(1),
            ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => return true,
            _ => {}
        }
    }
    false
}

fn has_top_level_combinator(s: &str) -> bool {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in s.chars() {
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
            '(' | '[' => depth = depth.saturating_add(1),
            ')' | ']' => depth = depth.saturating_sub(1),
            ' ' | '\t' | '\n' | '\r' | '>' | '+' | '~' if depth == 0 => return true,
            _ => {}
        }
    }
    false
}

/// Return `true` when `@<kw>` is allowed as a nested group rule inside a style rule.
pub(super) fn is_valid_nested_at_keyword(kw: &str) -> bool {
    matches!(
        kw,
        "media" | "supports" | "container" | "scope" | "layer" | "starting-style"
    )
}

/// Extract the lowercased keyword from a `@<kw>...` prelude, if present.
pub(super) fn extract_at_keyword(prelude: &str) -> Option<String> {
    prelude.strip_prefix('@').map(|after_at| {
        after_at
            .split(|c: char| c.is_ascii_whitespace() || c == '(')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
    })
}

/// Strip a leading `@<kw>` prefix from an at-rule prelude.
pub(super) fn strip_at_keyword<'a>(prelude: &'a str, kw: &str) -> &'a str {
    let trimmed = prelude.trim_start();
    let Some(after_at) = trimmed.strip_prefix('@') else {
        return trimmed;
    };
    if after_at.len() >= kw.len()
        && after_at
            .get(..kw.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(kw))
    {
        after_at[kw.len()..].trim()
    } else {
        trimmed
    }
}

/// Resolve a selector inside `@scope` by replacing unquoted `&` with `:where(:scope)`
/// and prefixing leading combinators with `:scope`.
pub(super) fn resolve_scoped_style_selector(selector_str: &str) -> String {
    let (replaced, had_amp) = replace_ampersand_outside_quotes(selector_str, ":where(:scope)");
    let base = if had_amp {
        replaced.as_str()
    } else {
        selector_str
    };
    super::at_rules_ext::prefix_relative_scope_body(base)
}

/// Resolve a nested `@scope` prelude against its enclosing style rule selector.
///
/// Rewrites `<scope-start>` with CSS Nesting substitution against `parent_sel` while
/// leaving `<scope-end>` (after `to`) untouched so `&` in `<scope-end>` refers to `:scope`.
#[must_use]
pub(super) fn resolve_nested_scope_prelude(parent_sel: &str, scope_prelude: &str) -> String {
    let trimmed = scope_prelude.trim();
    if trimmed.is_empty() {
        return format!("({parent_sel})");
    }
    let starts_with_to = trimmed
        .get(..2)
        .is_some_and(|head| head.eq_ignore_ascii_case("to"))
        && trimmed
            .as_bytes()
            .get(2)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'(');
    if starts_with_to {
        return format!("({parent_sel}) {trimmed}");
    }
    let to_parts = super::at_rules_ext::split_top_level_keyword(trimmed, "to");
    let root_raw = to_parts.first().copied().unwrap_or(trimmed).trim();
    let root_sel = super::at_rules_ext::strip_outer_parens(root_raw)
        .unwrap_or(root_raw)
        .trim();
    let resolved_root = resolve_nested_selector(parent_sel, root_sel);
    if let Some(limit_part) = to_parts.get(1) {
        format!("({resolved_root}) to {}", limit_part.trim())
    } else {
        format!("({resolved_root})")
    }
}

/// Return `false` when a nested style rule selector contains invalid CSS Nesting syntax
/// (such as `&div` where a type selector immediately follows `&`).
#[must_use]
pub(crate) fn is_valid_nested_style_selector(selector: &str) -> bool {
    let trimmed = selector.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut chars = trimmed.chars().peekable();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    while let Some(ch) = chars.next() {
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
            '&' => {
                if let Some(&next) = chars.peek()
                    && (next.is_ascii_alphabetic() || next == '_' || (!next.is_ascii()))
                {
                    return false;
                }
            }
            _ => {}
        }
    }
    true
}

/// Canonicalize a nested selector list for CSSOM `selectorText` inside a style rule.
///
/// Prepends `& ` to each comma-separated relative selector that either starts with a
/// combinator (`>`, `+`, `~`) or contains no unquoted `&`.
#[must_use]
pub(crate) fn canonicalize_nested_selector(nested: &str) -> String {
    let mut parts = Vec::new();
    for raw in super::values::split_top_level_commas(nested) {
        let part = raw.trim();
        if part.is_empty() {
            continue;
        }
        let starts_combinator = part
            .chars()
            .next()
            .is_some_and(|c| matches!(c, '>' | '+' | '~'));
        let (_, has_amp) = replace_ampersand_outside_quotes(part, "&");
        if starts_combinator || !has_amp {
            parts.push(format!("& {part}"));
        } else {
            parts.push(part.to_owned());
        }
    }
    parts.join(", ")
}

/// Rewrite a nested at-rule prelude and body against its enclosing style rule selector.
pub(super) fn rewrite_nested_at_rule(
    parent_sel: &str,
    kw: &str,
    prelude: &str,
    body: &str,
) -> (String, String) {
    if kw == "scope" {
        let resolved = resolve_nested_scope_prelude(parent_sel, strip_at_keyword(prelude, "scope"));
        (format!("@scope {resolved}"), body.to_owned())
    } else {
        (prelude.to_owned(), format!("{parent_sel} {{ {body} }}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_declarations_and_nested_blocks() {
        let block = r#"
            color: red;
            & .child { font-size: 12px; }
            &:hover { color: blue; }
            padding: 4px;
        "#;
        let (decls, nested) = split_style_block(block);
        assert!(decls.contains("color: red;"));
        assert!(decls.contains("padding: 4px;"));
        assert_eq!(nested.len(), 2);
        assert_eq!(nested[0].0, "& .child");
        assert_eq!(nested[1].0, "&:hover");
    }

    #[test]
    fn splits_declarations_and_nested_blocks_in_source_order() {
        let block = "--x: FAIL; & { --x: FAIL; } --x: PASS; & { --z: FAIL; } --z: PASS;";
        let items = split_style_block_ordered(block);
        assert_eq!(items.len(), 5);
        assert!(matches!(&items[0], StyleBlockItem::Decls(d) if d.contains("--x: FAIL;")));
        assert!(matches!(&items[1], StyleBlockItem::Nested { prelude, .. } if prelude == "&"));
        assert!(matches!(&items[2], StyleBlockItem::Decls(d) if d.contains("--x: PASS;")));
        assert!(matches!(&items[3], StyleBlockItem::Nested { prelude, .. } if prelude == "&"));
        assert!(matches!(&items[4], StyleBlockItem::Decls(d) if d.contains("--z: PASS;")));
    }

    #[test]
    fn substitutes_ampersand_and_implicit_descendant() {
        assert_eq!(resolve_nested_selector(".card", "&:hover"), ".card:hover");
        assert_eq!(resolve_nested_selector(".card", "&.active"), ".card.active");
        assert_eq!(resolve_nested_selector(".card", ".title"), ".card .title");
        assert_eq!(resolve_nested_selector(".card", "> span"), ".card > span");
        assert_eq!(resolve_nested_selector(".a, .b", "& .x"), ":is(.a, .b) .x");
        assert_eq!(
            resolve_nested_selector(".card", r#"[data-x="a&b"]"#),
            r#".card [data-x="a&b"]"#
        );
        assert_eq!(
            resolve_nested_selector(".card", r#"&[data-x="a&b"]"#),
            r#".card[data-x="a&b"]"#
        );
    }

    #[test]
    fn skips_comments_when_splitting_style_block() {
        let block = "color: red; /* } .fake { */ & .child { padding: 4px; }";
        let (decls, nested) = split_style_block(block);
        assert!(decls.contains("color: red;"));
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0].0, "& .child");
    }

    #[test]
    fn resolves_nested_scope_prelude_variants() {
        assert_eq!(resolve_nested_scope_prelude(".nest", ""), "(.nest)");
        assert_eq!(resolve_nested_scope_prelude(".a", "(&.b)"), "(.a.b)");
        assert_eq!(resolve_nested_scope_prelude(".a", "(.b)"), "(.a .b)");
        assert_eq!(
            resolve_nested_scope_prelude(".a", "(:where(& .b))"),
            "(:where(.a .b))"
        );
        assert_eq!(
            resolve_nested_scope_prelude(".a", "(.b) to (& > .c)"),
            "(.a .b) to (& > .c)"
        );
        assert_eq!(
            resolve_nested_scope_prelude(".a", "to (.c)"),
            "(.a) to (.c)"
        );
    }

    #[test]
    fn canonicalizes_and_validates_nested_selectors() {
        assert_eq!(canonicalize_nested_selector("> .bar"), "& > .bar");
        assert_eq!(canonicalize_nested_selector("> & .bar"), "& > & .bar");
        assert_eq!(canonicalize_nested_selector("+ .bar &"), "& + .bar &");
        assert_eq!(
            canonicalize_nested_selector("+ .bar, .foo, > .baz"),
            "& + .bar, & .foo, & > .baz"
        );
        assert_eq!(canonicalize_nested_selector(".foo"), "& .foo");
        assert_eq!(
            canonicalize_nested_selector(".foo, .foo &"),
            "& .foo, .foo &"
        );
        assert_eq!(canonicalize_nested_selector(".foo, .bar"), "& .foo, & .bar");
        assert_eq!(
            canonicalize_nested_selector(":is(.bar, .baz)"),
            "& :is(.bar, .baz)"
        );
        assert_eq!(
            canonicalize_nested_selector(":is(.bar, &.baz)"),
            ":is(.bar, &.baz)"
        );
        assert_eq!(canonicalize_nested_selector("div&"), "div&");
        assert_eq!(canonicalize_nested_selector("&&"), "&&");
        assert!(!is_valid_nested_style_selector("&div"));
        assert!(is_valid_nested_style_selector("div&"));
        assert!(is_valid_nested_style_selector("&.class"));
        assert!(is_valid_nested_style_selector("&#id"));
        assert!(is_valid_nested_style_selector("&:hover"));
        assert!(is_valid_nested_style_selector("&[attr]"));
        assert!(is_valid_nested_style_selector("&&"));
    }

    #[test]
    fn validates_nested_at_rule_keywords() {
        for kw in [
            "media",
            "supports",
            "container",
            "scope",
            "layer",
            "starting-style",
        ] {
            assert!(is_valid_nested_at_keyword(kw), "{kw}");
        }
        for kw in [
            "font-face",
            "keyframes",
            "property",
            "page",
            "import",
            "charset",
        ] {
            assert!(!is_valid_nested_at_keyword(kw), "{kw}");
        }
    }
}
