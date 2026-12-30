//! Real CSS cascade provenance tracer for pipeline inspection (`InspectStage::Cascade`).

use std::collections::HashMap;

use crate::dom::{NodeKind, SlabDom};

use super::at_rules::MediaEnv;
use super::declaration_split::split_declarations;
use super::rule_index::get_or_compile_ruleset;
use super::selector::{AttrOp, Combinator, CompoundSelector, PseudoClass, Selector, SelectorList};
use super::selector_match::selector_list_matches_with_scope_and_state;
use super::types::InteractionState;

/// Single traced CSS declaration with importance and cascade win/loss status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TracedCascadeDecl {
    /// Lowercase CSS property name.
    pub property: String,
    /// Declared CSS value text (without trailing `!important`).
    pub value: String,
    /// Whether the declaration carried `!important`.
    pub important: bool,
    /// Whether this declaration won the cascade for its property on the target element.
    pub won: bool,
}

/// Single traced rule (author stylesheet rule or inline `style` attribute) matching an element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TracedCascadeRule {
    /// DOM slot index of the matched element.
    pub node_id: u64,
    /// Pseudo-element selector suffix, if any (e.g. `"::before"`).
    pub pseudo: Option<String>,
    /// Cascade origin (`"user-agent"`, `"author"`, or `"inline"`).
    pub origin: &'static str,
    /// `@layer` rank label when declared inside a layer.
    pub layer: Option<String>,
    /// CSS specificity tuple `(id, class_attr_pseudo, type)`.
    pub specificity: (u32, u32, u32),
    /// Source-order index within the cascade.
    pub order: u32,
    /// Canonical matched selector text (`"style=\"...\""` for inline declarations).
    pub selector: String,
    /// Declarations contained in this rule, each marked `won: true` or `false`.
    pub declarations: Vec<TracedCascadeDecl>,
}

/// Trace all matched author and inline CSS rules for `dom` (optionally filtered to `node_filter`).
///
/// Reuses the real compiled ruleset and real selector matcher without mutating style state.
#[must_use]
pub fn trace_element_cascade(
    dom: &SlabDom,
    env: &MediaEnv,
    state: &InteractionState,
    node_filter: Option<u64>,
) -> Vec<TracedCascadeRule> {
    let compiled = get_or_compile_ruleset(dom, env, &[]);
    let mut out = Vec::new();
    let mut slots: Vec<u32> = dom
        .iter_slots()
        .filter(|s| matches!(s.kind, NodeKind::Element { .. }))
        .filter(|s| node_filter.is_none_or(|id| id == u64::from(s.slot_index)))
        .map(|s| s.slot_index)
        .collect();
    slots.sort_unstable();

    for slot_idx in slots {
        let mut elem_rules: Vec<(TracedCascadeRule, u8, Option<usize>)> = Vec::new();
        for rule in &compiled.rules {
            if rule.selector.pseudo_element.is_some() {
                continue;
            }
            let list = SelectorList {
                selectors: vec![(*rule.selector).clone()],
            };
            if !selector_list_matches_with_scope_and_state(dom, slot_idx, &list, None, state) {
                continue;
            }
            let declarations = rule
                .declarations
                .iter()
                .map(|d| TracedCascadeDecl {
                    property: d.property.to_ascii_lowercase(),
                    value: d.value.to_string(),
                    important: d.important,
                    won: false,
                })
                .collect::<Vec<_>>();
            if declarations.is_empty() {
                continue;
            }
            let layer = rule.layer_rank.map(|r| format!("layer#{r}"));
            elem_rules.push((
                TracedCascadeRule {
                    node_id: u64::from(slot_idx),
                    pseudo: None,
                    origin: "author",
                    layer,
                    specificity: rule.selector.specificity,
                    order: rule.order as u32,
                    selector: format_selector(&rule.selector),
                    declarations,
                },
                1,
                rule.layer_rank,
            ));
        }

        if let Some(inline_raw) = dom.get(slot_idx).and_then(|n| n.attr("style")) {
            let declarations = parse_inline_traced_decls(inline_raw);
            if !declarations.is_empty() {
                elem_rules.push((
                    TracedCascadeRule {
                        node_id: u64::from(slot_idx),
                        pseudo: None,
                        origin: "inline",
                        layer: None,
                        specificity: (1, 0, 0),
                        order: u32::MAX,
                        selector: format!("style=\"{inline_raw}\""),
                        declarations,
                    },
                    2,
                    None,
                ));
            }
        }

        mark_winning_declarations(&mut elem_rules);
        out.extend(elem_rules.into_iter().map(|(r, _, _)| r));
    }
    out
}

fn parse_inline_traced_decls(raw: &str) -> Vec<TracedCascadeDecl> {
    let mut decls = Vec::new();
    for part in split_declarations(raw) {
        let Some((prop, val_raw)) = part.split_once(':') else {
            continue;
        };
        let prop = prop.trim().to_ascii_lowercase();
        if prop.is_empty() {
            continue;
        }
        let val_trimmed = val_raw.trim();
        let (value, important) = if let Some(stripped) = val_trimmed
            .strip_suffix("important")
            .and_then(|s| s.trim_end().strip_suffix('!'))
        {
            (stripped.trim().to_owned(), true)
        } else {
            (val_trimmed.to_owned(), false)
        };
        decls.push(TracedCascadeDecl {
            property: prop,
            value,
            important,
            won: false,
        });
    }
    decls
}

/// Cascade precedence key matching CSS Cascade 5 ordering.
type CascadeKey = (bool, u8, u8, usize, (u32, u32, u32), u32, usize);

fn mark_winning_declarations(rules: &mut [(TracedCascadeRule, u8, Option<usize>)]) {
    let mut winners: HashMap<String, (CascadeKey, usize, usize)> = HashMap::new();
    for (r_idx, (rule, origin_rank, layer_rank)) in rules.iter().enumerate() {
        for (d_idx, decl) in rule.declarations.iter().enumerate() {
            let (is_unlayered, layer_key) = match layer_rank {
                None => (u8::from(!decl.important), 0usize),
                Some(rank) if decl.important => (0u8, usize::MAX.saturating_sub(*rank)),
                Some(rank) => (0u8, *rank),
            };
            let key: CascadeKey = (
                decl.important,
                *origin_rank,
                is_unlayered,
                layer_key,
                rule.specificity,
                rule.order,
                d_idx,
            );
            match winners.get(&decl.property) {
                Some((best_key, _, _)) if *best_key >= key => {}
                _ => {
                    winners.insert(decl.property.clone(), (key, r_idx, d_idx));
                }
            }
        }
    }
    for (_, r_idx, d_idx) in winners.into_values() {
        if let Some((rule, _, _)) = rules.get_mut(r_idx)
            && let Some(decl) = rule.declarations.get_mut(d_idx)
        {
            decl.won = true;
        }
    }
}

/// Format a parsed [`Selector`] into canonical CSS selector text.
#[must_use]
pub fn format_selector(sel: &Selector) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(sel.links.len() + 1);
    let mut combinators: Vec<Combinator> = Vec::with_capacity(sel.links.len());
    for (comb, compound) in sel.links.iter().rev() {
        parts.push(format_compound(compound));
        combinators.push(*comb);
    }
    parts.push(format_compound(&sel.subject));
    let mut out = String::new();
    for (idx, part) in parts.iter().enumerate() {
        if idx > 0 {
            let sep = match combinators[idx - 1] {
                Combinator::Descendant => " ",
                Combinator::Child => " > ",
                Combinator::NextSibling => " + ",
                Combinator::SubsequentSibling => " ~ ",
            };
            out.push_str(sep);
        }
        out.push_str(part);
    }
    if let Some(pe) = sel.pseudo_element {
        out.push_str(&format!("::{pe:?}").to_ascii_lowercase());
    }
    out
}

fn format_compound(c: &CompoundSelector) -> String {
    let mut out = String::new();
    if let Some(tag) = &c.tag {
        out.push_str(tag);
    }
    if let Some(id) = &c.id {
        out.push('#');
        out.push_str(id);
    }
    for cls in &c.classes {
        out.push('.');
        out.push_str(cls);
    }
    for attr in &c.attrs {
        out.push('[');
        out.push_str(&attr.name);
        if let Some(val) = &attr.value {
            let op = match attr.op {
                AttrOp::Exists => "",
                AttrOp::Equals => "=",
                AttrOp::Includes => "~=",
                AttrOp::DashMatch => "|=",
                AttrOp::Prefix => "^=",
                AttrOp::Suffix => "$=",
                AttrOp::Substring => "*=",
            };
            out.push_str(op);
            out.push('"');
            out.push_str(val);
            out.push('"');
        }
        if attr.case_insensitive {
            out.push_str(" i");
        }
        out.push(']');
    }
    for pseudo in &c.pseudos {
        out.push_str(&format_pseudo(pseudo));
    }
    if out.is_empty() {
        out.push('*');
    }
    out
}

fn format_pseudo(pseudo: &PseudoClass) -> String {
    match pseudo {
        PseudoClass::Hover => ":hover".to_owned(),
        PseudoClass::Focus => ":focus".to_owned(),
        PseudoClass::FocusVisible => ":focus-visible".to_owned(),
        PseudoClass::FocusWithin => ":focus-within".to_owned(),
        PseudoClass::Active => ":active".to_owned(),
        PseudoClass::Checked => ":checked".to_owned(),
        PseudoClass::Default => ":default".to_owned(),
        PseudoClass::Disabled => ":disabled".to_owned(),
        PseudoClass::Enabled => ":enabled".to_owned(),
        PseudoClass::Required => ":required".to_owned(),
        PseudoClass::Optional => ":optional".to_owned(),
        PseudoClass::Valid => ":valid".to_owned(),
        PseudoClass::Invalid => ":invalid".to_owned(),
        PseudoClass::ReadOnly => ":read-only".to_owned(),
        PseudoClass::ReadWrite => ":read-write".to_owned(),
        PseudoClass::Indeterminate => ":indeterminate".to_owned(),
        PseudoClass::InRange => ":in-range".to_owned(),
        PseudoClass::OutOfRange => ":out-of-range".to_owned(),
        PseudoClass::PlaceholderShown => ":placeholder-shown".to_owned(),
        PseudoClass::PopoverOpen => ":popover-open".to_owned(),
        PseudoClass::Modal => ":modal".to_owned(),
        PseudoClass::Link => ":link".to_owned(),
        PseudoClass::Visited => ":visited".to_owned(),
        PseudoClass::Root => ":root".to_owned(),
        PseudoClass::FirstChild => ":first-child".to_owned(),
        PseudoClass::LastChild => ":last-child".to_owned(),
        PseudoClass::OnlyChild => ":only-child".to_owned(),
        PseudoClass::FirstOfType => ":first-of-type".to_owned(),
        PseudoClass::LastOfType => ":last-of-type".to_owned(),
        PseudoClass::OnlyOfType => ":only-of-type".to_owned(),
        PseudoClass::Empty => ":empty".to_owned(),
        PseudoClass::Not(list) => format!(
            ":not({})",
            list.iter()
                .map(format_selector)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        PseudoClass::Is(list) => format!(
            ":is({})",
            list.iter()
                .map(format_selector)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        PseudoClass::Where(list) => format!(
            ":where({})",
            list.iter()
                .map(format_selector)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        other => format!(":{other:?}").to_ascii_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::parse_html_chunked;

    #[test]
    fn trace_cascade_reports_real_specificity_important_and_winner() {
        let dom = parse_html_chunked(
            r#"<!doctype html><html><head><style>
                button { color: black; }
                .primary { color: blue; }
                #checkout { color: red !important; }
            </style></head><body>
                <button id="checkout" class="primary">Buy</button>
            </body></html>"#,
        );
        let btn_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("checkout"))
            .expect("button slot")
            .slot_index;
        let rules = trace_element_cascade(
            &dom,
            &MediaEnv::default(),
            &InteractionState::default(),
            Some(u64::from(btn_slot)),
        );
        assert_eq!(rules.len(), 3, "expected 3 matched rules, got {rules:?}");

        let find_rule = |sel: &str| {
            rules
                .iter()
                .find(|r| r.selector == sel)
                .unwrap_or_else(|| panic!("missing selector {sel} in {rules:?}"))
        };
        let r_btn = find_rule("button");
        assert_eq!(r_btn.specificity, (0, 0, 1));
        assert_eq!(r_btn.origin, "author");
        assert!(!r_btn.declarations[0].important);
        assert!(!r_btn.declarations[0].won);

        let r_cls = find_rule(".primary");
        assert_eq!(r_cls.specificity, (0, 1, 0));
        assert!(!r_cls.declarations[0].important);
        assert!(!r_cls.declarations[0].won);

        let r_id = find_rule("#checkout");
        assert_eq!(r_id.specificity, (1, 0, 0));
        assert!(r_id.declarations[0].important);
        assert!(r_id.declarations[0].won);
    }
}
