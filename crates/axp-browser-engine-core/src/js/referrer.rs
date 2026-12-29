//! Referrer of the requests and page loads that a document starts.

use axp_browser_ipc::WireReferrer;
use axp_browser_proto::parse_referrer_policy;

use crate::dom::SlabDom;
use crate::js::dom_bridge::DomBridgeState;

/// Return the policy of `<meta name="referrer">` in `dom`. The last known one wins.
pub(crate) fn meta_referrer_policy(dom: &SlabDom) -> Option<&'static str> {
    dom.iter_slots()
        .filter(|slot| {
            slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("meta"))
                && slot
                    .attr("name")
                    .is_some_and(|n| n.trim().eq_ignore_ascii_case("referrer"))
        })
        .filter_map(|slot| parse_referrer_policy(slot.attr("content")?))
        .last()
}

/// Return the policy that a link, form, or resource element sets for its own request.
///
/// The value is empty when the element follows the policy of its document.
pub(crate) fn element_referrer_policy(dom: &SlabDom, slot: u32) -> &'static str {
    let Some(node) = dom.get(slot) else {
        return "";
    };
    let no_referrer = node.attr("rel").is_some_and(|rel| {
        rel.split_ascii_whitespace()
            .any(|token| token.eq_ignore_ascii_case("noreferrer"))
    });
    if no_referrer {
        return "no-referrer";
    }
    node.attr("referrerpolicy")
        .and_then(parse_referrer_policy)
        .unwrap_or_default()
}

/// Give the queued fetch `request_id` the referrer policy that its script asked for.
///
/// An empty `policy` keeps the policy of the document.
pub(crate) fn set_fetch_policy(state: &mut DomBridgeState, request_id: u64, policy: String) {
    if policy.is_empty() {
        return;
    }
    if let Some(fetch) = state
        .pending_fetches
        .iter_mut()
        .rfind(|fetch| fetch.request_id == request_id)
    {
        fetch.referrer = Some(WireReferrer {
            url: String::new(),
            policy,
        });
    }
}

/// Return the referrer of a page load that the document `doc_id` starts.
///
/// `element_policy` is the policy of the link or form, or empty.
pub(crate) fn navigation_referrer(
    state: &DomBridgeState,
    doc_id: Option<u32>,
    element_policy: &str,
) -> WireReferrer {
    let document_policy = || {
        state
            .dom_for(doc_id)
            .and_then(meta_referrer_policy)
            .or_else(|| {
                let tree = &state.frame_tree;
                let node = tree.node(tree.frame_id_for_doc(doc_id)?)?;
                parse_referrer_policy(&node.referrer_policy)
            })
            .unwrap_or_default()
    };
    WireReferrer {
        url: state
            .document_base_url_for(doc_id)
            .unwrap_or_default()
            .to_owned(),
        policy: if element_policy.is_empty() {
            document_policy().to_owned()
        } else {
            element_policy.to_owned()
        },
    }
}
