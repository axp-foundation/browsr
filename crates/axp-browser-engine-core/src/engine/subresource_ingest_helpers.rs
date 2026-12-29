//! Script-slot tracking and OOPIF attachment helpers for [`super::subresource_ingest`].

use url::Url;
use super::frame_state::{FrameState, normalized_origin};

/// Resolve `raw` against `base_url` if possible, falling back to `raw`.
pub(super) fn resolve_url_against_base(base_url: &str, raw: &str) -> String {
    let trimmed = raw.trim();
    if Url::parse(trimmed).is_ok() {
        return trimmed.to_owned();
    }
    Url::parse(base_url)
        .ok()
        .and_then(|base| base.join(trimmed).ok())
        .map_or_else(|| trimmed.to_owned(), |u| u.to_string())
}

pub(super) fn is_data_url(url: &str) -> bool {
    url.get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
}

pub(super) fn find_element_slot(dom: &crate::dom::SlabDom, tag: &str) -> Option<u32> {
    dom.iter_slots()
        .find(|slot| slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)))
        .map(|slot| slot.slot_index)
}

/// Collect and mark unstarted connected `<script src=...>` slots matching `raw_url`.
///
/// Returns `(has_any_matching_slot, newly_executed_slots)` where clones and fragment-parsed
/// scripts (`script_already_started == true`) are ignored rather than executed.
pub(super) fn take_unstarted_matching_script_slots(
    frame: &mut FrameState,
    raw_url: &str,
) -> (bool, Vec<(u32, u32)>) {
    let resolved = resolve_url_against_base(&frame.url, raw_url);
    let mut has_any = false;
    let matching_slots: Vec<(u32, u32)> = frame
        .dom
        .iter_slots()
        .filter_map(|slot| {
            if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("script"))
                || !frame.dom.is_connected(slot.slot_index)
            {
                return None;
            }
            let src = slot.attr("src")?.trim();
            let slot_resolved = resolve_url_against_base(&frame.url, src);
            if slot_resolved != resolved && src != raw_url {
                return None;
            }
            has_any = true;
            let pair = (slot.slot_index, slot.generation);
            (!slot.script_already_started && !frame.executed_script_slots.contains(&pair))
                .then_some(pair)
        })
        .collect();
    let mut newly = Vec::with_capacity(matching_slots.len());
    for pair in matching_slots {
        if frame.executed_script_slots.insert(pair) {
            if let Some(node) = frame.dom.get_mut(pair.0)
                && node.generation == pair.1
            {
                node.script_already_started = true;
            }
            newly.push(pair);
        }
    }
    (has_any, newly)
}

pub(super) fn drain_ready_dynamic_scripts(
    renderer: &mut super::renderer::CoreRenderer,
    frame_id: u64,
    limits: crate::js::JsLimits,
) -> Vec<(String, Option<String>)> {
    let mut writes = Vec::new();
    loop {
        let next = {
            let Some(frame) = renderer.frames.get_mut(&frame_id) else {
                break;
            };
            if frame.pending_dynamic_scripts.is_empty() {
                break;
            }
            let mut ready_idx = None;
            let mut seen_blocking_ordered = false;
            for (idx, item) in frame.pending_dynamic_scripts.iter().enumerate() {
                let has_src = frame.script_sources.contains_key(&item.resolved_url)
                    || (item.is_module && frame.module_sources.contains_key(&item.resolved_url));
                if has_src && (!item.ordered || !seen_blocking_ordered) {
                    ready_idx = Some(idx);
                    break;
                }
                if item.ordered {
                    seen_blocking_ordered = true;
                }
            }
            let Some(idx) = ready_idx else {
                break;
            };
            let item = frame.pending_dynamic_scripts.remove(idx);
            if !frame
                .executed_script_slots
                .insert((item.slot, item.generation))
            {
                continue;
            }
            let src = if item.is_module {
                frame
                    .module_sources
                    .get(&item.resolved_url)
                    .map(|m| m.source.clone())
            } else {
                frame.script_sources.get(&item.resolved_url).cloned()
            };
            let Some(src) = src else {
                continue;
            };
            (item, src)
        };
        let (item, source) = next;
        writes.extend(eval_one_dynamic_script(
            renderer,
            frame_id,
            Some(item.resolved_url.as_str()),
            Some((item.slot, item.generation)),
            source.as_ref(),
            item.is_module,
            limits,
        ));
    }
    writes
}

pub(super) fn eval_one_dynamic_script(
    renderer: &mut super::renderer::CoreRenderer,
    frame_id: u64,
    url_opt: Option<&str>,
    current_script: Option<(u32, u32)>,
    source: &str,
    is_dom_module_script: bool,
    limits: crate::js::JsLimits,
) -> Vec<(String, Option<String>)> {
    let Some(frame) = renderer.frames.get_mut(&frame_id) else {
        return Vec::new();
    };
    let ls_key = (
        super::frame_state::schemeful_site(&frame.url),
        normalized_origin(&frame.url),
    );
    let local_storage = renderer.local_storage_by_origin.entry(ls_key).or_default();
    let before_local_storage = local_storage.clone();
    if !source.trim().is_empty() {
        let res = if is_dom_module_script {
            super::iframe_ingest::eval_dynamic_module_script(
                frame,
                url_opt,
                source,
                limits,
                &renderer.fetch_cache,
                local_storage,
            )
        } else {
            super::frame_state::apply_script_to_frame_with_current(
                frame,
                source,
                current_script,
                limits,
                &renderer.fetch_cache,
                local_storage,
            )
            .map(|_| ())
        };
        if let Err(err) = res {
            frame.last_script_error = Some(err.to_string());
        }
    }
    if let Some(pair) = current_script {
        dispatch_single_script_slot_event(renderer, frame_id, pair, "load", limits);
    } else if let Some(raw_url) = url_opt {
        renderer.dispatch_dynamic_script_event(frame_id, raw_url, "load", limits);
    }
    let Some(frame) = renderer.frames.get(&frame_id) else {
        return Vec::new();
    };
    let ls_key = (
        super::frame_state::schemeful_site(&frame.url),
        normalized_origin(&frame.url),
    );
    let local_storage = renderer.local_storage_by_origin.entry(ls_key).or_default();
    super::frame_state::diff_local_storage(&before_local_storage, local_storage)
}

pub(super) fn dispatch_single_script_slot_event(
    renderer: &mut super::renderer::CoreRenderer,
    frame_id: u64,
    slot: (u32, u32),
    event_type: &str,
    limits: crate::js::JsLimits,
) {
    let Some(frame) = renderer.frames.get_mut(&frame_id) else {
        return;
    };
    if frame.completed_script_slots.contains(&slot) {
        return;
    }
    let ls_key = (
        super::frame_state::schemeful_site(&frame.url),
        normalized_origin(&frame.url),
    );
    let origin = ls_key.1.clone();
    let local_storage = renderer.local_storage_by_origin.entry(ls_key).or_default();
    super::bench_subresources_dynamic::dispatch_slots_event_on_frame(
        frame,
        vec![slot],
        event_type,
        limits,
        &renderer.fetch_cache,
        local_storage,
        &origin,
        &mut renderer.pending_fetch_meta,
    );
}

pub(super) fn find_matching_dynamic_tag_slots(
    frame: &FrameState,
    tag_name: &str,
    raw_url: &str,
) -> Vec<(u32, u32)> {
    let resolved = resolve_url_against_base(&frame.url, raw_url);
    frame
        .dom
        .iter_slots()
        .filter_map(|slot| {
            if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag_name))
                || (!tag_name.eq_ignore_ascii_case("img")
                    && !frame.dom.is_connected(slot.slot_index))
                || frame
                    .completed_script_slots
                    .contains(&(slot.slot_index, slot.generation))
            {
                return None;
            }
            let src = slot.attr("src")?.trim();
            let slot_resolved = resolve_url_against_base(&frame.url, src);
            (slot_resolved == resolved || src == raw_url)
                .then_some((slot.slot_index, slot.generation))
        })
        .collect()
}

/// Apply Fetch ORB, `nosniff`, and ES module MIME checks before executing a script response.
pub(super) fn should_block_script_response(
    doc_url: &str,
    url_opt: Option<&str>,
    headers: &[(String, String)],
    body: &str,
    is_module: bool,
) -> bool {
    let mime = extract_mime_essence(headers);
    if is_module {
        return match mime.as_deref() {
            Some(essence) => !is_js_mime_essence(essence),
            None => has_nosniff_header(headers),
        };
    }
    let Some(raw_url) = url_opt else {
        return false;
    };
    if !is_cross_origin(doc_url, raw_url) {
        return false;
    }
    let Some(essence) = mime.as_deref() else {
        return false;
    };
    let is_json =
        essence == "application/json" || essence == "text/json" || essence.ends_with("+json");
    let is_html = essence == "text/html";
    let is_xml = essence == "text/xml" || essence == "application/xml" || essence.ends_with("+xml");
    if !(is_json || is_html || is_xml) {
        return false;
    }
    if has_nosniff_header(headers) {
        return true;
    }
    let trimmed = body.trim_start();
    if is_json && (trimmed.starts_with('{') || trimmed.starts_with('[')) {
        return true;
    }
    (is_html || is_xml) && trimmed.starts_with('<')
}

fn is_cross_origin(doc_url: &str, script_url: &str) -> bool {
    let resolved = resolve_url_against_base(doc_url, script_url);
    let (Ok(doc), Ok(script)) = (Url::parse(doc_url), Url::parse(&resolved)) else {
        return false;
    };
    (doc.scheme(), doc.host_str(), doc.port_or_known_default())
        != (
            script.scheme(),
            script.host_str(),
            script.port_or_known_default(),
        )
}

fn extract_mime_essence(headers: &[(String, String)]) -> Option<String> {
    let raw = headers
        .iter()
        .find_map(|(k, v)| k.eq_ignore_ascii_case("content-type").then_some(v.as_str()))?;
    let essence = raw.split(';').next()?.trim().to_ascii_lowercase();
    (!essence.is_empty()).then_some(essence)
}

fn has_nosniff_header(headers: &[(String, String)]) -> bool {
    headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("x-content-type-options") && v.trim().eq_ignore_ascii_case("nosniff")
    })
}

fn is_js_mime_essence(mime: &str) -> bool {
    matches!(
        mime,
        "text/javascript"
            | "application/javascript"
            | "application/ecmascript"
            | "text/ecmascript"
            | "application/x-javascript"
            | "text/x-javascript"
            | "application/x-ecmascript"
            | "text/x-ecmascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
    )
}

pub(super) fn attach_oopif_remote_child(
    frame: &mut FrameState,
    headers: &[(String, String)],
    matching_slots: &[(u32, u32, String, Option<String>)],
    oopif_fid: u64,
    effective_base_url: &str,
) {
    let oopif_origin = headers
        .iter()
        .find_map(|(k, v)| {
            k.eq_ignore_ascii_case("x-axp-oopif-origin")
                .then(|| v.trim().to_owned())
        })
        .unwrap_or_else(|| normalized_origin(effective_base_url));
    let oopif_slot = headers
        .iter()
        .find_map(|(k, v)| {
            k.eq_ignore_ascii_case("x-axp-oopif-slot")
                .then(|| v.trim().parse::<u32>().ok())
                .flatten()
        })
        .or_else(|| matching_slots.first().map(|s| s.0));
    if let Some(iframe_slot) = oopif_slot {
        let name = frame
            .dom
            .get(iframe_slot)
            .and_then(|n| n.attr("name"))
            .unwrap_or("")
            .to_owned();
        let parent_fid = frame.frame_tree.current_doc_frame_id();
        frame.child_frames.remove(&iframe_slot);
        frame.pending_iframes.remove(&iframe_slot);
        frame.frame_tree.attach_remote_child_frame(
            parent_fid,
            oopif_fid,
            iframe_slot,
            &name,
            effective_base_url,
            &oopif_origin,
        );
    }
}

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
            frame.font_wait_ticks = 0;
            frame
                .pending_tick_subresources
                .push(axp_browser_ipc::WireSubresourceHint::get(
                    axp_browser_ipc::WireSubresourceKind::Font,
                    raw_url,
                ));
        }
    }
}

pub(super) fn is_frame_ready_for_layout(frame: &FrameState) -> bool {
    frame.lifecycle_dispatched
        && frame.pending_script_urls.is_empty()
        && frame.pending_script_order.is_empty()
        && frame.pending_stylesheet_urls.is_empty()
        && frame.pending_font_urls.is_empty()
}

pub(super) fn is_inside_template(dom: &crate::dom::SlabDom, slot_idx: u32) -> bool {
    let mut cur = dom.get(slot_idx).map_or(crate::dom::NO_NODE, |s| s.parent);
    let mut steps = 0usize;
    while cur != crate::dom::NO_NODE && steps <= dom.len() {
        let Some(slot) = dom.get(cur) else {
            return false;
        };
        if slot
            .tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("template"))
        {
            return true;
        }
        cur = slot.parent;
        steps = steps.saturating_add(1);
    }
    false
}

pub(super) fn has_matching_stylesheet_link(
    dom: &crate::dom::SlabDom,
    doc_url: &str,
    raw_url: &str,
) -> bool {
    let resolved = resolve_url_against_base(doc_url, raw_url);
    dom.iter_slots().any(|slot| {
        if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("link"))
            || !super::bench_subresources::is_stylesheet_rel(slot.attr("rel"))
            || is_inside_template(dom, slot.slot_index)
        {
            return false;
        }
        let Some(href) = slot.attr("href").map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        href == raw_url || resolve_url_against_base(doc_url, href) == resolved
    })
}

pub(super) fn has_injected_stylesheet(dom: &crate::dom::SlabDom, resolved_url: &str) -> bool {
    dom.iter_slots().any(|slot| {
        slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("style"))
            && slot.attr("data-axp-src") == Some(resolved_url)
    })
}

/// Insert an external stylesheet into `dom` as `<style data-axp-src="...">` in document order
/// if not already present.
pub(super) fn inject_external_stylesheet_into_dom(
    dom: &mut crate::dom::SlabDom,
    doc_url: &str,
    stylesheet_base_url: &str,
    raw_css: &str,
) -> bool {
    if has_injected_stylesheet(dom, stylesheet_base_url) {
        return false;
    }
    let wrapped =
        super::frame_state::wrap_stylesheet_media_query(dom, doc_url, stylesheet_base_url, raw_css);
    let effective_css = wrapped.as_deref().unwrap_or(raw_css);
    let link_disabled =
        super::subresource_hints::is_stylesheet_link_disabled(dom, doc_url, stylesheet_base_url);
    let style_slot =
        insert_external_stylesheet_in_order(dom, doc_url, Some(stylesheet_base_url), effective_css);
    if let Some(node) = dom.get_mut(style_slot) {
        node.set_attr("data-axp-src", stylesheet_base_url.to_string());
        if link_disabled {
            node.set_attr("disabled", String::new());
        }
    }
    crate::css::set_style_base_url(dom, style_slot, stylesheet_base_url.to_owned());
    dom.mark_full_style_dirty();
    true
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

/// Record resolved URLs of pending `<link rel="stylesheet">` hints on `frame`.
pub(super) fn seed_pending_stylesheet_urls(
    frame: &mut FrameState,
    hints: &[axp_browser_ipc::WireSubresourceHint],
) {
    for hint in hints {
        if hint.kind != axp_browser_ipc::WireSubresourceKind::Stylesheet {
            continue;
        }
        let raw = hint.raw_url.trim();
        if raw.is_empty() || is_data_url(raw) {
            continue;
        }
        let resolved = resolve_url_against_base(&frame.url, raw);
        frame.pending_stylesheet_urls.insert(resolved);
    }
}

/// Record resolved URLs of pending `<img>` and CSS image hints on `frame`.
pub(super) fn seed_pending_image_urls(
    frame: &mut FrameState,
    hints: &[axp_browser_ipc::WireSubresourceHint],
) {
    for hint in hints {
        if hint.kind != axp_browser_ipc::WireSubresourceKind::Image {
            continue;
        }
        let raw = hint.raw_url.trim();
        if raw.is_empty()
            || raw
                .get(..5)
                .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
        {
            continue;
        }
        let resolved = resolve_url_against_base(&frame.url, raw);
        frame.pending_image_urls.insert(resolved);
    }
}

/// Insert an external stylesheet `<style>` element immediately after the last matching
/// `<link rel="stylesheet" href="...">` element so cascade order matches DOM document order.
pub(super) fn insert_external_stylesheet_in_order(
    dom: &mut crate::dom::SlabDom,
    base_url: &str,
    raw_url: Option<&str>,
    css: &str,
) -> u32 {
    let anchor = raw_url.and_then(|url| find_last_stylesheet_link_anchor(dom, base_url, url));
    let Some((parent, next_sibling)) = anchor else {
        return super::frame_state::append_external_stylesheet(dom, css);
    };
    let style_slot = dom.alloc_slot(
        crate::dom::NodeKind::Element {
            tag: "style".to_owned(),
        },
        Vec::new(),
    );
    let text_slot = dom.alloc_slot(crate::dom::NodeKind::Text(css.to_owned()), Vec::new());
    dom.append_child(style_slot, text_slot);
    if next_sibling != crate::dom::NO_NODE {
        let _ = dom.insert_before(parent, style_slot, next_sibling);
    } else {
        dom.append_child(parent, style_slot);
    }
    style_slot
}

fn find_last_stylesheet_link_anchor(
    dom: &crate::dom::SlabDom,
    base_url: &str,
    raw_url: &str,
) -> Option<(u32, u32)> {
    let resolved = resolve_url_against_base(base_url, raw_url);
    let mut last_match = None;
    for slot in dom.iter_slots() {
        if slot.parent == crate::dom::NO_NODE
            || !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("link"))
            || !super::bench_subresources::is_stylesheet_rel(slot.attr("rel"))
            || is_inside_template(dom, slot.slot_index)
        {
            continue;
        }
        let Some(href) = slot.attr("href").map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        if href == raw_url || resolve_url_against_base(base_url, href) == resolved {
            last_match = Some((slot.parent, slot.next_sibling));
        }
    }
    last_match
}

/// Inject an arrived external stylesheet into any matching `child_frames` documents and queue
/// nested `@import` hints discovered inside those child documents.
pub(super) fn ingest_stylesheet_into_child_frames(
    frame: &mut FrameState,
    raw_url: &str,
    stylesheet_base_url: &str,
    raw_css: &str,
    max_hints: usize,
) -> bool {
    let mut matched = false;
    let mut nested_imports = Vec::new();
    let env = crate::css::MediaEnv::default();
    for child in frame.child_frames.values_mut() {
        let is_pending_import = child
            .dom
            .css_imports
            .as_deref()
            .is_some_and(|s| s.is_pending_import(stylesheet_base_url));
        let matches_link =
            has_matching_stylesheet_link(&child.dom, &child.url, stylesheet_base_url)
                || has_matching_stylesheet_link(&child.dom, &child.url, raw_url);
        if !matches_link && !is_pending_import {
            continue;
        }
        matched = true;
        let parent_depth = child
            .dom
            .css_imports
            .as_deref()
            .and_then(|s| s.import_depth(stylesheet_base_url))
            .unwrap_or(0);
        if is_pending_import && !matches_link {
            crate::css::insert_imported_stylesheet(
                &mut child.dom,
                stylesheet_base_url.to_owned(),
                raw_css.to_owned(),
            );
            child.dom.mark_full_style_dirty();
        } else {
            let _ = inject_external_stylesheet_into_dom(
                &mut child.dom,
                &child.url,
                stylesheet_base_url,
                raw_css,
            );
            if is_pending_import {
                crate::css::insert_imported_stylesheet(
                    &mut child.dom,
                    stylesheet_base_url.to_owned(),
                    raw_css.to_owned(),
                );
            }
        }
        nested_imports.extend(crate::css::collect_nested_import_hints(
            &mut child.dom,
            raw_css,
            stylesheet_base_url,
            parent_depth,
            &env,
        ));
    }
    queue_nested_import_hints(frame, nested_imports, max_hints);
    matched
}

pub(super) use super::subresource_hints::{
    ingest_stylesheet_body_and_imports, queue_nested_import_hints,
};
