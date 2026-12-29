//! `@font-face` rules of the style sheets of a frame.

use super::frame_state::FrameState;
use super::subresource_ingest_helpers::resolve_url_against_base;

fn strip_css_comments(css: &str) -> std::borrow::Cow<'_, str> {
    if !css.contains("/*") {
        return std::borrow::Cow::Borrowed(css);
    }
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("*/") else {
            return std::borrow::Cow::Owned(out);
        };
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

fn extract_font_face_blocks(css: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let mut rest = css;
    while let Some(idx) = rest.find('@') {
        let after_at = &rest[idx + 1..];
        let is_font_face = after_at
            .get(..9)
            .is_some_and(|p| p.eq_ignore_ascii_case("font-face"));
        if !is_font_face {
            rest = after_at;
            continue;
        }
        let after_kw = &after_at[9..];
        let Some(open) = after_kw.find('{') else {
            break;
        };
        let body = &after_kw[open + 1..];
        let Some(close) = body.find('}') else {
            break;
        };
        blocks.push(&body[..close]);
        rest = &body[close + 1..];
    }
    blocks
}

/// Extract `@font-face` rules from `css`, resolve relative `url(...)` sources against `base_url`,
/// register them on `frame.font_faces`, decode inline `data:` URLs immediately, and queue
/// deduplicated `WireSubresourceKind::Font` hints.
pub(super) fn register_font_faces_from_css(frame: &mut FrameState, css: &str, base_url: &str) {
    let cleaned = strip_css_comments(css);
    for block in extract_font_face_blocks(cleaned.as_ref()) {
        let Some(mut rule) = crate::font_face::parse_font_face_rule(block) else {
            continue;
        };
        for src in &mut rule.sources {
            if let crate::font_face::FontFaceSrc::Url { url, .. } = src {
                let trimmed = url.trim();
                let is_data = trimmed
                    .get(..5)
                    .is_some_and(|p| p.eq_ignore_ascii_case("data:"));
                if !trimmed.is_empty() && !is_data {
                    *url = resolve_url_against_base(base_url, trimmed);
                }
            }
        }
        if frame.font_faces.contains_rule(&rule) {
            continue;
        }
        let Some(raw_url) = rule.preferred_font_src_url().map(str::to_owned) else {
            continue;
        };
        if raw_url
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
        {
            match crate::js::decode_data_url(&raw_url, 16 * 1024 * 1024)
                .and_then(|resp| crate::font_decode::decode_web_font(&resp.body_bytes).ok())
            {
                Some(sfnt) => {
                    rule.bytes = Some(sfnt);
                    rule.load_state = crate::font_face::FontFaceLoadState::Loaded;
                    frame.font_faces_epoch = frame.font_faces_epoch.saturating_add(1);
                    frame.styles_dirty = true;
                    frame.layout_dirty = true;
                }
                None => {
                    rule.bytes = None;
                    rule.load_state = crate::font_face::FontFaceLoadState::Error;
                }
            }
            frame.font_faces.register(rule);
            continue;
        }
        if let Some((bytes, font_id)) = frame.font_faces.faces().iter().find_map(|f| {
            (f.load_state == crate::font_face::FontFaceLoadState::Loaded
                && f.preferred_font_src_url().is_some_and(|u| u == raw_url)
                && f.bytes.is_some())
            .then(|| (f.bytes.clone(), f.font_id))
        }) {
            (rule.bytes, rule.font_id, rule.load_state) =
                (bytes, font_id, crate::font_face::FontFaceLoadState::Loaded);
            frame.font_faces.register(rule);
            frame.font_faces_epoch = frame.font_faces_epoch.wrapping_add(1);
            (frame.styles_dirty, frame.layout_dirty) = (true, true);
            continue;
        }
        rule.load_state = crate::font_face::FontFaceLoadState::Loading;
        frame.font_faces.register(rule);
        let dedup_key = format!("font:{raw_url}");
        if frame.seen_subresource_urls.insert(dedup_key) {
            frame.pending_font_urls.insert(raw_url.clone());
            frame.style_waits.font_ticks = 0;
            frame
                .pending_tick_subresources
                .push(axp_browser_ipc::WireSubresourceHint::get(
                    axp_browser_ipc::WireSubresourceKind::Font,
                    raw_url,
                ));
        }
    }
}

/// Scan connected inline `<style>` elements (outside `<template>`) and register any
/// `@font-face` rules against `frame.url`.
pub(super) fn register_inline_style_font_faces(frame: &mut FrameState) {
    let base_url = frame.url.clone();
    let mut styles = Vec::new();
    let mut stack = vec![frame.dom.document_slot()];
    let mut visited = 0usize;
    while let Some(idx) = stack.pop() {
        if visited >= 200_000 {
            break;
        }
        let Some(slot) = frame.dom.get(idx) else {
            continue;
        };
        visited = visited.saturating_add(1);
        if slot
            .tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("template"))
        {
            continue;
        }
        if slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("style")) {
            let mut css = String::new();
            for &child_idx in &slot.children {
                if let Some(child) = frame.dom.get(child_idx)
                    && let crate::dom::NodeKind::Text(ref t) = child.kind
                {
                    css.push_str(t);
                }
            }
            if css.contains('@') {
                styles.push(css);
            }
            continue;
        }
        if matches!(
            slot.kind,
            crate::dom::NodeKind::Element { .. } | crate::dom::NodeKind::Document
        ) {
            for &child in slot.children.iter().rev() {
                stack.push(child);
            }
        }
    }
    for css in styles {
        register_font_faces_from_css(frame, &css, &base_url);
    }
}
