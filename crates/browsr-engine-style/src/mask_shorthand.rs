//! Strict CSS Masking Level 1 `mask` shorthand parser and validator.

use super::background_props::{BackgroundImage, MaskSpec};
use super::background_props_parse::{
    parse_background_size, parse_single_background_image, parse_strict_position_tokens,
};
use super::flex_grid::split_top_level_whitespace;
use super::values::split_top_level_commas;

const MAX_MASK_LAYERS: usize = 16;

/// Parse CSS `mask` shorthand (`<mask-layer>#`) strictly per CSS Masking Level 1 §3.10.
///
/// Rejects duplicate components, invalid positions, malformed `/ <bg-size>` clauses,
/// background-attachment keywords (`scroll`/`fixed`/`local`), `margin-box`, and excess box tokens.
#[must_use]
pub(super) fn parse_mask_shorthand_strict(value: &str) -> Option<MaskSpec> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let layers = split_top_level_commas(trimmed);
    if layers.is_empty() || layers.len() > MAX_MASK_LAYERS {
        return None;
    }
    let mut images = Vec::with_capacity(layers.len());
    for layer in layers {
        images.push(parse_mask_layer(layer)?);
    }
    Some(MaskSpec { images })
}

fn is_geometry_box(lower: &str) -> bool {
    matches!(
        lower,
        "border-box" | "padding-box" | "content-box" | "fill-box" | "stroke-box" | "view-box"
    )
}

fn is_composite_op(lower: &str) -> bool {
    matches!(lower, "add" | "subtract" | "intersect" | "exclude")
}

fn is_mask_mode(lower: &str) -> bool {
    matches!(lower, "alpha" | "luminance" | "match-source")
}

fn is_repeat_kw(lower: &str) -> bool {
    matches!(
        lower,
        "repeat-x" | "repeat-y" | "repeat" | "space" | "round" | "no-repeat"
    )
}

fn is_position_or_length_token(lower: &str) -> bool {
    if matches!(lower, "left" | "right" | "top" | "bottom" | "center") {
        return true;
    }
    parse_strict_position_tokens(&[lower]).is_some()
}

fn split_mask_layer_tokens(raw_layer: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for piece in split_top_level_whitespace(raw_layer.trim()) {
        let mut depth = 0u32;
        let mut quote: Option<u8> = None;
        let mut start = 0usize;
        let bytes = piece.as_bytes();
        for (i, &b) in bytes.iter().enumerate() {
            if let Some(q) = quote {
                if b == q && bytes.get(i.wrapping_sub(1)) != Some(&b'\\') {
                    quote = None;
                }
                continue;
            }
            match b {
                b'\'' | b'"' => quote = Some(b),
                b'(' => depth = depth.saturating_add(1),
                b')' => depth = depth.saturating_sub(1),
                b'/' if depth == 0 => {
                    if start < i {
                        out.push(&piece[start..i]);
                    }
                    out.push("/");
                    start = i + 1;
                }
                _ => {}
            }
        }
        if start < piece.len() {
            out.push(&piece[start..]);
        }
    }
    out
}

fn parse_mask_layer(raw_layer: &str) -> Option<BackgroundImage> {
    let tokens = split_mask_layer_tokens(raw_layer);
    if tokens.is_empty() {
        return None;
    }
    let mut i = 0;
    let mut image: Option<BackgroundImage> = None;
    let mut has_pos = false;
    let mut has_repeat = false;
    let mut box_count = 0u8;
    let mut has_no_clip = false;
    let mut has_composite = false;
    let mut has_mode = false;

    while i < tokens.len() {
        let tok = tokens[i];
        let lower = tok.to_ascii_lowercase();
        if tok == "/" {
            return None;
        }
        if is_composite_op(&lower) {
            if has_composite {
                return None;
            }
            has_composite = true;
            i += 1;
            continue;
        }
        if is_mask_mode(&lower) {
            if has_mode {
                return None;
            }
            has_mode = true;
            i += 1;
            continue;
        }
        if is_geometry_box(&lower) {
            if box_count >= 2 || (has_no_clip && box_count >= 1) {
                return None;
            }
            box_count += 1;
            i += 1;
            continue;
        }
        if lower == "no-clip" {
            if has_no_clip || box_count >= 2 {
                return None;
            }
            has_no_clip = true;
            i += 1;
            continue;
        }
        if is_repeat_kw(&lower) {
            if has_repeat {
                return None;
            }
            i += consume_repeat_style(&tokens[i..])?;
            has_repeat = true;
            continue;
        }
        if is_position_or_length_token(&lower) {
            if has_pos {
                return None;
            }
            i += consume_position_and_size(&tokens[i..])?;
            has_pos = true;
            continue;
        }
        if image.is_none()
            && let Some(img) = parse_single_background_image(tok)
        {
            image = Some(img);
            i += 1;
            continue;
        }
        return None;
    }

    Some(image.unwrap_or(BackgroundImage::None))
}

fn consume_repeat_style(tokens: &[&str]) -> Option<usize> {
    let first = tokens.first()?.to_ascii_lowercase();
    if matches!(first.as_str(), "repeat-x" | "repeat-y") {
        return Some(1);
    }
    if let Some(second_raw) = tokens.get(1) {
        let second = second_raw.to_ascii_lowercase();
        if matches!(second.as_str(), "repeat" | "space" | "round" | "no-repeat") {
            return Some(2);
        }
    }
    Some(1)
}

fn consume_position_and_size(tokens: &[&str]) -> Option<usize> {
    let mut pos_end = 0;
    while pos_end < tokens.len() && pos_end < 4 {
        let lower = tokens[pos_end].to_ascii_lowercase();
        if !is_position_or_length_token(&lower) {
            break;
        }
        pos_end += 1;
    }
    if pos_end == 0 || parse_strict_position_tokens(&tokens[..pos_end]).is_none() {
        return None;
    }
    if tokens.get(pos_end) != Some(&"/") {
        return Some(pos_end);
    }
    let size_start = pos_end + 1;
    if size_start >= tokens.len() {
        return None;
    }
    let first_size = tokens[size_start].to_ascii_lowercase();
    if matches!(first_size.as_str(), "cover" | "contain") {
        return Some(size_start + 1);
    }
    // Try consuming 2 size tokens first, then 1.
    if size_start + 2 <= tokens.len() {
        let pair = format!("{} {}", tokens[size_start], tokens[size_start + 1]);
        if parse_background_size(&pair).is_some() {
            return Some(size_start + 2);
        }
    }
    if parse_background_size(tokens[size_start]).is_some() {
        return Some(size_start + 1);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_shorthand_rejects_invalid_layers() {
        let invalid = [
            "none linear-gradient(to 0% 0%, rgb(0, 0, 0), rgb(0, 0, 255))",
            "none alpha luminance",
            "none / auto",
            "none repeat-x / auto",
            "none border-box / auto",
            "none top left / cover 100%",
            "none scroll",
            "none top left / auto repeat-x scroll border-box border-box",
            "none top left right center top / auto repeat-x scroll border-box border-box",
            "none center center 20px / auto repeat-x scroll border-box border-box",
            "none top 20px right 30px center / auto repeat-x scroll border-box border-box",
            "none top 20px top 30px / auto repeat-x scroll border-box border-box",
            "none top 20px bottom / auto repeat-x scroll border-box border-box",
            "none alpha, none match-source alpha",
            "1px 2px 3px",
            "1px 2px 3px 4px",
            "1px 2px / contain / cover",
            "repeat-y repeat-x",
            "stroke-box no-clip view-box",
            "border-box view-box padding-box",
            "no-clip border-box content-box",
            "content-box stroke-box no-clip",
            "margin-box",
            "add intersect",
            "top none left",
            "top top",
            "top solid bottom",
            "right none bottom",
            "right right",
            "right top left",
            "left left",
            "bottom bottom",
            "50% none 50%",
            "repeat-x repeat-x",
            "space repeat-y",
            "space scroll",
            "repeat space space",
            "padding-box border-box content-box",
            "scroll",
            "fixed",
            "local",
            "center left center",
            "center top center",
            "center right bottom",
        ];
        for v in invalid {
            assert!(
                parse_mask_shorthand_strict(v).is_none(),
                "expected invalid mask: {v}"
            );
        }
        assert!(parse_mask_shorthand_strict("none").is_some());
        assert!(parse_mask_shorthand_strict("url('/m.svg') center / contain no-repeat").is_some());
        assert!(
            parse_mask_shorthand_strict(
                "url('data:image/svg+xml,<svg></svg>') center/contain no-repeat"
            )
            .is_some()
        );
        assert!(parse_mask_shorthand_strict("url('/m.svg') luminance add border-box").is_some());
        assert!(parse_mask_shorthand_strict("border-box no-clip").is_some());
    }
}
