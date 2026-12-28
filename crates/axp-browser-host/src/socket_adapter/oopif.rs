//! Out-of-process iframe helpers for [`SocketPairAdapter`].

use std::sync::atomic::Ordering;

use axp_browser_ipc::{
    HostToRenderer, RendererToHost, WireCrossProcessMessage, WireInputEvent, WireOopifRect,
    WirePageAttention, WireRect,
};

use super::adapter::SocketPairAdapter;
use super::wire_codec::{expect_navigated, unexpected_or_error};
use crate::adapter::{CaptureResult, InputResult, NavigatedState};
use crate::error::HostError;
use crate::oopif_bridge::{CRASHED_SITE_ERROR_HTML, crashed_doc_headers};

impl SocketPairAdapter {
    /// Commit `html` for a cross-site child `<iframe>` in a dedicated site process
    /// with exact viewport, referrer, and frame-tree context from its first script.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn open_url_with_html_direct(
        &self,
        tab_id: u64,
        child_frame_id: u64,
        parent_frame_id: u64,
        top_frame_id: u64,
        parent_length: u32,
        viewport_size: (u32, u32),
        referrer: &str,
        attention: WirePageAttention,
        top_url: &str,
        url: &str,
        html: &str,
    ) -> Result<(NavigatedState, Vec<WireCrossProcessMessage>), HostError> {
        let local_storage_seed = self.load_child_frame_seed(top_url, url);
        let idb_seed = self.load_child_idb_seed(top_url, url);
        let reply = self
            .call(HostToRenderer::OpenChildFrame {
                tab_id,
                child_frame_id,
                parent_frame_id,
                top_frame_id,
                parent_length,
                viewport_width: viewport_size.0.max(1),
                viewport_height: viewport_size.1.max(1),
                referrer: referrer.to_owned(),
                attention,
                url: url.to_owned(),
                html: html.to_owned(),
                top_url: top_url.to_owned(),
                local_storage_seed,
                idb_seed,
            })
            .await?;
        let outbound = match &reply {
            RendererToHost::Navigated {
                outbound_cross_process_messages,
                ..
            } => outbound_cross_process_messages.clone(),
            _ => Vec::new(),
        };
        let navigated = expect_navigated(reply)?;
        self.persist_child_frame_local_storage_writes(top_url, url, navigated.local_storage_writes);
        self.persist_child_idb_ops(top_url, url, &navigated.idb_ops);
        self.record_frame_nav(&navigated.state).await;
        self.record_frame_top_url(navigated.state.frame_id, top_url)
            .await;
        Ok((navigated.state, outbound))
    }

    /// Deliver a host-routed [`WireCrossProcessMessage`] into `frame_id`.
    pub(crate) async fn deliver_cross_process_message(
        &self,
        frame_id: u64,
        message: WireCrossProcessMessage,
    ) -> Result<(), HostError> {
        let _ = self
            .call(HostToRenderer::DeliverCrossProcessMessage { frame_id, message })
            .await?;
        Ok(())
    }

    /// Query layout-resolved rectangles for remote OOPIF child iframes in `frame_id`.
    pub(crate) async fn query_oopif_rects(
        &self,
        frame_id: u64,
    ) -> Result<Vec<WireOopifRect>, HostError> {
        match self
            .call(HostToRenderer::QueryOopifRects { frame_id })
            .await?
        {
            RendererToHost::OopifRects { rects, .. } => Ok(rects),
            other => Err(unexpected_or_error(other, "OopifRects")),
        }
    }

    /// Capture `frame_id` with the iframes that run in other processes.
    pub(super) async fn capture_page(
        &self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
        redact: bool,
    ) -> Result<CaptureResult, HostError> {
        let (mut page, oopif_rects) = self
            .capture_own_process(frame_id, max_width, max_height, redact)
            .await?;
        let Some(bridge) = self.oopif_bridge.as_ref() else {
            return Ok(page);
        };
        for rect in oopif_rects {
            let Ok(Some(child)) = bridge
                .capture_child(rect.child_frame_id, rect.width, rect.height, redact)
                .await
            else {
                continue;
            };
            blit_rgba_rect(
                &mut page.rgba,
                page.width,
                page.height,
                rect.x,
                rect.y,
                &child.rgba,
                child.width,
                child.height,
            );
            push_child_rects(
                &mut page.sensitive_rects,
                (page.width, page.height),
                (rect.x, rect.y),
                &child.sensitive_rects,
            );
        }
        Ok(page)
    }

    /// Capture a frame directly from its own renderer process without recursing into OOPIF children.
    ///
    /// Also returns the places of those children.
    pub(crate) async fn capture_own_process(
        &self,
        frame_id: u64,
        max_width: u32,
        max_height: u32,
        redact: bool,
    ) -> Result<(CaptureResult, Vec<WireOopifRect>), HostError> {
        let command = if redact {
            HostToRenderer::CaptureRedacted {
                frame_id,
                max_width,
                max_height,
            }
        } else {
            HostToRenderer::Capture {
                frame_id,
                max_width,
                max_height,
            }
        };
        match self.call(command).await? {
            RendererToHost::CaptureFrame {
                width,
                height,
                rgba,
                sensitive_rects,
                oopif_rects,
            } => Ok((
                CaptureResult {
                    width,
                    height,
                    rgba,
                    sensitive_rects,
                },
                oopif_rects,
            )),
            other => Err(unexpected_or_error(other, "CaptureFrame")),
        }
    }

    /// Send an input event directly to a frame's own renderer process without OOPIF hit-testing.
    pub(crate) async fn send_input_single_process(
        &self,
        frame_id: u64,
        event: WireInputEvent,
    ) -> Result<InputResult, HostError> {
        match self
            .call(HostToRenderer::InputEvent { frame_id, event })
            .await?
        {
            RendererToHost::InputOutcome(outcome) => Ok(InputResult {
                applied: outcome.applied,
                navigation: outcome.navigation,
                mutation_seq: outcome.mutation_seq,
                cursor: outcome.cursor,
                copied_text: outcome.copied_text,
                follow_up: outcome.follow_up,
                pointer: outcome.pointer,
            }),
            other => Err(unexpected_or_error(other, "InputOutcome")),
        }
    }

    pub(super) async fn frame_tab_id(&self, frame_id: u64) -> u64 {
        self.state
            .lock()
            .await
            .frames
            .get(&frame_id)
            .map_or(1, |m| m.tab_id)
    }

    pub(super) async fn reap_crashed_oopif_children(&self, parent_frame_id: u64) {
        let Some(bridge) = self.oopif_bridge.as_ref() else {
            return;
        };
        for slot in bridge.reap_crashed_children(parent_frame_id).await {
            let sid = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
            let hdrs = crashed_doc_headers(&slot);
            let body = CRASHED_SITE_ERROR_HTML.as_bytes();
            let _ = self
                .push_subresource_with_headers(sid, 200, hdrs, body)
                .await;
        }
    }

    /// Fetch a single `Document` subresource hint using this adapter's origin/cookie/policy context.
    pub(crate) async fn fetch_document_hint(
        &self,
        frame_id: u64,
        hint: axp_browser_ipc::WireSubresourceHint,
    ) -> Option<(String, super::net_bridge::FetchedSubresource)> {
        let base_url = self.frame_url(frame_id).await.unwrap_or_default();
        let client = self.net_client.clone().ok()?;
        let committed_origins = self.frame_committed_origins(frame_id).await;
        let max_bytes = self.max_subresource_bytes();
        let fetch_https = self.fetch_https;
        let profile_id = self.profile_id.clone();
        let base_c = base_url.clone();
        let item = tokio::spawn(async move {
            super::net_bridge::fetch_single_hint(
                &client,
                &base_c,
                &committed_origins,
                hint,
                fetch_https,
                &profile_id,
                max_bytes,
            )
            .await
        })
        .await
        .ok()??;
        Some((base_url, item))
    }

    /// Push a same-site document directly into this renderer process without OOPIF routing,
    /// returning any outbound cross-process messages produced while running its scripts.
    ///
    /// `navigated_slot` names the `<iframe>` when its frame navigated away from its `src`.
    pub(crate) async fn push_same_site_document_direct(
        &self,
        frame_id: u64,
        base_url: &str,
        item: &super::net_bridge::FetchedSubresource,
        navigated_slot: Option<u32>,
    ) -> Vec<WireCrossProcessMessage> {
        let stream_id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
        let mut headers = super::net_bridge::build_subresource_headers(item, frame_id);
        headers
            .extend(navigated_slot.map(|slot| ("x-axp-oopif-slot".to_owned(), slot.to_string())));
        let effective = item
            .final_url
            .as_deref()
            .filter(|u| !u.is_empty())
            .map(str::to_owned)
            .or_else(|| super::net_bridge::resolve_subresource_url(base_url, &item.raw_url));
        if let Some(child_url) = effective {
            self.record_committed_frame_origin(frame_id, &child_url)
                .await;
            let top_url = self.storage_top_url(frame_id, base_url).await;
            let child_seed = self.load_child_local_storage_seed(&top_url, &child_url);
            if !child_seed.is_empty()
                && let Ok(encoded) = serde_json::to_string(&child_seed)
                && encoded.len() <= 32 * 1024
            {
                headers.push(("x-axp-child-storage".to_owned(), encoded));
            }
        }
        self.append_cookie_sync_headers(frame_id, base_url, &mut headers)
            .await;
        match self
            .push_subresource_with_headers_xproc(stream_id, item.status, headers, &item.body)
            .await
        {
            Ok((writes, child_writes, xproc, idb_ops)) => {
                self.persist_frame_storage(frame_id, base_url, writes, child_writes, &idb_ops)
                    .await;
                xproc
            }
            Err(_) => Vec::new(),
        }
    }

    async fn push_subresource_with_headers_xproc(
        &self,
        stream_id: u64,
        status: u16,
        headers: Vec<(String, String)>,
        bytes: &[u8],
    ) -> Result<
        (
            Vec<(String, Option<String>)>,
            Vec<(String, String, Option<String>)>,
            Vec<WireCrossProcessMessage>,
            Vec<axp_browser_ipc::WireIdbOp>,
        ),
        HostError,
    > {
        let reply = self
            .call(HostToRenderer::SubresourceHeaders {
                stream_id,
                status,
                headers,
                total_len: Some(bytes.len() as u64),
            })
            .await?;
        let (mut remaining_credits, mut writes, mut child_writes, mut idb_ops) =
            super::wire_codec::check_subresource_ack_with_idb(reply, stream_id)?;
        let mut xproc = Vec::new();
        let chunks: Vec<&[u8]> = if bytes.is_empty() {
            vec![&[]]
        } else {
            bytes
                .chunks(axp_browser_ipc::MAX_SUBRESOURCE_CHUNK_BYTES)
                .collect()
        };
        let last_idx = chunks.len().saturating_sub(1);
        for (idx, chunk) in chunks.into_iter().enumerate() {
            if remaining_credits == 0 {
                return Err(HostError::Ipc(
                    "renderer granted zero subresource credits".to_owned(),
                ));
            }
            remaining_credits -= 1;
            let seq = u32::try_from(idx)
                .map_err(|_| HostError::InvalidParams("subresource chunk index overflow".into()))?;
            let reply = self
                .call(HostToRenderer::SubresourceChunk {
                    stream_id,
                    seq,
                    bytes: chunk.to_vec(),
                    eof: idx == last_idx,
                })
                .await?;
            match reply {
                RendererToHost::SubresourceAck {
                    stream_id: ack_id,
                    credits,
                    local_storage_writes,
                    child_storage_writes,
                    outbound_cross_process_messages,
                    idb_ops: chunk_idb_ops,
                } if ack_id == stream_id => {
                    remaining_credits = remaining_credits.saturating_add(credits);
                    writes.extend(local_storage_writes);
                    child_writes.extend(child_storage_writes);
                    xproc.extend(outbound_cross_process_messages);
                    idb_ops.extend(chunk_idb_ops);
                }
                other => {
                    let _ = super::wire_codec::check_subresource_ack_with_idb(other, stream_id)?;
                }
            }
        }
        Ok((writes, child_writes, xproc, idb_ops))
    }

    /// Show the error document in the `<iframe>` at `iframe_slot` of `frame_id`.
    pub(crate) async fn push_iframe_error_document(
        &self,
        frame_id: u64,
        item: &super::net_bridge::FetchedSubresource,
        iframe_slot: u32,
    ) {
        let stream_id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
        let mut headers = super::net_bridge::build_subresource_headers(item, frame_id);
        headers.push(("content-type".to_owned(), "text/html".to_owned()));
        headers.push(("x-axp-replace-crashed".to_owned(), "1".to_owned()));
        headers.push(("x-axp-oopif-slot".to_owned(), iframe_slot.to_string()));
        let body = CRASHED_SITE_ERROR_HTML.as_bytes();
        let _ = self
            .push_subresource_with_headers(stream_id, 200, headers, body)
            .await;
    }

    /// Close `frame_id` in this renderer. The other frames of its tab stay open.
    pub(crate) async fn close_frame(&self, frame_id: u64) {
        let _ = self.call(HostToRenderer::CloseFrame { frame_id }).await;
        self.forget_frame(frame_id).await;
    }

    /// Push only a lightweight OOPIF placeholder document for a cross-site iframe slot.
    pub(crate) async fn push_oopif_placeholder(
        &self,
        frame_id: u64,
        item: &super::net_bridge::FetchedSubresource,
        child_frame_id: u64,
        origin: &str,
        iframe_slot: u32,
    ) {
        let sid = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
        let mut h = super::net_bridge::build_subresource_headers(item, frame_id);
        h.push(("content-type".to_owned(), "text/html".to_owned()));
        h.push((
            "x-axp-oopif-frame-id".to_owned(),
            child_frame_id.to_string(),
        ));
        h.push(("x-axp-oopif-origin".to_owned(), origin.to_owned()));
        h.push(("x-axp-oopif-slot".to_owned(), iframe_slot.to_string()));
        let placeholder = b"<!doctype html><body></body>";
        let _ = self
            .push_subresource_with_headers(sid, 200, h, placeholder)
            .await;
    }
}

/// Draw a child RGBA8 image onto a parent RGBA8 buffer at `(dst_x, dst_y)`.
///
/// Parts outside the parent are cut off.
#[allow(clippy::too_many_arguments)]
fn blit_rgba_rect(
    parent_rgba: &mut [u8],
    parent_w: u32,
    parent_h: u32,
    dst_x: i32,
    dst_y: i32,
    child_rgba: &[u8],
    child_w: u32,
    child_h: u32,
) {
    // `(first source pixel, first destination pixel, count)` along one axis.
    let clip = |dst: i32, child: u32, parent: u32| {
        let skipped = if dst < 0 { dst.unsigned_abs() } else { 0 };
        let start = u32::try_from(dst).unwrap_or(0);
        let count = child
            .saturating_sub(skipped)
            .min(parent.saturating_sub(start));
        (skipped as usize, start as usize, count as usize)
    };
    let (src_x, dst_x, cols) = clip(dst_x, child_w, parent_w);
    let (src_y, dst_y, rows) = clip(dst_y, child_h, parent_h);
    let row_bytes = cols.saturating_mul(4);
    if row_bytes == 0 {
        return;
    }
    let offset = |x: usize, y: usize, width: u32| {
        y.saturating_mul(width as usize)
            .saturating_add(x)
            .saturating_mul(4)
    };
    for row in 0..rows {
        let src = offset(src_x, src_y + row, child_w);
        let dst = offset(dst_x, dst_y + row, parent_w);
        if let Some(from) = child_rgba.get(src..src.saturating_add(row_bytes))
            && let Some(to) = parent_rgba.get_mut(dst..dst.saturating_add(row_bytes))
        {
            to.copy_from_slice(from);
        }
    }
}

/// Add the sensitive areas of a child image at `origin` to those of its parent image.
///
/// Parts outside the parent are cut off.
fn push_child_rects(
    parent: &mut Vec<WireRect>,
    parent_size: (u32, u32),
    origin: (i32, i32),
    child: &[WireRect],
) {
    // `(start, length)` along one axis.
    let clip = |origin: i32, start: u32, len: u32, max: u32| {
        let from = i64::from(origin) + i64::from(start);
        let first = from.clamp(0, i64::from(max));
        let last = (from + i64::from(len)).clamp(0, i64::from(max));
        (first as u32, (last - first) as u32)
    };
    for rect in child {
        let (x, width) = clip(origin.0, rect.x, rect.width, parent_size.0);
        let (y, height) = clip(origin.1, rect.y, rect.height, parent_size.1);
        if width > 0 && height > 0 {
            parent.push(WireRect {
                x,
                y,
                width,
                height,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use axp_browser_ipc::WireRect;

    use super::{blit_rgba_rect, push_child_rects};

    #[test]
    fn sensitive_areas_of_a_child_move_to_its_place_and_stay_inside_the_parent() {
        let rect = |x, y, width, height| WireRect {
            x,
            y,
            width,
            height,
        };
        let mut rects = vec![rect(1, 1, 2, 2)];
        let child = [rect(5, 5, 20, 10), rect(90, 0, 10, 10)];
        push_child_rects(&mut rects, (100, 50), (-10, 42), &child);
        assert_eq!(
            rects,
            [rect(1, 1, 2, 2), rect(0, 47, 15, 3), rect(80, 42, 10, 8)]
        );
    }

    #[test]
    fn a_child_image_that_is_partly_scrolled_out_keeps_its_place() {
        // 2x2 child with one value per pixel, on a 3x3 parent.
        let child: Vec<u8> = [1u8, 2, 3, 4].iter().flat_map(|&v| [v; 4]).collect();
        let draw = |x, y| {
            let mut parent = vec![0u8; 3 * 3 * 4];
            blit_rgba_rect(&mut parent, 3, 3, x, y, &child, 2, 2);
            parent.chunks(4).map(|p| p[0]).collect::<Vec<_>>()
        };
        assert_eq!(draw(1, 1), [0, 0, 0, 0, 1, 2, 0, 3, 4]);
        assert_eq!(draw(-1, -1), [4, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(draw(2, 0), [0, 0, 1, 0, 0, 3, 0, 0, 0]);
        assert_eq!(draw(-2, 0), [0; 9]);
        assert_eq!(draw(0, 5), [0; 9]);
    }
}
