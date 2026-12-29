//! Coordinator-owned synchronous layout query trait decoupling JS bindings from layout internals.

use crate::css::{Display, StyleMap, compute_styles};
use crate::dom::SlabDom;
use crate::inner_text::SlabDomInnerTextExt;
use crate::layout::{
    ClientMetrics, ImageDimensions, OffsetMetrics, Rect, ScrollMetrics, Viewport,
    compute_layout_with_images,
};
use crate::selection::text_point_at;

/// Lightweight computed style summary returned across the synchronous layout query seam.
#[derive(Debug, Clone, PartialEq)]
pub struct ComputedStyleSummary {
    /// Resolved CSS `display` keyword.
    pub display: Display,
    /// Computed `font-size` in CSS pixels.
    pub font_size_px: f32,
    /// Computed `opacity` in `[0.0, 1.0]`.
    pub opacity: f32,
    /// Optional computed `display` string when distinct from the enum variant.
    pub display_computed: Option<String>,
}

/// Narrow synchronous interface through which JS/WebAPI bindings query style and layout state.
///
/// The engine coordinator owns the concrete implementation so WebAPI code never imports layout
/// box-tree internals directly.
pub trait HostLayoutQueries {
    /// Recompute dirty styles and layout before servicing a geometry query.
    fn flush_styles_and_layout(&mut self);

    /// Return the viewport-relative border box (`getBoundingClientRect`) for `slot`.
    fn bounding_client_rect(&mut self, slot: u32) -> Option<Rect>;

    /// Return per-fragment client rectangles (`getClientRects`) for `slot`.
    fn client_rects(&mut self, slot: u32) -> Vec<Rect>;

    /// Return `offsetTop`, `offsetLeft`, `offsetWidth`, `offsetHeight`, and `offsetParent`.
    fn offset_metrics(&mut self, slot: u32) -> Option<OffsetMetrics>;

    /// Return `clientTop`, `clientLeft`, `clientWidth`, and `clientHeight`.
    fn client_metrics(&mut self, slot: u32) -> Option<ClientMetrics>;

    /// Return `scrollWidth` and `scrollHeight`.
    fn scroll_metrics(&mut self, slot: u32) -> Option<ScrollMetrics>;

    /// Return a compact computed style summary for `slot`.
    fn computed_style_summary(&mut self, slot: u32) -> Option<ComputedStyleSummary>;

    /// Hit-test `(x, y)` in viewport CSS pixels and return `(slot_index, offset)`.
    fn caret_position_from_point(&mut self, x: f32, y: f32) -> Option<(u32, usize)>;

    /// Extract rendered `innerText` for the subtree rooted at `slot`.
    fn inner_text(&mut self, slot: u32) -> Option<String>;
}

/// Coordinator-backed [`HostLayoutQueries`] implementation borrowing live document pipeline state.
pub struct CoordinatorLayoutQueries<'a> {
    dom: &'a SlabDom,
    styles: &'a mut StyleMap,
    layout: &'a mut crate::layout::LayoutTree,
    styles_dirty: &'a mut bool,
    layout_dirty: &'a mut bool,
    viewport: Viewport,
    images: Option<&'a dyn ImageDimensions>,
    base_url: Option<&'a str>,
}

impl<'a> CoordinatorLayoutQueries<'a> {
    /// Construct a coordinator query view over borrowed DOM, style, and layout state.
    pub fn new(
        dom: &'a SlabDom,
        styles: &'a mut StyleMap,
        layout: &'a mut crate::layout::LayoutTree,
        (styles_dirty, layout_dirty): (&'a mut bool, &'a mut bool),
        viewport: Viewport,
        images: Option<&'a dyn ImageDimensions>,
        base_url: Option<&'a str>,
    ) -> Self {
        Self {
            dom,
            styles,
            layout,
            styles_dirty,
            layout_dirty,
            viewport,
            images,
            base_url,
        }
    }
}

impl HostLayoutQueries for CoordinatorLayoutQueries<'_> {
    fn flush_styles_and_layout(&mut self) {
        if *self.styles_dirty {
            *self.styles = compute_styles(self.dom);
            *self.styles_dirty = false;
            *self.layout_dirty = true;
        }
        if *self.layout_dirty {
            *self.layout = compute_layout_with_images(
                self.dom,
                self.styles,
                self.viewport,
                self.images,
                self.base_url,
            );
            *self.layout_dirty = false;
        }
    }

    fn bounding_client_rect(&mut self, slot: u32) -> Option<Rect> {
        self.flush_styles_and_layout();
        self.layout
            .bounding_client_rect(slot, self.viewport.scroll_x, self.viewport.scroll_y)
    }

    fn client_rects(&mut self, slot: u32) -> Vec<Rect> {
        self.flush_styles_and_layout();
        self.layout
            .bounding_client_rect(slot, self.viewport.scroll_x, self.viewport.scroll_y)
            .into_iter()
            .collect()
    }

    fn offset_metrics(&mut self, slot: u32) -> Option<OffsetMetrics> {
        self.flush_styles_and_layout();
        self.layout.offset_metrics(slot)
    }

    fn client_metrics(&mut self, slot: u32) -> Option<ClientMetrics> {
        self.flush_styles_and_layout();
        self.layout.client_metrics(slot)
    }

    fn scroll_metrics(&mut self, slot: u32) -> Option<ScrollMetrics> {
        self.flush_styles_and_layout();
        self.layout.scroll_metrics(slot)
    }

    fn computed_style_summary(&mut self, slot: u32) -> Option<ComputedStyleSummary> {
        self.flush_styles_and_layout();
        let style = self.styles.get(&slot)?;
        Some(ComputedStyleSummary {
            display: style.display,
            font_size_px: style.font_size,
            opacity: style.opacity,
            display_computed: style.display_computed.as_deref().map(str::to_owned),
        })
    }

    fn caret_position_from_point(&mut self, x: f32, y: f32) -> Option<(u32, usize)> {
        self.flush_styles_and_layout();
        let doc_x = x + self.viewport.scroll_x;
        let doc_y = y + self.viewport.scroll_y;
        let within = self.layout.element_from_point(doc_x, doc_y).unwrap_or(0);
        let no_fonts = |_run: &crate::layout::InlineRun| None;
        let point = text_point_at(
            self.dom,
            self.layout,
            self.styles,
            &no_fonts,
            within,
            (doc_x, doc_y),
        )?;
        Some((point.slot, point.offset))
    }

    fn inner_text(&mut self, slot: u32) -> Option<String> {
        self.flush_styles_and_layout();
        self.dom.get(slot)?;
        Some(self.dom.inner_text_with_styles(slot, self.styles))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::parse_html_chunked;
    use crate::layout::LayoutTree;

    fn slot_by_id(dom: &SlabDom, id: &str) -> u32 {
        (0..dom.len() as u32)
            .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some(id))
            .expect("missing element id")
    }

    #[test]
    fn coordinator_queries_flush_and_return_geometry_and_inner_text() {
        let dom = parse_html_chunked(
            r#"<!doctype html><body style="margin:0"><div id="box" style="width:120px;height:40px;padding:4px">Hello</div></body>"#,
        );
        let box_slot = slot_by_id(&dom, "box");
        let mut styles = StyleMap::default();
        let mut layout = LayoutTree::default();
        let mut styles_dirty = true;
        let mut layout_dirty = true;
        let vp = Viewport {
            width: 800.0,
            height: 600.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let mut coordinator = CoordinatorLayoutQueries::new(
            &dom,
            &mut styles,
            &mut layout,
            (&mut styles_dirty, &mut layout_dirty),
            vp,
            None,
            None,
        );
        let queries: &mut dyn HostLayoutQueries = &mut coordinator;

        let bcr = queries
            .bounding_client_rect(box_slot)
            .expect("bounding rect");
        assert!((bcr.width - 128.0).abs() < 0.1);
        assert!((bcr.height - 48.0).abs() < 0.1);

        let om = queries.offset_metrics(box_slot).expect("offset metrics");
        assert!((om.offset_width - 128.0).abs() < 0.1);
        assert!((om.offset_height - 48.0).abs() < 0.1);

        let cm = queries.client_metrics(box_slot).expect("client metrics");
        assert!((cm.client_width - 128.0).abs() < 0.1);
        assert!((cm.client_height - 48.0).abs() < 0.1);

        assert_eq!(queries.inner_text(box_slot).as_deref(), Some("Hello"));
    }
}
