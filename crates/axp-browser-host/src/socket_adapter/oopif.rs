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
use crate::oopif_bridge::OopifProcessPoolBridge;
use crate::oopif_bridge::{CRASHED_SITE_ERROR_HTML, crashed_doc_headers};

/// Deepest iframe that a picture shows.
const MAX_FRAME_DEPTH: usize = 8;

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
        // The page keeps its record and its fetches when it takes a document of its origin in.
        let is_in_page = navigated.state.frame_id == top_frame_id && child_frame_id != top_frame_id;
        if !is_in_page {
            self.record_frame_nav(&navigated.state).await;
            self.record_frame_top_url(navigated.state.frame_id, top_url)
                .await;
        }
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

    /// Return the iframe of another process that takes the mouse at `(x, y)` in `frame_id`.
    pub(super) async fn oopif_at(&self, frame_id: u64, x: u32, y: u32) -> Option<WireOopifRect> {
        let query = HostToRenderer::QueryOopifAt { frame_id, x, y };
        match self.call(query).await {
            Ok(RendererToHost::OopifRects { rects, .. }) => rects.into_iter().next(),
            _ => None,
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
        let Some(bridge) = self.oopif_bridge.as_ref() else {
            let capture = self.capture_own_process(frame_id, max_width, max_height, redact);
            return capture.await.map(|(page, _)| page);
        };
        let mut page = self
            .capture_with_frames(bridge, frame_id, (max_width, max_height), redact, 0)
            .await?;
        fill_with_white(&mut page.rgba);
        Ok(page)
    }

    /// Capture `frame_id`, and paint the iframes of other processes into the holes of its picture.
    pub(crate) async fn capture_with_frames(
        &self,
        bridge: &OopifProcessPoolBridge,
        frame_id: u64,
        size: (u32, u32),
        redact: bool,
        depth: usize,
    ) -> Result<CaptureResult, HostError> {
        let (mut page, rects) = self
            .capture_own_process(frame_id, size.0, size.1, redact)
            .await?;
        if rects.is_empty() || depth >= MAX_FRAME_DEPTH {
            return Ok(page);
        }
        let mut children = Vec::with_capacity(rects.len());
        for rect in &rects {
            let size = (rect.width, rect.height);
            let capture =
                bridge.capture_child(rect.child_frame_id, size, redact, depth.saturating_add(1));
            children.push(Box::pin(capture).await.ok().flatten());
        }
        let is_clear =
            |child: &CaptureResult| child.rgba.as_chunks::<4>().0.iter().any(|px| px[3] != 255);
        let behind = if children
            .iter()
            .any(|child| child.as_ref().is_none_or(is_clear))
        {
            let command = HostToRenderer::CaptureBehindFrames {
                frame_id,
                max_width: size.0,
                max_height: size.1,
                redact,
            };
            // Without it, white shows behind the iframes.
            let behind = self.capture_with(command).await.ok();
            behind
                .map(|(behind, _)| behind)
                .filter(|behind| (behind.width, behind.height) == (page.width, page.height))
        } else {
            None
        };
        // The last iframe is on top. It closes its hole before the iframes under it.
        for (rect, child) in rects.iter().zip(&children).rev() {
            fill_hole(&mut page, rect, child.as_ref(), behind.as_ref());
            if let Some(child) = child {
                push_child_rects(
                    &mut page.sensitive_rects,
                    (page.width, page.height),
                    (rect.x, rect.y),
                    &child.sensitive_rects,
                );
            }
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
        self.capture_with(command).await
    }

    async fn capture_with(
        &self,
        command: HostToRenderer,
    ) -> Result<(CaptureResult, Vec<WireOopifRect>), HostError> {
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

/// Paint `child` into the hole of `page` at `rect`, under what the page painted over it.
///
/// `behind` is the page without holes. It shows through a transparent child.
fn fill_hole(
    page: &mut CaptureResult,
    rect: &WireOopifRect,
    child: Option<&CaptureResult>,
    behind: Option<&CaptureResult>,
) {
    // First and last pixel of the page along one axis.
    let span = |start: i32, size: u32, page: u32| {
        let end = i64::from(start) + i64::from(size);
        let clip = |at: i64| at.clamp(0, i64::from(page)) as usize;
        clip(i64::from(start))..clip(end)
    };
    let index = |x: usize, y: usize, width: u32| (y * width as usize + x) * 4;
    let width = page.width;
    let columns = span(rect.x, rect.width, width);
    for y in span(rect.y, rect.height, page.height) {
        for x in columns.clone() {
            let at = index(x, y, width);
            let Some(pixel) = page.rgba.get_mut(at..at + 4) else {
                return;
            };
            if pixel[3] == 255 {
                continue;
            }
            let inside = (
                (x as i64 - i64::from(rect.x)) as usize,
                (y as i64 - i64::from(rect.y)) as usize,
            );
            let new = child
                .filter(|child| inside.0 < child.width as usize && inside.1 < child.height as usize)
                .and_then(|child| {
                    let at = index(inside.0, inside.1, child.width);
                    child.rgba.get(at..at + 4)
                });
            let old = behind.map_or(Some([255; 4].as_slice()), |b| b.rgba.get(at..at + 4));
            blend_into_hole(pixel, new.unwrap_or(&[0; 4]), old.unwrap_or(&[255; 4]));
        }
    }
}

/// Fill the transparent part of `pixel` with `new`, and with `old` where `new` is transparent.
/// `old` is the pixel of the same page without the hole.
fn blend_into_hole(pixel: &mut [u8], new: &[u8], old: &[u8]) {
    let part = |px: &[u8]| px.get(3).map_or(0.0, |a| f32::from(*a) / 255.0);
    let (over, new_part, old_part) = (part(pixel), part(new), part(old));
    let shown_new = (1.0 - over) * new_part;
    // `old` has the part over the hole too.
    let shown_old = (old_part - over).max(0.0) * (1.0 - new_part);
    let all = over + shown_new + shown_old;
    if all <= 0.0 {
        return;
    }
    for channel in 0..3 {
        let value = |px: &[u8]| px.get(channel).map_or(0.0, |v| f32::from(*v));
        let own = value(pixel) * over;
        let under = (value(old) * old_part - own).max(0.0) * (1.0 - new_part);
        let sum = own + value(new) * shown_new + under;
        if let Some(out) = pixel.get_mut(channel) {
            *out = (sum / all).round().clamp(0.0, 255.0) as u8;
        }
    }
    if let Some(alpha) = pixel.get_mut(3) {
        *alpha = (all * 255.0).round().clamp(0.0, 255.0) as u8;
    }
}

/// Put `rgba` on white where no iframe filled a hole.
fn fill_with_white(rgba: &mut [u8]) {
    for pixel in rgba
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .filter(|pixel| pixel[3] != 255)
    {
        blend_into_hole(pixel, &[0; 4], &[255; 4]);
        pixel[3] = 255;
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
    use axp_browser_ipc::{WireOopifRect, WireRect};

    use super::{fill_hole, fill_with_white, push_child_rects};
    use crate::adapter::CaptureResult;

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

    fn picture(width: u32, height: u32, pixels: &[[u8; 4]]) -> CaptureResult {
        CaptureResult {
            width,
            height,
            rgba: pixels.concat(),
            sensitive_rects: Vec::new(),
        }
    }

    fn place(x: i32, y: i32, width: u32, height: u32) -> WireOopifRect {
        WireOopifRect {
            child_frame_id: 1,
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn a_child_image_that_is_partly_scrolled_out_keeps_its_place() {
        // 2x2 child with one value per pixel, on a 3x3 parent.
        let child = picture(2, 2, &[1_u8, 2, 3, 4].map(|v| [v, v, v, 255]));
        let draw = |x, y| {
            let mut parent = picture(3, 3, &[[0; 4]; 9]);
            fill_hole(&mut parent, &place(x, y, 2, 2), Some(&child), None);
            parent.rgba.chunks(4).map(|p| p[0]).collect::<Vec<_>>()
        };
        assert_eq!(draw(1, 1), [0, 0, 0, 0, 1, 2, 0, 3, 4]);
        assert_eq!(draw(-1, -1), [4, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(draw(2, 0), [0, 0, 1, 0, 0, 3, 0, 0, 0]);
        assert_eq!(draw(-2, 0), [0; 9]);
        assert_eq!(draw(0, 5), [0; 9]);
    }

    #[test]
    fn the_page_shows_over_an_iframe_and_behind_a_transparent_one() {
        let (red, blue) = ([255, 0, 0, 255], [0, 0, 255, 255]);
        // Full cover, no cover, and a black shadow of one half.
        let holes = picture(3, 1, &[red, [0; 4], [0, 0, 0, 128]]);
        let behind = picture(3, 1, &[red, red, [127, 0, 0, 255]]);
        let fill = |child: Option<[u8; 4]>| {
            let child = child.map(|color| picture(3, 1, &[color; 3]));
            let mut page = holes.clone();
            fill_hole(&mut page, &place(0, 0, 3, 1), child.as_ref(), Some(&behind));
            page.rgba.chunks(4).map(<[u8]>::to_vec).collect::<Vec<_>>()
        };
        assert_eq!(fill(Some(blue)), [red, blue, [0, 0, 127, 255]]);
        assert_eq!(fill(Some([0; 4])), [red, red, [127, 0, 0, 255]]);
        assert_eq!(fill(None), [red, red, [127, 0, 0, 255]]);
        assert_eq!(fill(Some([0, 0, 255, 128]))[1], [127, 0, 128, 255]);
        let mut rgba = vec![9, 9, 9, 255, 0, 0, 0, 0];
        fill_with_white(&mut rgba);
        assert_eq!(rgba, [9, 9, 9, 255, 255, 255, 255, 255]);
    }
}
