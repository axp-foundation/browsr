//! `@font-face` rules that a script added, for a layout in the middle of the script.

use std::borrow::Cow;

use crate::dom::{NO_NODE, SlabDom};
use crate::font_face::{
    FontFaceLoadState, FontFaceRegistry, FontFaceRule, FontFaceSrc, parse_font_face_rule,
};

pub(super) fn augment_dynamic_font_faces<'a>(
    dom: &SlabDom,
    base_url: Option<&str>,
    base_ff: &'a FontFaceRegistry,
) -> Cow<'a, FontFaceRegistry> {
    let style_slots = dom.style_slots();
    if style_slots.is_empty() {
        return Cow::Borrowed(base_ff);
    }
    let doc_slot = dom.document_slot();
    let mut reg = Cow::Borrowed(base_ff);
    for &slot_idx in style_slots {
        if !is_connected_active_style(dom, doc_slot, slot_idx) {
            continue;
        }
        let css = dom.text_content(slot_idx);
        if !contains_font_face_at_rule(&css) {
            continue;
        }
        for block in extract_font_face_blocks(&css) {
            let Some(mut rule) = parse_font_face_rule(block) else {
                continue;
            };
            if reg.contains_rule(&rule) {
                continue;
            }
            if let Some((bytes, font_id)) = find_loaded_face_by_url(base_ff, base_url, &rule) {
                rule.bytes = Some(bytes);
                rule.font_id = Some(font_id);
                rule.load_state = FontFaceLoadState::Loaded;
                reg.to_mut().register(rule);
            }
        }
    }
    reg
}

fn is_connected_active_style(dom: &SlabDom, doc_slot: u32, style_slot: u32) -> bool {
    if dom
        .get(style_slot)
        .is_some_and(|s| s.attr("disabled").is_some())
    {
        return false;
    }
    let mut cur = style_slot;
    for _ in 0..256 {
        let Some(slot) = dom.get(cur) else {
            return false;
        };
        if cur == doc_slot {
            return true;
        }
        if slot.parent == NO_NODE {
            return false;
        }
        cur = slot.parent;
    }
    false
}

fn contains_font_face_at_rule(css: &str) -> bool {
    css.as_bytes()
        .windows(10)
        .any(|w| w.eq_ignore_ascii_case(b"@font-face"))
}

fn extract_font_face_blocks(css: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let bytes = css.as_bytes();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i = i.saturating_add(2);
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i = css[i + 2..]
                .find("*/")
                .map_or(bytes.len(), |rel| i + 2 + rel + 2);
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            i += 1;
            continue;
        }
        if b == b'@'
            && bytes
                .get(i..i + 10)
                .is_some_and(|w| w.eq_ignore_ascii_case(b"@font-face"))
        {
            let mut j = i + 10;
            while let Some(&c) = bytes.get(j) {
                if c.is_ascii_whitespace() {
                    j += 1;
                } else {
                    break;
                }
            }
            if bytes.get(j) == Some(&b'{')
                && let Some(end) = find_closing_brace(css, j + 1)
            {
                blocks.push(&css[j + 1..end]);
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    blocks
}

fn find_closing_brace(css: &str, start: usize) -> Option<usize> {
    let bytes = css.as_bytes();
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i = i.saturating_add(2);
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i = css[i + 2..]
                .find("*/")
                .map_or(bytes.len(), |rel| i + 2 + rel + 2);
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'}' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn resolve_font_face_url(base_url: Option<&str>, raw: &str) -> String {
    let trimmed = raw.trim();
    if url::Url::parse(trimmed).is_ok() {
        return trimmed.to_owned();
    }
    base_url
        .and_then(|base| url::Url::parse(base).ok())
        .and_then(|base| base.join(trimmed).ok())
        .map_or_else(|| trimmed.to_owned(), |u| u.to_string())
}

fn find_loaded_face_by_url(
    base_ff: &FontFaceRegistry,
    base_url: Option<&str>,
    rule: &FontFaceRule,
) -> Option<(Vec<u8>, crate::fonts::FontId)> {
    for src in &rule.sources {
        let FontFaceSrc::Url { url, .. } = src else {
            continue;
        };
        let raw_target = url.trim();
        let resolved_target = resolve_font_face_url(base_url, raw_target);
        for loaded in base_ff.faces() {
            if loaded.load_state != FontFaceLoadState::Loaded {
                continue;
            }
            let (Some(bytes), Some(font_id)) = (loaded.bytes.as_ref(), loaded.font_id) else {
                continue;
            };
            let matches = loaded.sources.iter().any(|ls| {
                let FontFaceSrc::Url { url: lurl, .. } = ls else {
                    return false;
                };
                let lraw = lurl.trim();
                lraw == raw_target || resolve_font_face_url(base_url, lraw) == resolved_target
            });
            if matches {
                return Some((bytes.clone(), font_id));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn augment_dynamic_font_faces_registers_quoted_generic_from_loaded_url() {
        let dom = crate::dom::parse_html_chunked(
            r#"<html><head><style>@font-face { font-family: "serif"; src: local(Ahem), url('/fonts/Ahem.ttf'); }</style></head><body>00000</body></html>"#,
        );

        let mut base = FontFaceRegistry::new();
        assert!(base.register_from_block(
            r#"font-family: "Ahem"; src: url("https://example.test/fonts/Ahem.ttf");"#
        ));
        assert_eq!(
            base.mark_loaded_by_url(|u| u.ends_with("/fonts/Ahem.ttf"), &[0x01, 0x02]),
            1
        );

        let augmented =
            augment_dynamic_font_faces(&dom, Some("https://example.test/css-fonts/t.html"), &base);
        assert!(matches!(augmented, Cow::Owned(_)));
        assert_eq!(
            augmented.resolve_family_list_for_text("\"serif\"", 400, false, Some("00000")),
            Some([0x01u8, 0x02].as_slice())
        );
        assert!(
            augmented
                .resolve_family_list_for_text("serif", 400, false, Some("00000"))
                .is_none()
        );
    }

    #[test]
    fn augment_dynamic_font_faces_borrows_when_no_font_face_present() {
        let dom = crate::dom::parse_html_chunked(
            r#"<html><head><style>div { color: red; }</style></head><body></body></html>"#,
        );

        let base = FontFaceRegistry::new();
        let augmented = augment_dynamic_font_faces(&dom, None, &base);
        assert!(matches!(augmented, Cow::Borrowed(_)));
    }
}
