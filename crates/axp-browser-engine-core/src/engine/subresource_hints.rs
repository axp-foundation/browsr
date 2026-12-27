//! Subresource hint queueing helpers for nested CSS `@import` and `url()` image fetches.

use axp_browser_ipc::{WireSubresourceHint, WireSubresourceKind};

use super::frame_state::{FrameState, extract_css_image_urls};
use super::subresource_ingest_helpers::resolve_url_against_base;

pub(super) fn queue_nested_import_hints(
    frame: &mut FrameState,
    nested: Vec<String>,
    max_hints: usize,
) {
    for resolved in nested {
        if frame.pending_tick_subresources.len() >= max_hints {
            break;
        }
        if frame
            .seen_subresource_urls
            .insert(format!("cssimport:{resolved}"))
        {
            frame
                .pending_tick_subresources
                .push(WireSubresourceHint::get(
                    WireSubresourceKind::Stylesheet,
                    resolved,
                ));
        }
    }
}

pub(super) fn queue_css_image_hints(
    frame: &mut FrameState,
    effective_css: &str,
    stylesheet_base_url: &str,
    max_hints: usize,
) {
    for raw_img_url in extract_css_image_urls(effective_css) {
        if frame.pending_tick_subresources.len() >= max_hints {
            break;
        }
        let trimmed = raw_img_url.trim();
        if trimmed.is_empty()
            || trimmed
                .get(..5)
                .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
        {
            continue;
        }
        let resolved = resolve_url_against_base(stylesheet_base_url, trimmed);
        if frame
            .seen_subresource_urls
            .insert(format!("img:{resolved}"))
        {
            frame
                .pending_tick_subresources
                .push(WireSubresourceHint::get(
                    WireSubresourceKind::Image,
                    resolved,
                ));
        }
    }
}

/// Wrap external stylesheet CSS in `@media <query> { ... }` when every matching
/// `<link rel="stylesheet" href="...">` element restricts its media attribute.
pub(super) fn wrap_stylesheet_media_query(
    dom: &crate::dom::SlabDom,
    base_url: &str,
    raw_url: &str,
    css: &str,
) -> Option<String> {
    let resolved = resolve_url_against_base(base_url, raw_url);
    let mut media_queries = Vec::new();
    let mut matched = false;
    for slot in dom.iter_slots() {
        if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("link")) {
            continue;
        }
        if !super::bench_subresources::is_stylesheet_rel(slot.attr("rel")) {
            continue;
        }
        let Some(href) = slot.attr("href").map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        if href != raw_url && resolve_url_against_base(base_url, href) != resolved {
            continue;
        }
        matched = true;
        let media = slot.attr("media").map(str::trim).unwrap_or("");
        if media.is_empty() || media.eq_ignore_ascii_case("all") {
            return None;
        }
        if !media_queries
            .iter()
            .any(|m: &String| m.eq_ignore_ascii_case(media))
        {
            media_queries.push(media.to_owned());
        }
    }
    if !matched || media_queries.is_empty() {
        return None;
    }
    let query = media_queries.join(", ");
    Some(format!("@media {query} {{\n{css}\n}}"))
}
