//! Links that save their target: the `download` attribute, and a click with Alt.

use axp_browser_ipc::WireWindowMessage;
use ecmar::{EcmaResult, Vm};
use url::Url;

use super::frame_nav::{page_request, sandbox_allows};
use crate::engine::CrossAgentMessage;
use crate::js::autoplay::AutoplayState;
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{get_vm_data_mut, init_vm_data};
use crate::js::monotonic_now_ms;

/// Most bytes of a `data:` address that the person can save.
const MAX_DATA_FILE_BYTES: usize = 256 * 1024 * 1024;

fn has_scheme(url: &str, scheme: &str) -> bool {
    url.get(..scheme.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
        && url.as_bytes().get(scheme.len()) == Some(&b':')
}

/// Return whether only the page has the bytes of `url`.
fn is_page_file(url: &str) -> bool {
    has_scheme(url, "blob") || has_scheme(url, "data")
}

/// Return whether the `download` attribute of a link to `url` counts in a document of `origin`.
///
/// A link to another origin loads as usual, so a page cannot pass off a file of that origin.
pub(super) fn obeys_download_attribute(origin: &str, url: &str) -> bool {
    if is_page_file(url) {
        return true;
    }
    match (Url::parse(origin), Url::parse(url)) {
        (Ok(page), Ok(file)) => page.origin().is_tuple() && page.origin() == file.origin(),
        _ => false,
    }
}

/// Keep the bytes of `url` until the host has them. Return `false` when there are none.
pub(super) fn hold_file(vm: &mut Vm, url: &str) -> EcmaResult<bool> {
    let file = if has_scheme(url, "data") {
        crate::js::data_url::decode_data_url(url, MAX_DATA_FILE_BYTES).map(|answer| {
            let kind = answer.headers.into_iter().next();
            let bytes = std::sync::Arc::unwrap_or_clone(answer.body_bytes);
            (bytes, kind.map(|(_, kind)| kind).unwrap_or_default())
        })
    } else {
        crate::js::blob::lookup_blob(vm, url)
    };
    let Some((bytes, content_type)) = file else {
        return Ok(false);
    };
    with_bridge(vm, |st| {
        st.frame_tree.page_files.hold(url, bytes, content_type)
    })
}

/// Ask the browser to save `url` for the document `doc_id`. `name` is the name from the page.
///
/// A page can save one file without an action of the person. More files need one.
pub(super) fn save_link(
    vm: &mut Vm,
    doc_id: Option<u32>,
    url: String,
    name: Option<String>,
    referrer_policy: &str,
) -> EcmaResult<()> {
    if !sandbox_allows(vm, doc_id, "allow-downloads")? {
        return Ok(());
    }
    let now_ms = monotonic_now_ms();
    init_vm_data(vm, AutoplayState::default());
    let is_allowed =
        get_vm_data_mut::<AutoplayState>(vm).is_some_and(|state| state.allow_download(now_ms));
    if !is_allowed {
        return Ok(());
    }
    if is_page_file(&url) {
        if !hold_file(vm, &url)? {
            return Ok(());
        }
    } else if !has_scheme(&url, "http") && !has_scheme(&url, "https") {
        return Ok(());
    }
    let navigation = page_request(vm, doc_id, url, None, referrer_policy)?;
    let name = name.filter(|name| !name.trim().is_empty());
    with_bridge(vm, |st| {
        let message = WireWindowMessage::Download { navigation, name };
        st.outbound_agent_messages
            .push(CrossAgentMessage::Window(message));
    })
}
