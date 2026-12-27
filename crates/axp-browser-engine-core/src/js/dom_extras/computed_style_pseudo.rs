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
            "selection" | "target-text" | "spelling-error" | "grammar-error"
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
        if matches!(
            lower.as_str(),
            "before" | "after" | "placeholder" | "backdrop" | "file-selector-button" | "cue"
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
        if matches!(lower.as_str(), "before" | "after") {
            return PseudoEltKind::Other;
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
        && matches!(pseudo, "::first-line" | "::first-letter")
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

pub(super) fn apply_highlight_pseudo_rules(
    dom: &SlabDom,
    slot: u32,
    pseudo: &str,
    adopted: &[String],
    data: &mut ComputedStyleData,
) {
    let is_first_line = pseudo == "::first-line";
    let is_first_letter = pseudo == "::first-letter";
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
    let mut sheets: Vec<String> = dom
        .style_slots()
        .iter()
        .map(|&s| dom.text_content(s))
        .collect();
    sheets.extend(adopted.iter().cloned());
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
                    .is_ok_and(|list| selector_list_matches(dom, slot, &list))
            });
            if !matched {
                continue;
            }
            for decl in body.split(';') {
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
                    parse_color_ext_with_context(val, ColorParseContext::default())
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
