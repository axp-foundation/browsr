//! Page loads that a link, form, or script asks for in another frame of the page.

use axp_browser_ipc::{WireNavigation, WireSubresourceHint, WireSubresourceKind};

use super::agent_routing::is_javascript_url;
use super::frame_state::FrameState;
use crate::dom::SlabDom;
use crate::js::http_cache::strip_url_fragment;

/// Load `navigation` in the frame `target_frame_id`.
///
/// `source_frame_id` asked for it. The origin of that frame replaces the origin in `navigation`.
pub(super) fn navigate_frame(
    frame: &mut FrameState,
    target_frame_id: u64,
    mut navigation: WireNavigation,
    source_frame_id: u64,
) {
    let origin_of = |frame_id: u64| {
        frame
            .frame_tree
            .node(frame_id)
            .map_or_else(|| "null".to_owned(), |n| n.origin.clone())
    };
    let source_origin = origin_of(source_frame_id);
    if is_javascript_url(&navigation.url)
        && (source_origin == "null" || source_origin != origin_of(target_frame_id))
    {
        return;
    }
    if !sandbox_permits(frame, source_frame_id, target_frame_id) {
        return;
    }
    navigation.source_origin = Some(source_origin);
    let document_frame_id = frame.frame_tree.current_doc_frame_id();
    if target_frame_id == frame.frame_tree.root_frame_id() || target_frame_id == document_frame_id {
        frame.pending_navigation = Some(navigation);
        return;
    }
    let Some((parent, slot)) = frame
        .frame_tree
        .node(target_frame_id)
        .and_then(|n| n.parent.zip(n.iframe_slot))
    else {
        return;
    };
    if parent == document_frame_id {
        load_iframe(frame, slot, navigation);
    } else {
        load_nested_iframe(frame, parent, slot, navigation);
    }
}

/// Return the document of the frame `frame_id` when this process holds it.
pub(super) fn document_of(frame: &FrameState, frame_id: u64) -> Option<&SlabDom> {
    if frame_id == frame.frame_tree.current_doc_frame_id() {
        return Some(&frame.dom);
    }
    if let Some(key) = frame.agent_pool.key_for_frame(frame_id) {
        let agent = frame.agent_pool.get_agent(key)?;
        return agent.docs.get(&frame_id).map(|doc| &doc.dom);
    }
    let doc_id = frame.frame_tree.doc_id_for_frame(frame_id)??;
    frame.child_frames.get(&doc_id).map(|child| &child.dom)
}

/// Return whether the `sandbox` attributes around `source` let it navigate its ancestor `target`.
fn sandbox_permits(frame: &FrameState, source: u64, target: u64) -> bool {
    let mut blocked = false;
    let mut cur = source;
    while cur != target {
        let Some(node) = frame.frame_tree.node(cur) else {
            return true;
        };
        let Some((parent, slot)) = node.parent.zip(node.iframe_slot) else {
            // `target` is not an ancestor.
            return true;
        };
        blocked |= document_of(frame, parent)
            .and_then(|dom| dom.get(slot))
            .and_then(|n| n.attr("sandbox"))
            .is_some_and(|flags| {
                !flags.split_ascii_whitespace().any(|flag| {
                    flag.eq_ignore_ascii_case("allow-top-navigation")
                        || flag.eq_ignore_ascii_case("allow-top-navigation-by-user-activation")
                })
            });
        cur = parent;
    }
    !blocked
}

fn document_request(navigation: WireNavigation) -> WireSubresourceHint {
    let mut hint = WireSubresourceHint::get(WireSubresourceKind::Document, navigation.url);
    hint.request_origin = navigation.source_origin;
    hint.referrer = navigation.referrer.map(|page| *page);
    if let Some(post) = navigation.post {
        hint.method = Some("POST".to_owned());
        hint.headers = vec![("content-type".to_owned(), post.content_type)];
        hint.body = Some(post.body);
    }
    hint
}

/// Request a new document for the `<iframe>` at `slot` of the main document.
fn load_iframe(frame: &mut FrameState, slot: u32, navigation: WireNavigation) {
    let Some(node) = frame.dom.get(slot) else {
        return;
    };
    // The `src` attribute keeps its value. Mark it as fetched so it does not load again.
    if let Some(src) = node
        .attr("src")
        .map(str::trim)
        .filter(|src| !src.is_empty())
    {
        let resolved = super::subresource_ingest_helpers::resolve_url_against_base(&frame.url, src);
        let key = format!(
            "iframe:{slot}:{}:{}",
            node.generation,
            strip_url_fragment(&resolved)
        );
        frame.seen_subresource_urls.insert(key);
    }
    let mut hint = document_request(navigation);
    hint.iframe_slot = Some(slot);
    hint.blocks_files = super::bench_subresources::blocks_files(frame, slot);
    hint.iframe_size = Some(super::iframe_paint::compute_iframe_viewport_size(
        frame, slot,
    ));
    frame.pending_tick_subresources.retain(|queued| {
        queued.kind != WireSubresourceKind::Document || queued.iframe_slot != Some(slot)
    });
    frame.renavigated_iframes.insert(slot, hint.raw_url.clone());
    frame.pending_tick_subresources.push(hint);
}

/// Request a new document for an `<iframe>` inside another iframe.
///
/// The loader finds a nested iframe by its `src`, so `src` takes the new URL.
fn load_nested_iframe(frame: &mut FrameState, parent: u64, slot: u32, navigation: WireNavigation) {
    let key = frame.agent_pool.key_for_frame(parent).cloned();
    let dom = if let Some(key) = &key {
        frame
            .agent_pool
            .get_agent_mut(key)
            .and_then(|agent| agent.docs.get_mut(&parent))
            .map(|doc| &mut doc.dom)
    } else {
        frame
            .frame_tree
            .doc_id_for_frame(parent)
            .flatten()
            .and_then(|doc_id| frame.child_frames.get_mut(&doc_id))
            .map(|child| &mut child.dom)
    };
    let Some(dom) = dom else {
        return;
    };
    let Some(node) = dom.get_mut(slot) else {
        return;
    };
    node.set_attr("src", navigation.url.clone());
    dom.bump_mutation_epoch();
    let no_fragment = strip_url_fragment(&navigation.url);
    let prefix = if key.is_some() {
        "iframe-agent"
    } else {
        "iframe-nested"
    };
    frame
        .seen_subresource_urls
        .insert(format!("{prefix}:{no_fragment}"));
    frame
        .pending_tick_subresources
        .push(document_request(navigation));
}
