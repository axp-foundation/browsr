//! Host requests for the network fetches that scripts start.

use browsr_ipc::{WireSubresourceHint, WireSubresourceKind};

use crate::js::JsPendingFetch;

use super::subresource_ingest_helpers::is_data_url;

pub(super) fn append_pending_fetch_hints(
    hints: &mut Vec<WireSubresourceHint>,
    pending_fetches: &[JsPendingFetch],
) {
    for pf in pending_fetches {
        let trimmed = pf.url.trim();
        if trimmed.is_empty() || is_data_url(trimmed) {
            continue;
        }
        hints.push(WireSubresourceHint {
            kind: WireSubresourceKind::Fetch,
            raw_url: trimmed.to_owned(),
            method: Some(pf.method.clone()),
            headers: pf.headers.clone(),
            body: pf.body.clone(),
            credentials: pf.credentials.into(),
            timeout_ms: pf.timeout_ms,
            request_id: Some(pf.request_id),
            revalidation_etag: pf.revalidation_etag.clone(),
            request_origin: pf.request_origin.clone(),
            iframe_slot: None,
            iframe_size: None,
            referrer: pf.referrer.clone().map(Into::into),
            blocks_files: false,
        });
    }
}

pub(super) fn drain_subresource_hints(
    queue: &mut Vec<WireSubresourceHint>,
    max_hints: usize,
) -> Vec<WireSubresourceHint> {
    if queue.len() <= max_hints {
        return std::mem::take(queue);
    }
    let rest = queue.split_off(max_hints);
    std::mem::replace(queue, rest)
}
