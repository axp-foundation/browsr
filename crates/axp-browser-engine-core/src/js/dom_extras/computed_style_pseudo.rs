//! Pseudo-element argument validation and highlight rule overlay for `getComputedStyle`.

use crate::css::{
    Color, ColorParseContext, parse_color_ext_with_context, parse_selector_list_strict,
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
        if matches!(lower.as_str(), "first-line" | "first-letter" | "marker") {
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

fn apply_pseudo_rules_for_target(
    dom: &SlabDom,
    target_slot: u32,
    pseudo: &str,
    sheets: &[String],
    highlight_ctx: ColorParseContext,
    data: &mut ComputedStyleData,
) {
    let is_first_line = pseudo == "::first-line";
    let is_first_letter = pseudo == "::first-letter";
    for css in sheets {
        let mut rest = css.as_str();
        while let Some(open) = rest.find('{') {
            let prelude = rest[..open].trim();
            let after_open = &rest[open + 1..];
            let Some(close) = after_open.find('}') else {
                break;
            };
            let body = &after_open[..close];
            rest = &after_open[close + 1..];
            let matched = prelude.split(',').any(|sel_part| {
                let Some(base) = strip_pseudo_suffix(sel_part, pseudo) else {
                    return false;
                };
                let target = if base.is_empty() { "*" } else { base };
                parse_selector_list_strict(target)
                    .is_ok_and(|list| selector_list_matches(dom, target_slot, &list))
            });
            if !matched {
                continue;
            }
            for decl in crate::css::split_declarations(body) {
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
                let serialized = if matches!(
                    prop.as_str(),
                    "color" | "background-color" | "text-decoration-color" | "caret-color"
                ) {
                    parse_color_ext_with_context(val, highlight_ctx)
                        .map(|c| {
                            format_color(Color {
                                r: c.r,
                                g: c.g,
                                b: c.b,
                                a: c.a,
                            })
                        })
                        .unwrap_or_else(|| val.to_owned())
                } else {
                    val.to_owned()
                };
                if !data.props.contains_key(&prop) {
                    data.ordered_keys.push(prop.clone());
                }
                data.props.insert(prop, serialized);
            }
        }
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
            if !data.props.contains_key(prop) {
                data.ordered_keys.push(prop.to_owned());
            }
            data.props.insert(prop.to_owned(), val.to_owned());
        }
    }
    let originating_color = data
        .props
        .get("color")
        .and_then(|c| parse_color_ext_with_context(c, ColorParseContext::default()));
    let highlight_ctx = ColorParseContext {
        current_color: originating_color,
        is_dark: false,
    };
    let mut sheets: Vec<String> = dom
        .style_slots()
        .iter()
        .map(|&s| dom.text_content(s))
        .collect();
    sheets.extend(adopted.iter().cloned());
    let targets = if is_highlight_pseudo(pseudo) {
        ancestor_chain_root_to_self(dom, slot)
    } else {
        vec![slot]
    };
    for target_slot in targets {
        apply_pseudo_rules_for_target(dom, target_slot, pseudo, &sheets, highlight_ctx, data);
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
}
