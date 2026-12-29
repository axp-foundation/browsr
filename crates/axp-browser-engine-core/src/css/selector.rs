//! Shared complex CSS selector parser, specificity calculator, and `SlabDom` matcher.

use cssparser::{ParseError, Parser, Token};

use super::pseudo_props::PseudoElementKind;
use super::selector_pseudo::parse_scroll_button_pseudo;
use super::selectors_ext::{
    NthExpr, ParsedPseudoElem, check_pseudo_class_after_pe, check_pseudo_elem_transition,
    has_non_printable,
};

/// Maximum nesting depth for functional pseudo-classes (`:is`, `:where`, `:not`).
pub(crate) const MAX_SELECTOR_DEPTH: usize = 16;

/// Comma-separated list of complex CSS selectors.
#[derive(Debug, Clone, Default)]
pub(crate) struct SelectorList {
    pub(crate) selectors: Vec<Selector>,
}

/// Combinator linking two adjacent compound selectors from left to right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Combinator {
    Descendant,
    Child,
    NextSibling,
    SubsequentSibling,
}

/// Attribute selector matching operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AttrOp {
    Exists,
    Equals,
    Includes,
    DashMatch,
    Prefix,
    Suffix,
    Substring,
}

/// Attribute selector predicate.
#[derive(Debug, Clone)]
pub(crate) struct AttrSelector {
    pub(crate) name: String,
    pub(crate) op: AttrOp,
    pub(crate) value: Option<String>,
    pub(crate) case_insensitive: bool,
}

/// Relative selector inside `:has(...)` carrying its leading combinator.
#[derive(Debug, Clone)]
pub(crate) struct RelativeSelector {
    pub(crate) leading_combinator: Combinator,
    pub(crate) selector: Selector,
}

/// Supported CSS pseudo-class predicates.
#[derive(Debug, Clone)]
pub(crate) enum PseudoClass {
    Is(Vec<Selector>),
    Where(Vec<Selector>),
    Not(Vec<Selector>),
    Has(Vec<RelativeSelector>),
    Root,
    Scope,
    Host,
    FirstChild,
    LastChild,
    OnlyChild,
    FirstOfType,
    LastOfType,
    OnlyOfType,
    Empty,
    NthChild(i32, i32),
    NthLastChild(i32, i32),
    NthChildOf(NthExpr),
    NthLastChildOf(NthExpr),
    NthOfType(i32, i32),
    NthLastOfType(i32, i32),
    Lang(Vec<String>),
    Enabled,
    Disabled,
    Required,
    Optional,
    Valid,
    Invalid,
    ReadOnly,
    ReadWrite,
    Indeterminate,
    Hover,
    Focus,
    /// `:focus-visible` — matches a focused element that indicates focus visibly.
    FocusVisible,
    /// `:focus-within` — matches an element that is focused or contains the focused element.
    FocusWithin,
    Active,
    Checked,
    Default,
    InRange,
    OutOfRange,
    PlaceholderShown,
    /// `:popover-open` — matches an element currently shown as a popover.
    PopoverOpen,
    /// `:modal` — matches an element displayed as a modal dialog via `showModal()`.
    Modal,
    /// `:link` — matches an unvisited `<a>` or `<area>` element with an `href` attribute.
    Link,
    /// `:visited` — always `false` because visited history is not exposed.
    Visited,
}

/// Single compound selector matching one element.
#[derive(Debug, Clone, Default)]
pub(crate) struct CompoundSelector {
    pub(crate) tag: Option<String>,
    pub(crate) id: Option<String>,
    pub(crate) classes: Vec<String>,
    pub(crate) attrs: Vec<AttrSelector>,
    pub(crate) pseudos: Vec<PseudoClass>,
    pub(crate) never_match: bool,
    pub(crate) pseudo_element: Option<PseudoElementKind>,
}

/// Complex selector stored right-to-left for direct matching against a candidate element.
#[derive(Debug, Clone)]
pub(crate) struct Selector {
    pub(crate) subject: CompoundSelector,
    /// `(combinator, compound)` steps moving right-to-left from `subject`.
    pub(crate) links: Vec<(Combinator, CompoundSelector)>,
    /// CSS specificity tuple `(id_count, class_attr_pseudo_count, tag_count)`.
    pub(crate) specificity: (u32, u32, u32),
    /// Optional target pseudo-element (`::before`, `::after`, `::marker`, etc.).
    pub(crate) pseudo_element: Option<PseudoElementKind>,
}

/// Parse a comma-separated CSS selector list, skipping invalid entries.
#[cfg(test)]
use super::selector_match::matches_selector_str;
pub(crate) use super::selector_match::{
    selector_list_matches, selector_list_matches_with_scope,
    selector_list_matches_with_scope_and_state, selector_list_uses_focus,
};

pub(crate) fn parse_selector_list(src: &str) -> SelectorList {
    let mut selectors = Vec::new();
    for raw in split_selector_list(src) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(sel) = parse_selector(trimmed, 0) {
            selectors.push(sel);
        }
    }
    SelectorList { selectors }
}

/// Parse a comma-separated CSS selector list strictly for DOM APIs.
pub(crate) fn parse_selector_list_strict(src: &str) -> Result<SelectorList, ()> {
    let preprocessed: std::borrow::Cow<'_, str> = if src.contains('\0') {
        std::borrow::Cow::Owned(src.replace('\0', "\u{FFFD}"))
    } else {
        std::borrow::Cow::Borrowed(src)
    };
    let trimmed = preprocessed.trim();
    if trimmed.is_empty() {
        return Err(());
    }
    let mut selectors = Vec::new();
    for raw in split_selector_list(trimmed) {
        let part = raw.trim();
        if part.is_empty() {
            return Err(());
        }
        selectors.push(parse_selector(part, 0).ok_or(())?);
    }
    if selectors.is_empty() {
        return Err(());
    }
    Ok(SelectorList { selectors })
}

pub(super) fn split_selector_list(src: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut bracket_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for (idx, ch) in src.char_indices() {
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
            '[' => bracket_depth = bracket_depth.saturating_add(1),
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            '(' => paren_depth = paren_depth.saturating_add(1),
            ')' => paren_depth = paren_depth.saturating_sub(1),
            ',' if bracket_depth == 0 && paren_depth == 0 => {
                parts.push(&src[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&src[start..]);
    parts
}

fn add_spec(a: (u32, u32, u32), b: (u32, u32, u32)) -> (u32, u32, u32) {
    (
        a.0.saturating_add(b.0),
        a.1.saturating_add(b.1),
        a.2.saturating_add(b.2),
    )
}

pub(super) fn max_list_spec(list: &[Selector]) -> (u32, u32, u32) {
    list.iter()
        .map(|s| s.specificity)
        .max()
        .unwrap_or((0, 0, 0))
}

pub(super) fn parse_selector(src: &str, depth: usize) -> Option<Selector> {
    parse_selector_with_pe(src, depth, true)
}

struct SelectorParseState {
    parts: Vec<(Option<Combinator>, CompoundSelector)>,
    current: CompoundSelector,
    has_part: bool,
    last_pe: Option<ParsedPseudoElem>,
    pending_comb: Option<Combinator>,
    spec: (u32, u32, u32),
}

enum SelectorStep {
    Done,
    Invalid,
    Skip,
    Delta((u32, u32, u32)),
}

fn parse_selector_with_pe(src: &str, depth: usize, allow_pe: bool) -> Option<Selector> {
    let mut hit_depth = false;
    parse_selector_with_pe_inner(src, depth, allow_pe, &mut hit_depth)
}

pub(super) fn parse_selector_with_pe_inner(
    src: &str,
    depth: usize,
    allow_pe: bool,
    hit_depth: &mut bool,
) -> Option<Selector> {
    if depth > MAX_SELECTOR_DEPTH {
        *hit_depth = true;
        return None;
    }
    let mut parser = Parser::new(src);
    let mut st = SelectorParseState {
        parts: Vec::new(),
        current: CompoundSelector::default(),
        has_part: false,
        last_pe: None,
        pending_comb: None,
        spec: (0u32, 0u32, 0u32),
    };

    loop {
        match parse_selector_token(&mut parser, &mut st, allow_pe, depth, hit_depth) {
            SelectorStep::Done => break,
            SelectorStep::Invalid => return None,
            SelectorStep::Skip => {}
            SelectorStep::Delta(delta) => {
                st.spec = add_spec(st.spec, delta);
                st.has_part = true;
            }
        }
    }

    finalize_selector(st.parts, st.current, st.has_part, st.pending_comb, st.spec)
}

impl SelectorParseState {
    fn flush(&mut self) -> bool {
        flush_checked(
            &mut self.pending_comb,
            &mut self.parts,
            &mut self.current,
            &mut self.has_part,
            &mut self.last_pe,
        )
        .is_some()
    }
}

fn parse_selector_token(
    parser: &mut Parser<'_>,
    st: &mut SelectorParseState,
    allow_pe: bool,
    depth: usize,
    hit_depth: &mut bool,
) -> SelectorStep {
    let Ok(tok) = parser.next_including_whitespace() else {
        return SelectorStep::Done;
    };
    let delta = match tok {
        Token::WhiteSpace(_) => {
            if st.has_part && st.pending_comb.is_none() {
                st.pending_comb = Some(Combinator::Descendant);
            }
            return SelectorStep::Skip;
        }
        Token::Delim(c @ ('>' | '+' | '~')) => {
            let kind = match c {
                '>' => Combinator::Child,
                '+' => Combinator::NextSibling,
                _ => Combinator::SubsequentSibling,
            };
            let Some(comb) = upgrade_combinator(st.has_part, st.pending_comb, kind) else {
                return SelectorStep::Invalid;
            };
            st.pending_comb = comb;
            return SelectorStep::Skip;
        }
        Token::Ident(tag)
            if !has_non_printable(tag) && !(st.has_part && st.pending_comb.is_none()) =>
        {
            let tag = tag.to_ascii_lowercase();
            if !st.flush() {
                return SelectorStep::Invalid;
            }
            st.current.tag = Some(tag);
            (0, 0, 1)
        }
        Token::Delim('*') => {
            if !st.flush() {
                return SelectorStep::Invalid;
            }
            (0, 0, 0)
        }
        Token::Delim('&') => {
            if !st.flush() {
                return SelectorStep::Invalid;
            }
            st.current.pseudos.push(PseudoClass::Scope);
            (0, 1, 0)
        }
        Token::IDHash(id) | Token::Hash(id) if !has_non_printable(id) => {
            let id = id.to_string();
            if !st.flush() {
                return SelectorStep::Invalid;
            }
            st.current.id = Some(id);
            (1, 0, 0)
        }
        Token::Delim('.') => {
            if !st.flush() {
                return SelectorStep::Invalid;
            }
            let Ok(Token::Ident(cls)) = parser.next_including_whitespace() else {
                return SelectorStep::Invalid;
            };
            if has_non_printable(cls) {
                return SelectorStep::Invalid;
            }
            st.current.classes.push(cls.to_string());
            (0, 1, 0)
        }
        Token::SquareBracketBlock => {
            if !st.flush() {
                return SelectorStep::Invalid;
            }
            let Some(attr) = parser
                .parse_nested_block(parse_attr_selector)
                .ok()
                .flatten()
            else {
                return SelectorStep::Invalid;
            };
            st.current.attrs.push(attr);
            (0, 1, 0)
        }
        Token::Colon => {
            let Some(d) = parse_colon_selector_step(parser, st, allow_pe, depth, hit_depth) else {
                return SelectorStep::Invalid;
            };
            d
        }
        _ => return SelectorStep::Invalid,
    };
    SelectorStep::Delta(delta)
}

fn parse_colon_selector_step(
    parser: &mut Parser<'_>,
    st: &mut SelectorParseState,
    allow_pe: bool,
    depth: usize,
    hit_depth: &mut bool,
) -> Option<(u32, u32, u32)> {
    if st.pending_comb.is_some() {
        if st.last_pe.is_some() {
            return None;
        }
        st.parts
            .push((st.pending_comb.take(), std::mem::take(&mut st.current)));
        st.last_pe = None;
    }
    parse_pseudo_selector(
        parser,
        &mut st.current,
        &mut st.last_pe,
        allow_pe,
        depth,
        hit_depth,
    )
}

fn finalize_selector(
    mut parts: Vec<(Option<Combinator>, CompoundSelector)>,
    current: CompoundSelector,
    has_part: bool,
    pending_comb: Option<Combinator>,
    spec: (u32, u32, u32),
) -> Option<Selector> {
    if matches!(
        pending_comb,
        Some(Combinator::Child | Combinator::NextSibling | Combinator::SubsequentSibling)
    ) {
        return None;
    }
    if has_part {
        parts.push((None, current));
    }
    let (_, subject) = parts.pop()?;
    let pseudo_element = subject.pseudo_element;
    let mut links = Vec::with_capacity(parts.len());
    for (comb_opt, mut compound) in parts.into_iter().rev() {
        if compound.pseudo_element.is_some() {
            compound.never_match = true;
        }
        links.push((comb_opt.unwrap_or(Combinator::Descendant), compound));
    }
    Some(Selector {
        subject,
        links,
        specificity: spec,
        pseudo_element,
    })
}

fn flush_checked(
    pending_comb: &mut Option<Combinator>,
    parts: &mut Vec<(Option<Combinator>, CompoundSelector)>,
    current: &mut CompoundSelector,
    has_part: &mut bool,
    last_pe: &mut Option<ParsedPseudoElem>,
) -> Option<()> {
    if last_pe.is_some() {
        return None;
    }
    if let Some(comb) = pending_comb.take() {
        parts.push((Some(comb), std::mem::take(current)));
        *has_part = false;
        *last_pe = None;
    }
    Some(())
}

fn upgrade_combinator(
    has_part: bool,
    pending_comb: Option<Combinator>,
    comb: Combinator,
) -> Option<Option<Combinator>> {
    if !has_part
        || matches!(
            pending_comb,
            Some(Combinator::Child | Combinator::NextSibling | Combinator::SubsequentSibling)
        )
    {
        return None;
    }
    Some(Some(comb))
}

fn parse_attr_selector(parser: &mut Parser<'_>) -> Result<Option<AttrSelector>, ParseError<()>> {
    parser.skip_whitespace();
    let name = match parser.next()? {
        Token::Ident(n) if !has_non_printable(n) => n.to_ascii_lowercase(),
        _ => return Ok(None),
    };
    parser.skip_whitespace();
    let op = match parser.next() {
        Err(_) => {
            if parser.expect_exhausted().is_err() {
                return Ok(None);
            }
            return Ok(Some(AttrSelector {
                name,
                op: AttrOp::Exists,
                value: None,
                case_insensitive: false,
            }));
        }
        Ok(Token::Delim('=')) => AttrOp::Equals,
        Ok(Token::IncludeMatch) => AttrOp::Includes,
        Ok(Token::DashMatch) => AttrOp::DashMatch,
        Ok(Token::PrefixMatch) => AttrOp::Prefix,
        Ok(Token::SuffixMatch) => AttrOp::Suffix,
        Ok(Token::SubstringMatch) => AttrOp::Substring,
        Ok(_) => return Ok(None),
    };
    parser.skip_whitespace();
    let value = match parser.next() {
        Ok(Token::Ident(v)) | Ok(Token::QuotedString(v)) => v.to_string(),
        _ => return Ok(None),
    };
    parser.skip_whitespace();
    let case_insensitive = match parser.next() {
        Ok(Token::Ident(flag)) if flag.eq_ignore_ascii_case("i") => true,
        Ok(Token::Ident(flag)) if flag.eq_ignore_ascii_case("s") => false,
        Err(_) => false,
        Ok(_) => return Ok(None),
    };
    Ok(Some(AttrSelector {
        name,
        op,
        value: Some(value),
        case_insensitive,
    }))
}

fn parse_pseudo_selector(
    parser: &mut Parser<'_>,
    current: &mut CompoundSelector,
    last_pe: &mut Option<ParsedPseudoElem>,
    allow_pe: bool,
    depth: usize,
    hit_depth: &mut bool,
) -> Option<(u32, u32, u32)> {
    let fn_name = match parser.next_including_whitespace() {
        Ok(Token::Colon) => None,
        Ok(Token::Ident(name)) => {
            if has_non_printable(name) {
                return None;
            }
            let lower = name.to_ascii_lowercase();
            if let Some(kind) = PseudoElementKind::parse_legacy_single_colon(&lower) {
                let pe = ParsedPseudoElem::from_name(&lower);
                if !allow_pe || !check_pseudo_elem_transition(*last_pe, pe) {
                    return None;
                }
                *last_pe = Some(pe);
                current.pseudo_element = Some(kind);
                return Some((0, 0, 1));
            }
            if !check_pseudo_class_after_pe(*last_pe, &lower) {
                return None;
            }
            return parse_simple_pseudo(&lower, current);
        }
        Ok(Token::Function(name)) => {
            if has_non_printable(name) {
                return None;
            }
            let lower = name.to_ascii_lowercase();
            if !check_pseudo_class_after_pe(*last_pe, &lower) {
                return None;
            }
            Some(lower)
        }
        _ => return None,
    };
    if let Some(name) = fn_name {
        return parse_functional_pseudo(&name, parser, current, depth, hit_depth);
    }
    if !allow_pe {
        return None;
    }
    parse_double_colon_pseudo_elem(parser, current, last_pe)
}

fn parse_double_colon_pseudo_elem(
    parser: &mut Parser<'_>,
    current: &mut CompoundSelector,
    last_pe: &mut Option<ParsedPseudoElem>,
) -> Option<(u32, u32, u32)> {
    match parser.next_including_whitespace() {
        Ok(Token::Ident(name)) => {
            if has_non_printable(name) || name.eq_ignore_ascii_case("scroll-button") {
                return None;
            }
            let pe = ParsedPseudoElem::from_name(name);
            if !check_pseudo_elem_transition(*last_pe, pe) {
                return None;
            }
            *last_pe = Some(pe);
            if let Some(kind) = PseudoElementKind::parse(name) {
                current.pseudo_element = Some(kind);
            } else {
                let lower = name.to_ascii_lowercase();
                if is_known_pseudo_element(&lower) || lower.starts_with("-webkit-") {
                    current.never_match = true;
                } else {
                    return None;
                }
            }
        }
        Ok(Token::Function(name)) => {
            if has_non_printable(name) {
                return None;
            }
            if name.eq_ignore_ascii_case("highlight") {
                if !check_pseudo_elem_transition(*last_pe, ParsedPseudoElem::Highlight) {
                    return None;
                }
                let valid = parser
                    .parse_nested_block(|nested| {
                        nested.skip_whitespace();
                        let ok =
                            matches!(nested.next(), Ok(Token::Ident(id)) if !has_non_printable(id));
                        nested.skip_whitespace();
                        Ok::<_, ParseError<()>>(ok && nested.is_exhausted())
                    })
                    .unwrap_or(false);
                if !valid {
                    return None;
                }
                *last_pe = Some(ParsedPseudoElem::Highlight);
            } else if name.eq_ignore_ascii_case("part") {
                if !check_pseudo_elem_transition(*last_pe, ParsedPseudoElem::Part) {
                    return None;
                }
                let valid = parser
                    .parse_nested_block(|nested| {
                        let mut count = 0usize;
                        loop {
                            nested.skip_whitespace();
                            if nested.is_exhausted() {
                                break;
                            }
                            if !matches!(nested.next(), Ok(Token::Ident(id)) if !has_non_printable(id))
                            {
                                return Ok::<_, ParseError<()>>(false);
                            }
                            count += 1;
                        }
                        Ok::<_, ParseError<()>>(count > 0)
                    })
                    .unwrap_or(false);
                if !valid {
                    return None;
                }
                *last_pe = Some(ParsedPseudoElem::Part);
            } else if name.eq_ignore_ascii_case("scroll-button") {
                if !parse_scroll_button_pseudo(parser, last_pe) {
                    return None;
                }
            } else {
                let lower = name.to_ascii_lowercase();
                if (!is_known_functional_pseudo_element(&lower) && !lower.starts_with("-webkit-"))
                    || !check_pseudo_elem_transition(*last_pe, ParsedPseudoElem::Other)
                {
                    return None;
                }
                let _ = parser.parse_nested_block(|nested| {
                    while nested.next().is_ok() {}
                    Ok::<_, ParseError<()>>(())
                });
                *last_pe = Some(ParsedPseudoElem::Other);
            }
            current.never_match = true;
        }
        _ => return None,
    }
    Some((0, 0, 1))
}

fn is_known_pseudo_element(name: &str) -> bool {
    matches!(
        name,
        "after"
            | "before"
            | "first-line"
            | "first-letter"
            | "selection"
            | "placeholder"
            | "marker"
            | "backdrop"
            | "file-selector-button"
            | "target-text"
            | "spelling-error"
            | "grammar-error"
            | "cue"
            | "cue-region"
            | "details-content"
            | "search-text"
            | "checkmark"
            | "picker-icon"
            | "view-transition"
            | "view-transition-group"
            | "view-transition-image-pair"
            | "view-transition-old"
            | "view-transition-new"
            | "scroll-marker"
            | "scroll-marker-group"
    )
}

fn is_known_functional_pseudo_element(name: &str) -> bool {
    matches!(
        name,
        "part"
            | "slotted"
            | "cue"
            | "cue-region"
            | "highlight"
            | "view-transition-group"
            | "view-transition-image-pair"
            | "view-transition-old"
            | "view-transition-new"
            | "picker"
            | "scroll-button"
    )
}

pub(super) fn is_known_pseudo_class(name: &str) -> bool {
    matches!(
        name,
        "link"
            | "visited"
            | "any-link"
            | "local-link"
            | "target"
            | "target-within"
            | "focus-visible"
            | "focus-within"
            | "valid"
            | "invalid"
            | "user-valid"
            | "user-invalid"
            | "required"
            | "optional"
            | "read-only"
            | "read-write"
            | "in-range"
            | "out-of-range"
            | "default"
            | "autofill"
            | "defined"
            | "host"
            | "open"
            | "closed"
            | "fullscreen"
            | "picture-in-picture"
            | "playing"
            | "paused"
            | "seeking"
            | "buffering"
            | "stalled"
            | "muted"
            | "volume-locked"
            | "blank"
            | "current"
            | "past"
            | "future"
            | "heading"
    )
}

pub(super) fn is_known_functional_pseudo_class(name: &str) -> bool {
    matches!(
        name,
        "dir" | "state" | "host" | "host-context" | "nth-col" | "nth-last-col" | "heading"
    )
}

pub(super) use super::selector_pseudo::{
    is_placeholder_shown, parse_functional_pseudo, parse_simple_pseudo,
};

#[cfg(test)]
mod tests {
    use crate::dom::{SlabDom, parse_html_chunked};

    use super::*;

    fn slot_by_id(dom: &SlabDom, id: &str) -> u32 {
        for idx in 0..dom.len() as u32 {
            if let Some(slot) = dom.get(idx)
                && slot.attr("id") == Some(id)
            {
                return idx;
            }
        }
        panic!("missing element id={id}");
    }

    #[test]
    fn combinators_match_accurately() {
        let html = r#"<div id="root">
            <section id="sec">
                <p id="p1" class="a">one</p>
                <span id="s1">two</span>
                <p id="p2" class="b">three</p>
                <div id="nested"><p id="p3" class="a">four</p></div>
            </section>
        </div>"#;
        let dom = parse_html_chunked(html);
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p1"), "#sec > p"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p3"), "#sec > p"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p3"), "#sec p"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "s1"), "p + span"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p2"), "p + p"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p2"), "p.a ~ p.b"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p1"), "p.a ~ p.b"),
            Ok(false)
        );
    }

    #[test]
    fn attribute_operators_and_case_flags() {
        let html = r#"<a id="link"
            href="https://Example.COM/docs/guide.pdf"
            lang="en-US"
            rel="noopener noreferrer"
            data-code="ABC-123"
            data-empty="">x</a>"#;
        let dom = parse_html_chunked(html);
        let id = slot_by_id(&dom, "link");
        assert_eq!(matches_selector_str(&dom, id, "[href]"), Ok(true));
        assert_eq!(matches_selector_str(&dom, id, "[missing]"), Ok(false));
        assert_eq!(matches_selector_str(&dom, id, "[lang|=\"en\"]"), Ok(true));
        assert_eq!(matches_selector_str(&dom, id, "[lang|=\"fr\"]"), Ok(false));
        assert_eq!(
            matches_selector_str(&dom, id, "[rel~=\"noopener\"]"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, id, "[rel~=\"noopen\"]"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, id, "[href^=\"https://\"]"),
            Ok(true)
        );
        assert_eq!(matches_selector_str(&dom, id, "[href$=\".pdf\"]"), Ok(true));
        assert_eq!(
            matches_selector_str(&dom, id, "[href*=\"example.com\" i]"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, id, "[href*=\"example.com\" s]"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, id, "[data-code=\"abc-123\" i]"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, id, "[data-empty=\"\"]"),
            Ok(true)
        );
    }

    #[test]
    fn pseudo_classes_and_specificity() {
        let html = r#"<ul id="list">
            <li id="i1" class="lead">1</li>
            <li id="i2">2</li>
            <li id="i3" class="skip">3</li>
            <li id="i4"></li>
        </ul>"#;
        let dom = parse_html_chunked(html);
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i1"), "li:first-child"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i2"), "li:first-child"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i4"), "li:last-child"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i4"), "li:empty"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i2"), "li:empty"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i1"), "li:nth-child(odd)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i2"), "li:nth-child(even)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i3"), "li:nth-child(2n+1)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i1"), ":is(.lead, #i4)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i2"), ":where(.lead, #i4)"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i2"), "li:not(.skip)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i3"), "li:not(.skip)"),
            Ok(false)
        );

        let is_sel = parse_selector_list(":is(#a, .b, div)").selectors;
        assert_eq!(is_sel[0].specificity, (1, 0, 0));
        let where_sel = parse_selector_list(":where(#a, .b, div)").selectors;
        assert_eq!(where_sel[0].specificity, (0, 0, 0));
        let not_sel = parse_selector_list("li:not(.skip, #x)").selectors;
        assert_eq!(not_sel[0].specificity, (1, 0, 1));
    }

    #[test]
    fn has_relational_selector_matches_descendants_children_and_siblings() {
        let html = r#"<div id="wrap">
            <article id="card"><h2 id="title">Hi</h2><div id="body"><img id="pic" /></div></article>
            <p id="after-card" class="lead">next</p>
            <span id="later">later</span>
            <article id="empty-card"><p>text only</p></article>
        </div>"#;
        let dom = parse_html_chunked(html);
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "card"), "article:has(img)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "card"), "article:has(> h2)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "card"), "article:has(> img)"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "card"), "article:has(+ p.lead)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "card"), "article:has(~ span#later)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "empty-card"), "article:has(img)"),
            Ok(false)
        );
    }

    #[test]
    fn deep_selector_nesting_hits_depth_cap() {
        let mut deep = String::new();
        for _ in 0..(MAX_SELECTOR_DEPTH + 4) {
            deep.push_str(":is(");
        }
        deep.push_str("div");
        for _ in 0..(MAX_SELECTOR_DEPTH + 4) {
            deep.push(')');
        }
        assert!(parse_selector_list_strict(&deep).is_err());
    }

    #[test]
    fn rejects_malformed_selectors() {
        assert!(parse_selector_list_strict("div > > p").is_err());
        assert!(parse_selector_list_strict("div + ~ p").is_err());
        assert!(parse_selector_list_strict("[href foo bar]").is_err());
        assert!(parse_selector_list_strict(":is()").is_err());
        assert!(parse_selector_list_strict(":where( , )").is_err());
        assert!(parse_selector_list_strict(":not()").is_err());
        assert!(parse_selector_list_strict(".a[x]div").is_err());
        assert!(parse_selector_list_strict("::gibberish").is_err());
        assert!(parse_selector_list_strict(":gibberish").is_err());
        assert!(parse_selector_list_strict(":gibberish(foo)").is_err());
        assert!(parse_selector_list_strict("::gibberish(foo)").is_err());
    }

    #[test]
    fn accepts_known_and_webkit_pseudo_selectors() {
        let valid = [
            "::before",
            "::after",
            "::first-line",
            "::first-letter",
            "::selection",
            "::placeholder",
            "::marker",
            "::backdrop",
            "::file-selector-button",
            "::part(btn)",
            "::slotted(span)",
            "::cue",
            "::target-text",
            "::highlight(search)",
            "::view-transition",
            "::view-transition-group(root)",
            "::details-content",
            "::search-text",
            "::spelling-error",
            "::grammar-error",
            ":before",
            ":after",
            ":first-line",
            ":first-letter",
            ":link",
            ":visited",
            ":focus-visible",
            ":dir(rtl)",
            "::-webkit-foobar",
            "::-webkit-scrollbar",
            "::-webkit-inner-spin-button",
            "::-webkit-custom-fn(arg)",
        ];
        for sel in valid {
            assert!(
                parse_selector_list_strict(sel).is_ok(),
                "expected valid selector: {sel}"
            );
        }
    }

    #[test]
    fn matching_step_budget_prevents_exponential_backtracking() {
        let mut html = String::new();
        for _ in 0..24 {
            html.push_str("<div>");
        }
        html.push_str("<span id=\"t\"></span>");
        for _ in 0..24 {
            html.push_str("</div>");
        }
        let dom = parse_html_chunked(&html);
        let sel = "a div div div div div div div span";
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "t"), sel),
            Ok(false)
        );
    }

    #[test]
    fn root_and_detached_elements_do_not_match_structural_child_pseudos() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="only"></div></body></html>"#);
        let html_slot = (0..dom.len() as u32)
            .find(|&idx| dom.get(idx).and_then(|s| s.tag()) == Some("html"))
            .expect("html element");
        assert_eq!(
            matches_selector_str(&dom, html_slot, ":first-child"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, html_slot, ":last-child"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, html_slot, ":only-child"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, html_slot, ":first-of-type"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, html_slot, ":nth-child(1)"),
            Ok(false)
        );
        assert_eq!(matches_selector_str(&dom, html_slot, ":root"), Ok(true));

        let detached = dom.alloc_slot(
            crate::dom::NodeKind::Element {
                tag: "div".to_owned(),
            },
            Vec::new(),
        );
        assert_eq!(
            matches_selector_str(&dom, detached, ":first-child"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, detached, ":last-child"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, detached, ":only-child"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "only"), ":only-child"),
            Ok(true)
        );
    }

    #[test]
    fn of_type_and_nth_last_structural_pseudos() {
        let html = r#"<div id="box">
            <p id="p1">1</p>
            <span id="s1">a</span>
            <p id="p2">2</p>
            <p id="p3">3</p>
        </div>"#;
        let dom = parse_html_chunked(html);
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p1"), "p:first-of-type"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p2"), "p:first-of-type"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p3"), "p:last-of-type"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "s1"), "span:only-of-type"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p1"), "p:only-of-type"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "s1"), ":only-child"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p2"), "p:nth-last-child(2)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p2"), "p:nth-of-type(2)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p1"), "p:nth-last-of-type(3)"),
            Ok(true)
        );
    }

    #[test]
    fn lang_pseudo_matches_prefix_and_ancestors() {
        let html = r#"<div lang="en-GB">
            <p id="gb">hello</p>
            <span id="fr" lang="fr">bonjour</span>
            <em id="none" lang="">?</em>
        </div>"#;
        let dom = parse_html_chunked(html);
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "gb"), ":lang(en)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "gb"), r#":lang("EN-gb")"#),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "gb"), ":lang(e)"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "fr"), ":lang(fr)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "fr"), ":lang(en)"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "none"), ":lang(en)"),
            Ok(false)
        );
    }

    #[test]
    fn enabled_and_disabled_match_form_controls_only() {
        let html = r#"<div>
            <div id="plain"></div>
            <input id="inp-en" type="text" />
            <input id="inp-dis" type="text" disabled />
            <button id="btn-en">ok</button>
            <fieldset disabled>
                <legend><input id="in-legend" type="text" /></legend>
                <button id="in-fs">nope</button>
            </fieldset>
        </div>"#;
        let dom = parse_html_chunked(html);
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "plain"), ":enabled"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "plain"), ":disabled"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "inp-en"), ":enabled"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "inp-en"), ":disabled"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "inp-dis"), ":disabled"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "btn-en"), ":enabled"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "in-legend"), ":enabled"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "in-fs"), ":disabled"),
            Ok(true)
        );
    }

    #[test]
    fn heading_pseudo_classes_accepted_without_syntax_error() {
        let dom = parse_html_chunked(r#"<div><h2 id="h">Title</h2></div>"#);
        let h = slot_by_id(&dom, "h");
        assert_eq!(matches_selector_str(&dom, h, ":heading"), Ok(false));
        assert_eq!(matches_selector_str(&dom, h, ":heading(2)"), Ok(false));
        assert_eq!(matches_selector_str(&dom, h, ":heading(1, 2)"), Ok(false));
    }

    #[test]
    fn forgiving_is_and_where_drop_invalid_comma_blocks() {
        let dom = parse_html_chunked(r#"<div id="target" class="b c"></div>"#);
        let target = slot_by_id(&dom, "target");
        for pseudo in ["is", "where"] {
            for invalid in [
                ":unknown-pseudo(1, .b, .c)",
                ":unknown-pseudo(.b, .c, .b)",
                ":unknown-pseudo(.b, .c) .b",
                ".x[a, .b, .c]",
            ] {
                let sel = format!(":{pseudo}({invalid})");
                assert_eq!(
                    matches_selector_str(&dom, target, &sel),
                    Ok(false),
                    "{sel} must parse forgivingly and not match"
                );
            }
            let mixed = format!(":{pseudo}(:unknown-pseudo(1, .x), .b)");
            assert_eq!(
                matches_selector_str(&dom, target, &mixed),
                Ok(true),
                "{mixed} must still match valid branch"
            );
        }
        assert_eq!(
            matches_selector_str(&dom, target, ":not(:unknown-pseudo(1, .b, .c))"),
            Err(())
        );
    }

    #[test]
    fn highlight_pseudo_elements_parse_strictly() {
        assert!(parse_selector_list_strict("::highlight(foo)").is_ok());
        assert!(parse_selector_list_strict("::target-text").is_ok());
        assert!(parse_selector_list_strict("::spelling-error").is_ok());
        assert!(parse_selector_list_strict("::grammar-error").is_ok());
        assert!(parse_selector_list_strict("p::highlight(bar)").is_ok());
        assert!(parse_selector_list_strict("::highlight()").is_err());
        assert!(parse_selector_list_strict("::highlight(123)").is_err());
        assert!(parse_selector_list_strict("::highlight(a b)").is_err());
    }

    #[test]
    fn validates_scroll_button_pseudo_element() {
        for invalid in [
            "::scroll-button",
            "::scroll-button)",
            "::scroll-button(",
            "::scroll-button()",
            "::scroll-button('up')",
            "::scroll-button(up, down)",
            "::scroll-button(north)",
            "::scroll-button(5051)",
        ] {
            assert!(
                parse_selector_list_strict(invalid).is_err(),
                "must reject: {invalid}"
            );
        }
        assert!(parse_selector_list_strict("::scroll-button(up)").is_ok());
        assert!(parse_selector_list_strict("::scroll-button(*)").is_ok());
    }

    #[test]
    fn parses_top_level_nesting_selector_as_scope() {
        let sel = parse_selector_list_strict("&").expect("& valid");
        assert_eq!(sel.selectors.len(), 1);
        assert_eq!(sel.selectors[0].specificity, (0, 1, 0));
        assert!(matches!(
            sel.selectors[0].subject.pseudos.as_slice(),
            [PseudoClass::Scope]
        ));
        let child = parse_selector_list_strict("& > .foo").expect("& > .foo valid");
        assert_eq!(child.selectors.len(), 1);
        assert_eq!(child.selectors[0].links.len(), 1);
        assert!(parse_selector_list_strict("&div").is_err());
    }
}
