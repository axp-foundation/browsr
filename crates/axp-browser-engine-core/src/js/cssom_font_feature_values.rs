//! `@font-feature-values` (`CSSFontFeatureValuesRule`) parsing and canonical CSSOM serialization.

use ecmar::{EcmaResult, Handle, Vm};

use crate::js::ecmar_rt::{alloc_object, define_accessor, define_readonly_prop, js_str};
use crate::js::idl_core_ctors::core_iface_proto;

use super::cssom_rule_types::attach_rule_common;
use super::cssom_sheet::split_top_level_rules;

const BLOCK_ORDER: [&str; 7] = [
    "swash",
    "stylistic",
    "ornaments",
    "annotation",
    "character-variant",
    "styleset",
    "historical-forms",
];

/// Return `true` when `raw` starts with `@font-feature-values`.
pub(super) fn is_font_feature_values_rule(raw: &str) -> bool {
    let trimmed = raw.trim_start();
    let Some(rest) = trimmed.strip_prefix('@') else {
        return false;
    };
    let kw = rest
        .split(|c: char| c.is_ascii_whitespace() || c == '{')
        .next()
        .unwrap_or("");
    kw.eq_ignore_ascii_case("font-feature-values")
}

/// Build a `CSSFontFeatureValuesRule` JS object for `raw`.
pub(super) fn build_font_feature_values_rule(
    vm: &mut Vm,
    raw: &str,
    parent_sheet: Option<Handle>,
    parent_rule: Option<Handle>,
) -> EcmaResult<Handle> {
    let (font_family, css_text) = serialize_font_feature_values_rule(raw).unwrap_or_default();
    let iface = if core_iface_proto(vm, "CSSFontFeatureValuesRule").is_some() {
        "CSSFontFeatureValuesRule"
    } else {
        "CSSRule"
    };
    let obj = alloc_object(vm)?;
    attach_rule_common(vm, obj, iface, 0.0, parent_sheet, parent_rule)?;
    let ff = js_str(vm, &font_family)?;
    define_readonly_prop(vm, obj, "fontFamily", ff)?;
    define_accessor(
        vm,
        obj,
        "cssText",
        Some(Box::new(move |vm, _this, _| js_str(vm, &css_text))),
        None,
    )?;
    Ok(obj)
}

/// Parse and canonically serialize a `@font-feature-values` rule into `(font_family, css_text)`.
pub(super) fn serialize_font_feature_values_rule(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    let rest = trimmed.strip_prefix('@')?;
    let (prelude, body_plus) = rest.split_once('{')?;
    let body = body_plus.rsplit_once('}')?.0;
    let family_raw = prelude.get("font-feature-values".len()..)?.trim();
    let font_family = unescape_css_ident(family_raw);

    let mut font_display: Option<String> = None;
    let mut blocks: [Vec<(String, String)>; 7] = std::array::from_fn(|_| Vec::new());

    for item in split_top_level_rules(body) {
        let seg = item.trim();
        if seg.is_empty() {
            continue;
        }
        if let Some(after_at) = seg.strip_prefix('@') {
            let Some((blk_head, blk_body_plus)) = after_at.split_once('{') else {
                continue;
            };
            let Some((blk_body, _)) = blk_body_plus.rsplit_once('}') else {
                continue;
            };
            let kw = blk_head.trim().to_ascii_lowercase();
            let Some(slot_idx) = BLOCK_ORDER.iter().position(|&b| b == kw) else {
                continue;
            };
            parse_feature_block(kw.as_str(), blk_body, &mut blocks[slot_idx]);
        } else if let Some((k, v)) = seg.trim_end_matches(';').split_once(':')
            && k.trim().eq_ignore_ascii_case("font-display")
        {
            let dv = v.trim().to_ascii_lowercase();
            if matches!(
                dv.as_str(),
                "auto" | "block" | "swap" | "fallback" | "optional"
            ) {
                font_display = Some(dv);
            }
        }
    }

    let mut parts: Vec<String> = Vec::new();
    if let Some(fd) = font_display {
        parts.push(format!("font-display: {fd};"));
    }
    for (idx, kw) in BLOCK_ORDER.iter().enumerate() {
        if blocks[idx].is_empty() {
            continue;
        }
        let decls: Vec<String> = blocks[idx]
            .iter()
            .map(|(name, val)| format!("{name}: {val};"))
            .collect();
        parts.push(format!("@{kw} {{ {} }}", decls.join(" ")));
    }

    let css_text = if parts.is_empty() {
        format!("@font-feature-values {font_family} {{ }}")
    } else {
        format!(
            "@font-feature-values {font_family} {{ {} }}",
            parts.join(" ")
        )
    };
    Some((font_family, css_text))
}

fn parse_feature_block(kind: &str, body: &str, entries: &mut Vec<(String, String)>) {
    for decl in crate::css::split_declarations(body) {
        let Some((raw_name, raw_val)) = decl.trim().split_once(':') else {
            continue;
        };
        let name = unescape_css_ident(raw_name.trim());
        if name.is_empty() {
            continue;
        }
        let Some(val) = validate_feature_values(kind, raw_val) else {
            continue;
        };
        if let Some(existing) = entries.iter_mut().find(|(k, _)| k == &name) {
            existing.1 = val;
        } else {
            entries.push((name, val));
        }
    }
}

fn validate_feature_values(kind: &str, raw_val: &str) -> Option<String> {
    let mut nums = Vec::new();
    for tok in raw_val.split_ascii_whitespace() {
        if tok.starts_with('-') || tok.starts_with('+') {
            return None;
        }
        let n = tok.parse::<u32>().ok()?;
        nums.push(n.to_string());
    }
    let valid_len = match kind {
        "styleset" => !nums.is_empty(),
        "character-variant" => matches!(nums.len(), 1 | 2),
        _ => nums.len() == 1,
    };
    valid_len.then(|| nums.join(" "))
}

fn unescape_css_ident(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        let mut hex = String::new();
        while hex.len() < 6 && chars.peek().is_some_and(char::is_ascii_hexdigit) {
            if let Some(h) = chars.next() {
                hex.push(h);
            }
        }
        if !hex.is_empty() {
            if let Ok(code) = u32::from_str_radix(&hex, 16)
                && let Some(decoded) = char::from_u32(code)
            {
                out.push(decoded);
            }
            if chars.peek().is_some_and(char::is_ascii_whitespace) {
                chars.next();
            }
        } else if let Some(escaped) = chars.next() {
            out.push(escaped);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ser(body: &str) -> String {
        serialize_font_feature_values_rule(&format!("@font-feature-values Example {{ {body} }}"))
            .expect("serialized")
            .1
    }

    #[test]
    fn empty_rule_and_empty_blocks_serialize_canonically() {
        assert_eq!(
            ser("@swash {} @styleset {}"),
            "@font-feature-values Example { }"
        );
        assert_eq!(
            ser(
                "@annotation { } @styleset { a: 1; } @swash { } @ornaments { b: 2; } @stylistic { } @character-variant { }"
            ),
            "@font-feature-values Example { @ornaments { b: 2; } @styleset { a: 1; } }"
        );
    }

    #[test]
    fn orders_font_display_and_block_types() {
        assert_eq!(
            ser("@swash { pretty: 1; } font-display: swap;"),
            "@font-feature-values Example { font-display: swap; @swash { pretty: 1; } }"
        );
        assert_eq!(
            ser(
                "@styleset { a: 6; } @character-variant { a: 5 1; } @annotation { a: 4; } @ornaments { a: 3; } @stylistic { a: 2; } @swash { a: 1; }"
            ),
            "@font-feature-values Example { @swash { a: 1; } @stylistic { a: 2; } @ornaments { a: 3; } @annotation { a: 4; } @character-variant { a: 5 1; } @styleset { a: 6; } }"
        );
        assert_eq!(
            ser("@historical-forms { a: 1; } @styleset { b: 2; }"),
            "@font-feature-values Example { @styleset { b: 2; } @historical-forms { a: 1; } }"
        );
    }

    #[test]
    fn preserves_name_order_merges_blocks_skips_invalid_and_unescapes() {
        assert_eq!(
            ser("@styleset { z: 1; a: 2; m: 3; }"),
            "@font-feature-values Example { @styleset { z: 1; a: 2; m: 3; } }"
        );
        assert_eq!(
            ser("@styleset { a: 1; b: 2; a: 3; }"),
            "@font-feature-values Example { @styleset { a: 3; b: 2; } }"
        );
        assert_eq!(
            ser(
                "@swash { pretty: 0; cool: 2; } @styleset { other: 3; } @swash { pretty: 1; extra: 4; cool: 5; }"
            ),
            "@font-feature-values Example { @swash { pretty: 1; cool: 5; extra: 4; } @styleset { other: 3; } }"
        );
        assert_eq!(
            ser("@styleset { a: -1; b: 2; a: 3; b: -1; }"),
            "@font-feature-values Example { @styleset { b: 2; a: 3; } }"
        );
        assert_eq!(
            ser(r"@styleset { a: 1; A: 2; b: 3; \61: 4; }"),
            "@font-feature-values Example { @styleset { a: 4; A: 2; b: 3; } }"
        );
    }
}
