//! Child `<iframe>` static `srcdoc` parsing, compositing, observation, and search helpers.

use std::collections::HashMap;

use axp_browser_ipc::{
    MAX_NODES_PER_PATCH, WireNodeRef, WireOopifRect, WireProjectionPatch, WireRect,
};

use crate::css::{ComputedStyle, StyleMap, compute_styles};
use crate::dom::{SlabDom, parse_html_chunked};
use crate::js::{ChildFrameDoc, parse_iframe_sandbox_flags};
use crate::layout::{LayoutBox, LayoutTree, Rect, Viewport, compute_layout};
use crate::project::{
    collect_sensitive_wire_rects, find_wire_refs_with_layout,
    project_snapshot_with_layout_and_focus,
};
use crate::raster::{
    EmbeddedContent, EmbeddedFrame, EmbeddedFrames, MAX_CAPTURE_DIM, PaintContext, RasterFrame,
    ShownScrollBars, paint_page_bars, render_rgba_with_text_font_resolver_inner,
};

use super::child_frames::{ChildRef, child_at, child_view, user_scroll_limit};
use super::frame_state::FrameState;
use super::frame_tree::EngineFrameTree;
use super::viewport::styles_in_viewport;

const MAX_IFRAME_PAINT_DEPTH: usize = 4;

/// Parse static `<iframe srcdoc="...">` elements into `child_frames` even on pages without scripts.
pub(super) fn populate_static_srcdoc_children(
    dom: &SlabDom,
    base_url: &str,
    child_frames: &mut HashMap<u32, ChildFrameDoc>,
    frame_tree: &mut EngineFrameTree,
) {
    let base_origin = super::frame_state::normalized_origin(base_url);
    for slot in dom.iter_slots() {
        if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe")) {
            continue;
        }
        if !dom.is_connected(slot.slot_index) {
            continue;
        }
        if child_frames.contains_key(&slot.slot_index) {
            continue;
        }
        let Some(srcdoc) = slot.attr("srcdoc") else {
            continue;
        };
        let (opaque_origin, allow_scripts) = parse_iframe_sandbox_flags(slot.attr("sandbox"));
        let child_dom = parse_html_chunked(srcdoc);
        let name = slot.attr("name").unwrap_or("");
        let (child_fid, _doc_id) = frame_tree.resolve_or_attach_child(None, slot.slot_index, name);
        let child_origin = if opaque_origin {
            "null"
        } else {
            base_origin.as_str()
        };
        frame_tree.update_navigation(
            child_fid,
            "about:srcdoc",
            child_origin,
            opaque_origin,
            allow_scripts,
        );
        child_frames.insert(
            slot.slot_index,
            ChildFrameDoc {
                dom: child_dom,
                url: "about:srcdoc".to_owned(),
                generation: slot.generation,
                loaded: false,
                refetch: false,
                keeps_document: false,
                scroll: (0.0, 0.0),
                write_buf: String::new(),
                opaque_origin,
                allow_scripts,
                inherited_origin_url: Some(base_url.to_owned()),
            },
        );
    }
}

/// Populate `iframe_size` hints from computed layout boxes and styles.
pub(super) fn apply_layout_iframe_sizes(
    all_subresources: &mut [axp_browser_ipc::WireSubresourceHint],
    layout: &LayoutTree,
    styles: &StyleMap,
) {
    for hint in all_subresources {
        if let Some(slot_idx) = hint.iframe_slot
            && let Some(box_) = layout.boxes().iter().find(|b| b.slot_index == slot_idx)
        {
            let content = iframe_content_box(box_, styles.get(&slot_idx));
            if content.width >= 1.0 && content.height >= 1.0 {
                hint.iframe_size =
                    Some((content.width.round() as u32, content.height.round() as u32));
            }
        }
    }
}

/// Compute the inner content rectangle of an `<iframe>` box after subtracting border and padding.
#[must_use]
pub(super) fn iframe_content_box(box_: &LayoutBox, style: Option<&ComputedStyle>) -> Rect {
    let bw = finite_non_neg(box_.border_width);
    let (pl, pr, pt, pb) = style.map_or((0.0, 0.0, 0.0, 0.0), |s| {
        (
            finite_non_neg(s.padding.left),
            finite_non_neg(s.padding.right),
            finite_non_neg(s.padding.top),
            finite_non_neg(s.padding.bottom),
        )
    });
    let x = box_.bounds.x + bw + pl;
    let y = box_.bounds.y + bw + pt;
    let width = (box_.bounds.width - 2.0 * bw - pl - pr).max(0.0);
    let height = (box_.bounds.height - 2.0 * bw - pt - pb).max(0.0);
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// Compute the content-box viewport `(width, height)` for an `<iframe>` element in `frame`,
/// falling back to HTML `width`/`height` attributes or `300x150` when not yet laid out.
pub(super) fn compute_iframe_viewport_size(frame: &mut FrameState, iframe_slot: u32) -> (u32, u32) {
    frame.ensure_layout_fresh();
    if let Some(box_) = frame
        .layout
        .boxes()
        .iter()
        .find(|b| b.slot_index == iframe_slot)
    {
        let content = iframe_content_box(box_, frame.styles.get(&iframe_slot));
        if content.width >= 1.0 && content.height >= 1.0 {
            return (content.width.round() as u32, content.height.round() as u32);
        }
    }
    iframe_attr_viewport_size(&frame.dom, iframe_slot)
}

/// Parse HTML `width`/`height` attributes on `iframe_slot`, defaulting to `(300, 150)`.
#[must_use]
pub(super) fn iframe_attr_viewport_size(dom: &SlabDom, iframe_slot: u32) -> (u32, u32) {
    let parse_dim = |name: &str, fallback: u32| -> u32 {
        dom.get(iframe_slot)
            .and_then(|n| n.attr(name))
            .and_then(|raw| raw.trim().trim_end_matches("px").trim().parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v >= 1.0)
            .map_or(fallback, |v| v.round() as u32)
    };
    (parse_dim("width", 300), parse_dim("height", 150))
}

/// Render `frame` at `(max_width, max_height)` CSS pixels with all visible child iframes, and
/// return [`axp_browser_ipc::RendererToHost::CaptureFrame`].
///
/// With `redact`, sensitive content is never painted, also in child iframes. The picture has a
/// transparent hole for each iframe of another process when `has_holes` is set.
pub(super) fn capture_frame_with_iframes<'f, F>(
    frame: &FrameState,
    (max_width, max_height): (u32, u32),
    redact: bool,
    has_holes: bool,
    paint_ctx: &PaintContext<'_>,
    resolve_font: F,
) -> Result<axp_browser_ipc::RendererToHost, crate::error::CoreEngineError>
where
    F: Fn(Option<&str>, u16, bool, Option<&str>) -> Option<&'f [u8]>,
{
    let layout = &frame.layout;
    let painter = Painter {
        frame,
        redact,
        page: paint_ctx,
        resolve_font: &resolve_font,
    };
    let size = (
        max_width.clamp(1, MAX_CAPTURE_DIM),
        max_height.clamp(1, MAX_CAPTURE_DIM),
    );
    let mut sensitive_rects =
        collect_sensitive_wire_rects(&frame.dom, layout, &frame.styles, size.0, size.1);
    let page = Document {
        dom: &frame.dom,
        layout,
        styles: &frame.styles,
    };
    let mut embedded = painter.embedded_frames(None, page, size, &mut sensitive_rects, 0);
    let mut oopif_rects = super::oopif_routing::collect_oopif_rects(frame);
    let sx = size.0 as f32 / frame.viewport.width.max(1.0);
    let sy = size.1 as f32 / frame.viewport.height.max(1.0);
    for rect in &mut oopif_rects {
        rect.x = (rect.x as f32 * sx).round() as i32;
        rect.y = (rect.y as f32 * sy).round() as i32;
        rect.width = (rect.width as f32 * sx).round().max(1.0) as u32;
        rect.height = (rect.height as f32 * sy).round().max(1.0) as u32;
    }
    if has_holes {
        add_holes(frame, &oopif_rects, (sx, sy), &mut embedded);
    }
    let paint_ctx = PaintContext {
        embedded: Some(&embedded),
        is_transparent: frame.frame_tree.is_embedded(),
        ..*paint_ctx
    };
    let raster = painter.paint(page, &paint_ctx, size)?;
    Ok(axp_browser_ipc::RendererToHost::CaptureFrame {
        width: raster.width,
        height: raster.height,
        rgba: raster.rgba,
        sensitive_rects,
        oopif_rects,
    })
}

/// Render the document `child` of `frame`, whose iframe is in a page of another process.
pub(super) fn capture_child_document<'f, F>(
    frame: &FrameState,
    child: &ChildRef,
    size: (u32, u32),
    redact: bool,
    paint_ctx: &PaintContext<'_>,
    resolve_font: F,
) -> Result<axp_browser_ipc::RendererToHost, crate::error::CoreEngineError>
where
    F: Fn(Option<&str>, u16, bool, Option<&str>) -> Option<&'f [u8]>,
{
    let painter = Painter {
        frame,
        redact,
        page: paint_ctx,
        resolve_font: &resolve_font,
    };
    let size = (
        size.0.clamp(1, MAX_CAPTURE_DIM),
        size.1.clamp(1, MAX_CAPTURE_DIM),
    );
    let css_size = (size.0 as f32, size.1 as f32);
    let mut sensitive_rects = Vec::new();
    let raster = painter
        .paint_child(child, css_size, size, &mut sensitive_rects, 0)
        .ok_or(crate::error::CoreEngineError::UnknownFrame(child.frame_id))?;
    Ok(axp_browser_ipc::RendererToHost::CaptureFrame {
        width: raster.width,
        height: raster.height,
        rgba: raster.rgba,
        sensitive_rects,
        oopif_rects: Vec::new(),
    })
}

/// Add a hole at each place in `rects`, where the host paints a document of another process.
fn add_holes(
    frame: &FrameState,
    rects: &[WireOopifRect],
    (sx, sy): (f32, f32),
    embedded: &mut EmbeddedFrames,
) {
    let tree = &frame.frame_tree;
    let slots: HashMap<u64, u32> = tree
        .remote_children_of(tree.current_doc_frame_id())
        .into_iter()
        .collect();
    let vp = frame.viewport;
    for rect in rects {
        let Some(&slot) = slots.get(&rect.child_frame_id) else {
            continue;
        };
        let Some(b) = frame.layout.get(slot) else {
            continue;
        };
        let hole = EmbeddedFrame {
            offset: (
                f64::from(rect.x) - f64::from((b.bounds.x - vp.scroll_x) * sx),
                f64::from(rect.y) - f64::from((b.bounds.y - vp.scroll_y) * sy),
            ),
            width: rect.width,
            height: rect.height,
            content: EmbeddedContent::OtherProcess,
        };
        embedded.insert(slot, hole);
    }
}

/// Paint the scroll bars of a whole document over its picture and over the iframes in it.
fn paint_document_bars(
    rgba: &mut [u8],
    size: (u32, u32),
    dom: &SlabDom,
    layout: &LayoutTree,
    styles: &StyleMap,
    shown: Option<ShownScrollBars>,
) {
    if let Some(shown) = shown {
        let view = layout.viewport();
        let limit = user_scroll_limit(layout, view.width, view.height);
        paint_page_bars(rgba, size, dom, layout, styles, limit, shown);
    }
}

/// Paint resources of `child`: those of the page, with the videos of its own document.
fn child_paint_context<'a>(
    frame: &'a FrameState,
    child: &ChildRef,
    page: &PaintContext<'a>,
) -> PaintContext<'a> {
    PaintContext {
        font_bytes: page.font_bytes,
        images: page.images,
        base_url: page.base_url,
        video_frames: super::media_frames::child_pictures(frame, child),
        canvas_frames: page.canvas_frames,
        focused_slot: frame
            .child_input
            .focused
            .filter(|element| element.frame_id == child.frame_id)
            .map(|element| element.slot),
        hides_caret: page.hides_caret,
        selection_bg: page.selection_bg,
        scroll_bars: page
            .scroll_bars
            .map(|_| frame.buttons.scroll_bars.shown_in(Some(child.frame_id))),
        embedded: None,
        is_transparent: true,
    }
}

/// One document with its layout.
#[derive(Clone, Copy)]
struct Document<'a> {
    dom: &'a SlabDom,
    layout: &'a LayoutTree,
    styles: &'a StyleMap,
}

/// Painter of a page and of the documents in it.
struct Painter<'a, F> {
    frame: &'a FrameState,
    redact: bool,
    page: &'a PaintContext<'a>,
    resolve_font: &'a F,
}

impl<'f, F> Painter<'_, F>
where
    F: Fn(Option<&str>, u16, bool, Option<&str>) -> Option<&'f [u8]>,
{
    /// Paint one document and its scroll bars.
    fn paint(
        &self,
        document: Document<'_>,
        paint_ctx: &PaintContext<'_>,
        size: (u32, u32),
    ) -> Result<RasterFrame, crate::error::CoreEngineError> {
        let Document {
            dom,
            layout,
            styles,
        } = document;
        let (width, height) = size;
        let mut raster = render_rgba_with_text_font_resolver_inner(
            dom,
            layout,
            styles,
            paint_ctx,
            self.resolve_font,
            width,
            height,
            self.redact,
        )?;
        let size = (raster.width, raster.height);
        let shown = paint_ctx.scroll_bars;
        paint_document_bars(&mut raster.rgba, size, dom, layout, styles, shown);
        Ok(raster)
    }

    /// Paint the documents of all visible iframes in `document`, whose picture has `size`. Add
    /// their sensitive areas to `sensitive_rects`.
    fn embedded_frames(
        &self,
        parent: Option<&ChildRef>,
        document: Document<'_>,
        size: (u32, u32),
        sensitive_rects: &mut Vec<WireRect>,
        depth: usize,
    ) -> EmbeddedFrames {
        let mut embedded = EmbeddedFrames::new();
        if depth >= MAX_IFRAME_PAINT_DEPTH {
            return embedded;
        }
        for b in document.layout.boxes().iter().filter(|b| b.visible) {
            let is_iframe = document
                .dom
                .get(b.slot_index)
                .and_then(|node| node.tag())
                .is_some_and(|tag| tag.eq_ignore_ascii_case("iframe"));
            if is_iframe
                && let Some(child) = child_at(self.frame, parent, b.slot_index, b.slot_generation)
                && let Some(content) =
                    self.embedded_frame(&child, b, document, size, sensitive_rects, depth)
            {
                embedded.insert(b.slot_index, content);
            }
        }
        embedded
    }

    /// Paint the document `child` in a viewport of `css_size`, as a picture of `size` pixels.
    fn paint_child(
        &self,
        child: &ChildRef,
        css_size: (f32, f32),
        size: (u32, u32),
        sensitive_rects: &mut Vec<WireRect>,
        depth: usize,
    ) -> Option<RasterFrame> {
        let (dom, (scroll_x, scroll_y)) = child_view(self.frame, child)?;
        let child_vp = Viewport {
            width: css_size.0,
            height: css_size.1,
            scroll_x,
            scroll_y,
        };
        let styles = styles_in_viewport(dom, child_vp);
        let layout = compute_layout(dom, &styles, child_vp);
        let document = Document {
            dom,
            layout: &layout,
            styles: &styles,
        };
        *sensitive_rects = collect_sensitive_wire_rects(dom, &layout, &styles, size.0, size.1);
        let depth = depth.saturating_add(1);
        let embedded = self.embedded_frames(Some(child), document, size, sensitive_rects, depth);
        let paint_ctx = PaintContext {
            embedded: Some(&embedded),
            is_transparent: true,
            ..child_paint_context(self.frame, child, self.page)
        };
        self.paint(document, &paint_ctx, size).ok()
    }

    /// Paint the document `child` of the iframe `b` in `parent`, whose picture has `size`.
    fn embedded_frame(
        &self,
        child: &ChildRef,
        b: &LayoutBox,
        parent: Document<'_>,
        size: (u32, u32),
        sensitive_rects: &mut Vec<WireRect>,
        depth: usize,
    ) -> Option<EmbeddedFrame> {
        let content = iframe_content_box(b, parent.styles.get(&b.slot_index));
        if content.width < 1.0 || content.height < 1.0 {
            return None;
        }
        let vp = parent.layout.viewport();
        let sx = size.0 as f32 / vp.width.max(1.0);
        let sy = size.1 as f32 / vp.height.max(1.0);
        let clip = compute_clip_bounds(b, vp, sx, sy, size.0, size.1)?;
        let origin = (
            ((content.x - vp.scroll_x) * sx).round(),
            ((content.y - vp.scroll_y) * sy).round(),
        );
        let size = (
            ((content.width * sx).round().max(1.0) as u32).min(MAX_CAPTURE_DIM),
            ((content.height * sy).round().max(1.0) as u32).min(MAX_CAPTURE_DIM),
        );
        let mut sensitive = Vec::new();
        let css_size = (content.width, content.height);
        let raster = self.paint_child(child, css_size, size, &mut sensitive, depth)?;
        let at = (origin.0 as i32, origin.1 as i32);
        sensitive_rects.extend(
            sensitive
                .into_iter()
                .filter_map(|rect| translate_and_clip_rect(rect, at.0, at.1, clip)),
        );
        Some(EmbeddedFrame {
            offset: (
                f64::from(origin.0) - f64::from((b.bounds.x - vp.scroll_x) * sx),
                f64::from(origin.1) - f64::from((b.bounds.y - vp.scroll_y) * sy),
            ),
            width: raster.width,
            height: raster.height,
            content: EmbeddedContent::Picture(raster.rgba),
        })
    }
}

/// Append projected nodes from live child `<iframe>` documents into `patch`, offsetting bounds
/// into top-page coordinates.
pub(super) fn append_child_frame_observations(
    frame: &FrameState,
    patch: &mut WireProjectionPatch,
    max_nodes: u32,
) {
    let cap = (max_nodes as usize).clamp(1, MAX_NODES_PER_PATCH);
    for b in frame.layout.boxes() {
        if patch.nodes.len() >= cap {
            break;
        }
        if !b.visible {
            continue;
        }
        let Some(slot) = frame.dom.get(b.slot_index) else {
            continue;
        };
        if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe")) {
            continue;
        }
        let content = iframe_content_box(b, frame.styles.get(&b.slot_index));
        let Some(child) = child_at(frame, None, b.slot_index, b.slot_generation) else {
            continue;
        };
        let Some((child_dom, (child_scroll_x, child_scroll_y))) = child_view(frame, &child) else {
            continue;
        };
        let remaining = cap.saturating_sub(patch.nodes.len());
        if remaining == 0 {
            break;
        }
        let child_vp = Viewport {
            width: content.width.max(1.0),
            height: content.height.max(1.0),
            scroll_x: child_scroll_x,
            scroll_y: child_scroll_y,
        };
        let child_styles = styles_in_viewport(child_dom, child_vp);
        let child_layout = compute_layout(child_dom, &child_styles, child_vp);
        let child_fid = child.frame_id;
        let child_patch = project_snapshot_with_layout_and_focus(
            child_dom,
            &child_layout,
            &child_styles,
            child_fid,
            frame.origin_id,
            frame.document_epoch,
            frame.cursor,
            frame.mutation_seq,
            remaining as u32,
            None,
        );
        for mut node in child_patch.nodes {
            if patch.nodes.len() >= cap {
                break;
            }
            node.bounds[0] += content.x;
            node.bounds[1] += content.y;
            patch.nodes.push(node);
        }
    }
}

/// Append `find` matches from live child `<iframe>` documents into `matches`.
pub(super) fn append_child_frame_find_matches(
    frame: &FrameState,
    query: &str,
    limit: u32,
    matches: &mut Vec<WireNodeRef>,
) {
    let cap = (limit as usize).clamp(1, MAX_NODES_PER_PATCH);
    for b in frame.layout.boxes() {
        if matches.len() >= cap {
            break;
        }
        if !b.visible {
            continue;
        }
        let Some(slot) = frame.dom.get(b.slot_index) else {
            continue;
        };
        if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe")) {
            continue;
        }
        let Some(child) = child_at(frame, None, b.slot_index, b.slot_generation) else {
            continue;
        };
        let Some((child_dom, _)) = child_view(frame, &child) else {
            continue;
        };
        let remaining = cap.saturating_sub(matches.len());
        if remaining == 0 {
            break;
        }
        let child_styles = compute_styles(child_dom);
        let child_fid = child.frame_id;
        let found = find_wire_refs_with_layout(
            child_dom,
            &child_styles,
            child_fid,
            frame.origin_id,
            frame.document_epoch,
            query,
            remaining as u32,
        );
        matches.extend(found);
    }
}

fn compute_clip_bounds(
    b: &LayoutBox,
    vp: Viewport,
    sx: f32,
    sy: f32,
    parent_w: u32,
    parent_h: u32,
) -> Option<(u32, u32, u32, u32)> {
    let mut doc = b.bounds;
    if let Some(clip) = b.clip_rect {
        doc = doc.intersect(&clip)?;
    }
    let x0 = ((doc.x - vp.scroll_x) * sx)
        .floor()
        .clamp(0.0, parent_w as f32) as u32;
    let y0 = ((doc.y - vp.scroll_y) * sy)
        .floor()
        .clamp(0.0, parent_h as f32) as u32;
    let x1 = ((doc.x + doc.width - vp.scroll_x) * sx)
        .ceil()
        .clamp(0.0, parent_w as f32) as u32;
    let y1 = ((doc.y + doc.height - vp.scroll_y) * sy)
        .ceil()
        .clamp(0.0, parent_h as f32) as u32;
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
}

fn translate_and_clip_rect(
    rect: WireRect,
    origin_x: i32,
    origin_y: i32,
    clip: (u32, u32, u32, u32),
) -> Option<WireRect> {
    let (cx0, cy0, cx1, cy1) = clip;
    let x0 = (rect.x as i32).saturating_add(origin_x).max(cx0 as i32);
    let y0 = (rect.y as i32).saturating_add(origin_y).max(cy0 as i32);
    let x1 = (rect.x.saturating_add(rect.width) as i32)
        .saturating_add(origin_x)
        .min(cx1 as i32);
    let y1 = (rect.y.saturating_add(rect.height) as i32)
        .saturating_add(origin_y)
        .min(cy1 as i32);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(WireRect {
        x: x0 as u32,
        y: y0 as u32,
        width: (x1 - x0) as u32,
        height: (y1 - y0) as u32,
    })
}

fn finite_non_neg(v: f32) -> f32 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use crate::engine::CoreRenderer;
    use axp_browser_ipc::RendererToHost;

    #[test]
    fn static_srcdoc_iframe_paints_red_box_below_green() {
        let html = r#"<!doctype html><body style="margin:0;background:#fff"><div style="width:100px;height:40px;background:#0a0"></div><iframe style="width:200px;height:120px;border:0;display:block" srcdoc="<body style='margin:0;background:#f00'>RED</body>"></iframe><div id=done>x</div></body>"#;
        let mut renderer = CoreRenderer::new();
        let reply = renderer
            .open_url(
                1,
                "http://127.0.0.1:8080/r_top.html",
                Some(html),
                Vec::new(),
            )
            .expect("open url");
        let frame_id = match reply {
            RendererToHost::Navigated { frame_id, .. } => frame_id,
            other => panic!("unexpected reply: {other:?}"),
        };
        let cap = renderer.capture(frame_id, 1280, 720).expect("capture");
        let (w, rgba) = match cap {
            RendererToHost::CaptureFrame { width, rgba, .. } => (width as usize, rgba),
            other => panic!("unexpected reply: {other:?}"),
        };
        let px = |x: usize, y: usize| -> [u8; 4] {
            let i = (y * w + x) * 4;
            [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
        };
        let green = px(50, 20);
        assert!(
            green[1] > 120 && green[0] < 40 && green[2] < 40,
            "expected green at (50,20), got {green:?}"
        );
        let red = px(100, 100);
        assert!(
            red[0] > 200 && red[1] < 40 && red[2] < 40,
            "expected red at (100,100), got {red:?}"
        );
    }

    #[test]
    fn revealed_password_input_paints_unmasked_and_emits_sensitive_rect() {
        let html = r#"<!doctype html><body style="margin:0;background:#ffffff">
            <input id="pw" type="password" value="hunter2" style="display:none;width:160px;height:36px;background:#eef4ff;border:2px solid #224488;box-sizing:border-box;">
            <script>document.getElementById('pw').style.display = 'block';</script>
        </body>"#;
        let mut renderer = CoreRenderer::new();
        let reply = renderer
            .open_url(1, "http://127.0.0.1:8080/pw.html", Some(html), Vec::new())
            .expect("open url");
        let frame_id = match reply {
            RendererToHost::Navigated { frame_id, .. } => frame_id,
            other => panic!("unexpected reply: {other:?}"),
        };
        let cap = renderer.capture(frame_id, 1280, 720).expect("capture");
        let (w, rgba, sensitive_rects) = match cap {
            RendererToHost::CaptureFrame {
                width,
                rgba,
                sensitive_rects,
                ..
            } => (width as usize, rgba, sensitive_rects),
            other => panic!("unexpected reply: {other:?}"),
        };
        assert!(
            !sensitive_rects.is_empty(),
            "expected sensitive_rects to contain the revealed password input"
        );
        let rect = sensitive_rects[0];
        assert!(rect.width > 0 && rect.height > 0, "empty sensitive rect");
        let cx = (rect.x + rect.width / 2) as usize;
        let cy = (rect.y + rect.height / 2) as usize;
        let i = (cy * w + cx) * 4;
        let center = [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]];
        assert_ne!(
            center,
            [0x18, 0x18, 0x18, 0xFF],
            "revealed password input must not paint solid redaction black"
        );
        assert_eq!(
            center,
            [0xEE, 0xF4, 0xFF, 0xFF],
            "expected revealed password input background #eef4ff, got {center:?}"
        );
    }
}
