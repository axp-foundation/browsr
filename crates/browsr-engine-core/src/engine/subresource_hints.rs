//! Subresource hint queueing helpers for nested CSS `@import` and `url()` image fetches.

use browsr_ipc::{WireSubresourceHint, WireSubresourceKind};

use super::frame_state::{FrameState, extract_css_image_urls};
use super::subresource_ingest_helpers::resolve_url_against_base;

/// Store an ingested stylesheet (inline `<link>` vs `@import`-only) on `frame.dom`
/// and queue any nested `@import` stylesheet URLs within depth and cycle limits.
pub(super) fn ingest_stylesheet_body_and_imports(
    frame: &mut FrameState,
    raw_url: Option<&str>,
    stylesheet_base_url: &str,
    effective_css: &str,
    max_hints: usize,
) {
    use super::subresource_ingest_helpers::{
        has_matching_stylesheet_link, insert_external_stylesheet_in_order,
    };
    let is_pending_import = frame
        .dom
        .css_imports
        .get::<crate::css::CssImportStore>()
        .is_some_and(|s| s.is_pending_import(stylesheet_base_url));
    let matches_link =
        raw_url.is_some_and(|raw| has_matching_stylesheet_link(&frame.dom, &frame.url, raw));
    let parent_depth = frame
        .dom
        .css_imports
        .get::<crate::css::CssImportStore>()
        .and_then(|s| s.import_depth(stylesheet_base_url))
        .unwrap_or(0);

    if is_pending_import && !matches_link {
        crate::css::insert_imported_stylesheet(
            &mut frame.dom,
            stylesheet_base_url.to_owned(),
            effective_css.to_owned(),
        );
    } else {
        let link_disabled =
            is_stylesheet_link_disabled(&frame.dom, &frame.url, stylesheet_base_url);
        let style_slot =
            insert_external_stylesheet_in_order(&mut frame.dom, &frame.url, raw_url, effective_css);
        if let Some(node) = frame.dom.get_mut(style_slot) {
            node.set_attr("data-axp-src", stylesheet_base_url.to_owned());
            if link_disabled {
                node.set_attr("disabled", String::new());
            }
        }
        crate::css::set_style_base_url(&mut frame.dom, style_slot, stylesheet_base_url.to_owned());
        if is_pending_import && !link_disabled {
            crate::css::insert_imported_stylesheet(
                &mut frame.dom,
                stylesheet_base_url.to_owned(),
                effective_css.to_owned(),
            );
        }
    }

    let env = crate::css::MediaEnv::default();
    let nested = crate::css::collect_nested_import_hints(
        &mut frame.dom,
        effective_css,
        stylesheet_base_url,
        parent_depth,
        &env,
    );
    queue_nested_import_hints(frame, nested, max_hints);
}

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
    add_to_pending: bool,
) {
    for raw_img_url in extract_css_image_urls(effective_css) {
        if frame.pending_tick_subresources.len() >= max_hints {
            break;
        }
        let trimmed = raw_img_url.trim();
        if trimmed.is_empty()
            || super::bench_subresources::should_skip_subresource_src(trimmed, false)
        {
            continue;
        }
        let resolved = resolve_url_against_base(stylesheet_base_url, trimmed);
        if frame.seen_subresource_urls.contains(&resolved)
            || !frame
                .seen_subresource_urls
                .insert(format!("img:{resolved}"))
        {
            continue;
        }
        if add_to_pending {
            frame.pending_image_urls.insert(resolved.clone());
        }
        frame
            .pending_tick_subresources
            .push(WireSubresourceHint::get(
                WireSubresourceKind::Image,
                resolved,
            ));
    }
}

fn has_css_url_token(css: &str) -> bool {
    css.as_bytes()
        .windows(4)
        .any(|w| w.eq_ignore_ascii_case(b"url("))
}

/// Register `@font-face` rules and queue CSS `url(...)` image hints for a `<style>` element.
pub(super) fn scan_style_element_subresources(
    frame: &mut FrameState,
    slot_index: u32,
    max_hints: usize,
) {
    let Some(slot) = frame.dom.get(slot_index) else {
        return;
    };
    let base_url = slot
        .attr("data-axp-src")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| frame.url.clone(), str::to_owned);
    let mut css = String::new();
    for &child_idx in &slot.children {
        if let Some(child) = frame.dom.get(child_idx)
            && let crate::dom::NodeKind::Text(ref t) = child.kind
        {
            css.push_str(t);
        }
    }
    if css.contains('@') {
        super::subresource_fonts::register_font_faces_from_css(frame, &css, &base_url);
    }
    if has_css_url_token(&css) {
        queue_css_image_hints(frame, &css, &base_url, max_hints, false);
    }
}

/// Queue CSS `url(...)` image hints found in an element's inline `style` attribute.
pub(super) fn scan_inline_style_images(frame: &mut FrameState, slot_index: u32, max_hints: usize) {
    let inline = frame
        .dom
        .get(slot_index)
        .and_then(|s| s.attr("style"))
        .filter(|s| has_css_url_token(s))
        .map(str::to_owned);
    if let Some(css) = inline {
        let base_url = frame.url.clone();
        queue_css_image_hints(frame, &css, &base_url, max_hints, true);
    }
}

/// Queue a dynamic `<img src>` image fetch hint when unseen and not a `data:` URL.
pub(super) fn maybe_queue_dynamic_img(
    frame: &mut FrameState,
    idx: u32,
    newly_found: &mut Vec<WireSubresourceHint>,
) {
    let Some((slot_index, generation, src_owned)) = frame.dom.get(idx).and_then(|s| {
        let src = s.attr("src").map(str::trim).filter(|v| !v.is_empty())?;
        (!super::bench_subresources::should_skip_subresource_src(src, false))
            .then(|| (s.slot_index, s.generation, src.to_owned()))
    }) else {
        return;
    };
    let resolved = resolve_url_against_base(&frame.url, &src_owned);
    if !frame
        .seen_subresource_urls
        .insert(format!("img:{slot_index}:{generation}:{resolved}"))
    {
        return;
    }
    if !frame.seen_subresource_urls.contains(&resolved)
        && frame
            .seen_subresource_urls
            .insert(format!("img:{resolved}"))
    {
        frame.pending_image_urls.insert(resolved);
        newly_found.push(WireSubresourceHint::get(
            WireSubresourceKind::Image,
            src_owned,
        ));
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
        if !super::bench_subresources::is_stylesheet_rel(slot.attr("rel"))
            || super::subresource_ingest_helpers::is_inside_template(dom, slot.slot_index)
        {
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

/// Return whether any matching stylesheet `<link>` element carries the `disabled` attribute.
pub(super) fn is_stylesheet_link_disabled(
    dom: &crate::dom::SlabDom,
    doc_url: &str,
    stylesheet_base_url: &str,
) -> bool {
    let resolved = resolve_url_against_base(doc_url, stylesheet_base_url);
    dom.iter_slots().any(|slot| {
        slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("link"))
            && super::bench_subresources::is_stylesheet_rel(slot.attr("rel"))
            && !super::subresource_ingest_helpers::is_inside_template(dom, slot.slot_index)
            && (slot.disabled || slot.attr("disabled").is_some())
            && slot
                .attr("href")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_some_and(|href| {
                    href == stylesheet_base_url
                        || resolve_url_against_base(doc_url, href) == resolved
                })
    })
}
