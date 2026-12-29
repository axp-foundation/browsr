//! Coordinator-backed [`HostLayoutQueries`] implementation over `browsr-engine-layout`.

use crate::css::{StyleMap, compute_styles};
use crate::dom::SlabDom;
use crate::inner_text::SlabDomInnerTextExt;
use crate::js::{
    ClientMetricsDto, ComputedStyleSummary, HostLayoutQueries, LayoutRect, OffsetMetricsDto,
    ScrollMetricsDto,
};
use crate::layout::{ImageDimensions, LayoutTree, Viewport, compute_layout_with_images};
use crate::selection::text_point_at;

/// Coordinator-backed [`HostLayoutQueries`] implementation borrowing live document pipeline state.
pub struct CoordinatorLayoutQueries<'a> {
    dom: &'a SlabDom,
    styles: &'a mut StyleMap,
    layout: &'a mut LayoutTree,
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
        layout: &'a mut LayoutTree,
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

    fn bounding_client_rect(&mut self, slot: u32) -> Option<LayoutRect> {
        self.flush_styles_and_layout();
        let r = self.layout.bounding_client_rect(
            slot,
            self.viewport.scroll_x,
            self.viewport.scroll_y,
        )?;
        Some(LayoutRect {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        })
    }

    fn client_rects(&mut self, slot: u32) -> Vec<LayoutRect> {
        self.bounding_client_rect(slot).into_iter().collect()
    }

    fn offset_metrics(&mut self, slot: u32) -> Option<OffsetMetricsDto> {
        self.flush_styles_and_layout();
        let m = self.layout.offset_metrics(slot)?;
        Some(OffsetMetricsDto {
            offset_top: m.offset_top,
            offset_left: m.offset_left,
            offset_width: m.offset_width,
            offset_height: m.offset_height,
            offset_parent_slot: m.offset_parent_slot,
        })
    }

    fn client_metrics(&mut self, slot: u32) -> Option<ClientMetricsDto> {
        self.flush_styles_and_layout();
        let m = self.layout.client_metrics(slot)?;
        Some(ClientMetricsDto {
            client_top: m.client_top,
            client_left: m.client_left,
            client_width: m.client_width,
            client_height: m.client_height,
        })
    }

    fn scroll_metrics(&mut self, slot: u32) -> Option<ScrollMetricsDto> {
        self.flush_styles_and_layout();
        let m = self.layout.scroll_metrics(slot)?;
        Some(ScrollMetricsDto {
            scroll_width: m.scroll_width,
            scroll_height: m.scroll_height,
        })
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
