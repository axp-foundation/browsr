//! Fills in the referrer of the requests that leave a frame.

use axp_browser_ipc::{WireReferrer, WireSubresourceHint, WireSubresourceKind};

use crate::dom::SlabDom;
use crate::js::referrer::{element_referrer_policy, meta_referrer_policy};

use super::frame_state::{FrameState, normalized_origin};

/// Complete the referrer of every request in `hints` with the address and policy of its document.
pub(super) fn stamp_referrers(frame: &FrameState, hints: &mut [WireSubresourceHint]) {
    if hints.is_empty() {
        return;
    }
    let page_policy = page_policy(frame);
    let page_origin = normalized_origin(&frame.url);
    for hint in hints {
        let referrer = hint.referrer.get_or_insert_with(WireReferrer::default);
        let requester = hint
            .request_origin
            .as_deref()
            .filter(|origin| !origin.is_empty() && *origin != page_origin);
        // A sandboxed `<iframe>` has the origin "null", but the page asks for its document.
        let from_page = hint.kind == WireSubresourceKind::Document && requester == Some("null");
        let (url, policy) = match requester {
            Some(origin) if !from_page => (document_of_origin(frame, origin), ""),
            _ => (frame.url.clone(), page_policy),
        };
        if referrer.url.is_empty() {
            referrer.url = url;
        }
        if referrer.policy.is_empty() {
            referrer.policy = policy.to_owned();
        }
    }
}

/// Return the referrer policy of the page, or an empty string when the page sets none.
pub(super) fn page_policy(frame: &FrameState) -> &str {
    let tree = &frame.frame_tree;
    meta_referrer_policy(&frame.dom).unwrap_or_else(|| {
        tree.node(tree.root_frame_id())
            .map_or("", |node| node.referrer_policy.as_str())
    })
}

/// Return the referrer policy that the element at `slot` sets for its request.
///
/// [`stamp_referrers`] adds the address of the page later.
pub(super) fn element_referrer(dom: &SlabDom, slot: u32) -> Option<WireReferrer> {
    let policy = element_referrer_policy(dom, slot);
    (!policy.is_empty()).then(|| WireReferrer {
        url: String::new(),
        policy: policy.to_owned(),
    })
}

/// Return the address of the embedded document with `origin`.
///
/// Two documents can share an origin. The origin alone is correct for both of them.
fn document_of_origin(frame: &FrameState, origin: &str) -> String {
    let mut documents = frame
        .frame_tree
        .nodes
        .values()
        .filter(|node| !node.closed && node.origin == origin);
    match (documents.next(), documents.next()) {
        (Some(only), None) => only.url.clone(),
        _ if origin == "null" => String::new(),
        _ => format!("{origin}/"),
    }
}
