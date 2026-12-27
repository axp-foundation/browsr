//! Zero-`taffy::Style` fast-path layout for pure Block/Inline/Table documents.

use crate::css::{
    ClearMode, ComputedStyle, Display, Float, Isolation, Length, MixBlendMode, Position, StyleMap,
    Visibility,
};
use crate::dom::{NodeKind, NodeSlot, ShadowMode, SlabDom};
use crate::images::DecodedImageCache;
use crate::shaping_metrics::VariableAxisConfig;

use super::inline_cache::{
    InlineFlowCache, inline_phrasing_run_end_cached, should_group_inline_run_cached,
};
use super::inline_flow::{can_host_inline_flow, commit_inline_group_boxes, layout_inline_group};
use super::intrinsic::natural_size;
use super::taffy_bridge::{
    ContainingBlock, DEFAULT_CONTROL_WIDTH, ExtractCtx, LayoutFontResolver, MAX_LAYOUT_DEPTH,
    build_child_ctx, finite_or, resolve_stacking, resolve_viewport_origin, should_skip_slot,
};
use super::taffy_style::{
    BoxInsets, FontRefCache, cached_bundled_font, default_control_content_height,
    is_collapsed_select, is_form_control, is_open_dialog_slot, is_sensitive_slot,
    style_to_border_box_px,
};
use super::text_measure::{TextLayoutProps, measure_text_block_with_props};
use super::tree::{BoxPaintEffects, HitLayer, LayoutBox, LayoutTree, Rect, Viewport};

/// Return `true` when any styled node needs Flexbox, Grid, size limits, or out-of-flow layout.
pub(super) fn needs_taffy_layout(styles: &StyleMap) -> bool {
    styles.values().any(|s| {
        s.display != Display::None
            && (matches!(
                s.display,
                Display::Flex
                    | Display::Grid
                    | Display::Contents
                    | Display::FlowRoot
                    | Display::Table
            ) || matches!(s.position, Position::Absolute | Position::Fixed)
                || s.min_width != Length::Auto
                || s.max_width != Length::Auto
                || s.min_height != Length::Auto
                || s.max_height != Length::Auto
                || s.aspect_ratio.is_some()
                || s.has_transform
                || !s.transform_ops.is_empty()
                || s.mix_blend_mode != MixBlendMode::Normal
                || s.isolation != Isolation::Auto
                || s.float != Float::None
                || s.clear != ClearMode::None
                || s.multicol.is_some()
                || s.margin_lengths
                    .iter()
                    .chain(s.padding_lengths.iter())
                    .any(|len| !matches!(len, Length::Auto | Length::Px(_)))
                || !s.border_sides.is_uniform()
                || s.border_image.is_some())
    })
}

struct FastLayouter<'a, 'f> {
    dom: &'a SlabDom,
    styles: &'a StyleMap,
    images: Option<&'a DecodedImageCache>,
    base_url: Option<&'a str>,
    resolve_font: Option<LayoutFontResolver<'a, 'f>>,
    font_cache: FontRefCache<'f>,
    inline_cache: InlineFlowCache,
    default_style: &'a ComputedStyle,
    viewport: Viewport,
    visiting: Vec<bool>,
    boxes: Vec<LayoutBox>,
    next_paint_order: u32,
    needs_sort: bool,
}

/// Compute a paint-ordered `LayoutTree` for documents that [`needs_taffy_layout`] rejects.
pub(super) fn compute_block_fast_layout<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    safe_viewport: Viewport,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
) -> LayoutTree {
    let default_style = ComputedStyle::default();
    let mut layouter = FastLayouter {
        dom,
        styles,
        images,
        base_url,
        resolve_font,
        font_cache: FontRefCache::new(),
        inline_cache: InlineFlowCache::new(dom.len()),
        default_style: &default_style,
        viewport: safe_viewport,
        visiting: vec![false; dom.len().saturating_add(1)],
        boxes: Vec::with_capacity(dom.len()),
        next_paint_order: 0,
        needs_sort: false,
    };

    let root_ctx = ExtractCtx {
        origin_x: 0.0,
        origin_y: 0.0,
        container_w: safe_viewport.width,
        container_h: safe_viewport.height,
        clip: None,
        layer: HitLayer::Normal,
        z_index: 0,
        inert: false,
        sensitive: false,
        in_flex_or_grid: false,
        parent_slot: None,
        parent_box_idx: None,
        offset_parent_slot: None,
        containing: ContainingBlock::default(),
        in_table_part: false,
        depth: 0,
    };

    let root_slot = dom.document_slot();
    layouter.layout_node(root_slot, root_ctx, 0.0, 0.0, None);

    if layouter.needs_sort {
        layouter
            .boxes
            .sort_by_key(|b| (b.layer, b.z_index, b.paint_order));
    }

    LayoutTree::new(safe_viewport, layouter.boxes, dom.len())
}

impl<'a> FastLayouter<'a, '_> {
    fn style_for(&self, slot_idx: u32) -> &'a ComputedStyle {
        self.styles.get(&slot_idx).unwrap_or(self.default_style)
    }

    fn enter_slot(&mut self, slot_idx: u32) -> bool {
        let idx = slot_idx as usize;
        if idx >= self.visiting.len() {
            self.visiting.resize(idx.saturating_add(1), false);
        }
        if self.visiting[idx] {
            return false;
        }
        self.visiting[idx] = true;
        true
    }

    fn leave_slot(&mut self, slot_idx: u32) {
        if let Some(flag) = self.visiting.get_mut(slot_idx as usize) {
            *flag = false;
        }
    }

    /// Lay out `slot_idx` at `(loc_x, loc_y)` relative to `ctx.origin`, returning `(width, height)`.
    fn layout_node(
        &mut self,
        slot_idx: u32,
        ctx: ExtractCtx,
        loc_x: f32,
        loc_y: f32,
        forced_width: Option<f32>,
    ) -> Option<(f32, f32)> {
        if ctx.depth > MAX_LAYOUT_DEPTH {
            return None;
        }
        let slot = self.dom.get(slot_idx)?;
        if should_skip_slot(slot, self.styles) || !self.enter_slot(slot_idx) {
            return None;
        }
        let dims = self.layout_node_inner(slot, ctx, loc_x, loc_y, forced_width);
        self.leave_slot(slot_idx);
        Some(dims)
    }

    fn layout_node_inner(
        &mut self,
        slot: &'a NodeSlot,
        ctx: ExtractCtx,
        loc_x: f32,
        loc_y: f32,
        forced_width: Option<f32>,
    ) -> (f32, f32) {
        let style = self.style_for(slot.slot_index);
        let is_open_dialog = is_open_dialog_slot(slot);
        let (layer, z_index) = resolve_stacking(slot, style, ctx, is_open_dialog);
        if layer != HitLayer::Normal || z_index != 0 {
            self.needs_sort = true;
        }
        let inert_or_disabled = ctx.inert || slot.attr("inert").is_some() || slot.disabled;
        let is_sensitive = ctx.sensitive || style.webkit_text_security || is_sensitive_slot(slot);

        let (raw_x, raw_y) =
            resolve_viewport_origin(style, ctx, loc_x, loc_y, self.viewport, is_open_dialog);
        let x = finite_or(raw_x, 0.0);
        let y = finite_or(raw_y, 0.0);

        let width = forced_width.unwrap_or_else(|| {
            resolve_fast_width(
                slot,
                style,
                ctx.container_w,
                self.viewport,
                self.images,
                self.base_url,
            )
        });
        let explicit_h = self.resolve_fast_height(slot, style, ctx.container_h, width);
        let min_h = if is_open_dialog && style.position == Position::Static {
            self.viewport.height
        } else {
            0.0
        };
        let initial_h = explicit_h.unwrap_or(0.0).max(min_h);

        let box_idx = self.boxes.len();
        let paint_order = self.next_paint_order;
        self.next_paint_order = self.next_paint_order.saturating_add(1);
        self.boxes.push(LayoutBox {
            slot_index: slot.slot_index,
            slot_generation: slot.generation,
            parent_slot: ctx.parent_slot,
            offset_parent_slot: ctx.offset_parent_slot,
            bounds: Rect {
                x,
                y,
                width,
                height: initial_h,
            },
            clip_rect: ctx.clip,
            layer,
            z_index,
            paint_order,
            visible: style.visibility == Visibility::Visible,
            pointer_events_none: style.pointer_events_none,
            is_text: matches!(slot.kind, NodeKind::Text(_)),
            inert_or_disabled,
            is_sensitive,
            is_sticky: style.position == Position::Sticky,
            is_fixed: style.position == Position::Fixed,
            background: style.background,
            color: style.color,
            border_color: style.border_color,
            border_width: style.border_width,
            border_radius: style.border_radius,
            font_size: style.font_size,
            opacity: style.opacity,
            effects: BoxPaintEffects::from_style(style),
        });

        let bw = finite_or(style.border_width, 0.0).max(0.0);
        let pad_t = finite_or(style.padding.top, 0.0).max(0.0);
        let pad_b = finite_or(style.padding.bottom, 0.0).max(0.0);
        let child_container_h =
            explicit_h.map_or(ctx.container_h, |h| (h - BoxInsets::of(style).y).max(0.0));
        let mut child_ctx = build_child_ctx(
            style,
            ctx,
            slot.slot_index,
            x,
            y,
            width,
            child_container_h,
            layer,
            z_index,
            inert_or_disabled,
            is_sensitive,
        );
        child_ctx.parent_box_idx = Some(box_idx);

        let content_h = if is_collapsed_select(slot) {
            0.0
        } else if style.display == Display::TableRow {
            self.layout_table_row_children(slot, style, child_ctx, bw, pad_t)
        } else {
            self.layout_block_children(slot, style, child_ctx, bw, pad_t)
        };

        let final_h = explicit_h
            .unwrap_or_else(|| finite_or(content_h + pad_t + pad_b + 2.0 * bw, 0.0).max(0.0))
            .max(min_h);
        if let Some(entry) = self.boxes.get_mut(box_idx) {
            entry.bounds.height = final_h;
        }
        (width, final_h)
    }

    fn layout_block_children(
        &mut self,
        slot: &'a NodeSlot,
        parent_style: &ComputedStyle,
        child_ctx: ExtractCtx,
        parent_bw: f32,
        parent_pad_t: f32,
    ) -> f32 {
        let pad_l = finite_or(parent_style.padding.left, 0.0).max(0.0);
        let start_x = pad_l + parent_bw;
        let start_y = parent_pad_t + parent_bw;
        let mut cursor_y = start_y;

        if can_host_inline_flow(self.dom, self.styles, slot.slot_index) {
            let mut i = 0usize;
            while i < slot.children.len() {
                let j = inline_phrasing_run_end_cached(
                    self.dom,
                    self.styles,
                    self.images,
                    self.base_url,
                    &slot.children,
                    i,
                    child_ctx.depth,
                    &mut self.inline_cache,
                );
                if j > i
                    && should_group_inline_run_cached(
                        self.dom,
                        self.styles,
                        &slot.children[i..j],
                        &mut self.inline_cache,
                    )
                {
                    let max_w = (child_ctx.container_w > 0.0).then_some(child_ctx.container_w);
                    let group = layout_inline_group(
                        self.dom,
                        self.styles,
                        self.resolve_font,
                        &mut self.font_cache,
                        &slot.children[i..j],
                        max_w,
                    );
                    cursor_y += commit_inline_group_boxes(
                        self.dom,
                        self.styles,
                        group,
                        child_ctx,
                        start_x,
                        cursor_y,
                        &mut self.boxes,
                        &mut self.next_paint_order,
                    );
                    i = j;
                    continue;
                }
                cursor_y = self.place_block_child(slot.children[i], child_ctx, start_x, cursor_y);
                i += 1;
            }
        } else {
            for &child_idx in &slot.children {
                cursor_y = self.place_block_child(child_idx, child_ctx, start_x, cursor_y);
            }
        }
        if let Some(sr_slot) = slot.shadow_root
            && let Some(sr) = self.dom.get(sr_slot)
            && matches!(sr.kind, NodeKind::ShadowRoot(ShadowMode::Open))
        {
            cursor_y = self.place_block_child(sr_slot, child_ctx, start_x, cursor_y);
        }

        (cursor_y - start_y).max(0.0)
    }

    fn place_block_child(
        &mut self,
        child_idx: u32,
        child_ctx: ExtractCtx,
        start_x: f32,
        cursor_y: f32,
    ) -> f32 {
        let style = self.style_for(child_idx);
        let mar_l = finite_or(style.margin.left, 0.0);
        let mar_t = finite_or(style.margin.top, 0.0);
        let mar_b = finite_or(style.margin.bottom, 0.0);
        self.layout_node(
            child_idx,
            child_ctx,
            start_x + mar_l,
            cursor_y + mar_t,
            None,
        )
        .map_or(cursor_y, |(_, child_h)| cursor_y + mar_t + child_h + mar_b)
    }

    fn layout_table_row_children(
        &mut self,
        slot: &'a NodeSlot,
        parent_style: &ComputedStyle,
        child_ctx: ExtractCtx,
        parent_bw: f32,
        parent_pad_t: f32,
    ) -> f32 {
        let pad_l = finite_or(parent_style.padding.left, 0.0).max(0.0);
        let start_x = pad_l + parent_bw;
        let start_y = parent_pad_t + parent_bw;
        let (auto_count, fixed_used) =
            self.measure_row_widths(&slot.children, child_ctx.container_w);
        let auto_cell_w = if auto_count > 0 {
            ((child_ctx.container_w - fixed_used).max(0.0)) / (auto_count as f32)
        } else {
            0.0
        };

        let mut cursor_x = start_x;
        let mut max_h = 0.0_f32;
        for &child_idx in &slot.children {
            let Some(child_slot) = self.dom.get(child_idx) else {
                continue;
            };
            if should_skip_slot(child_slot, self.styles) {
                continue;
            }
            let style = self.style_for(child_idx);
            let mar_l = finite_or(style.margin.left, 0.0);
            let mar_r = finite_or(style.margin.right, 0.0);
            let mar_t = finite_or(style.margin.top, 0.0);
            let mar_b = finite_or(style.margin.bottom, 0.0);
            let forced_w = if style.width == Length::Auto {
                Some(auto_cell_w)
            } else {
                None
            };
            if let Some((cell_w, cell_h)) = self.layout_node(
                child_idx,
                child_ctx,
                cursor_x + mar_l,
                start_y + mar_t,
                forced_w,
            ) {
                cursor_x += mar_l + cell_w + mar_r;
                max_h = max_h.max(mar_t + cell_h + mar_b);
            }
        }
        max_h
    }

    fn measure_row_widths(&self, children: &[u32], container_w: f32) -> (usize, f32) {
        let mut auto_count = 0usize;
        let mut fixed_used = 0.0_f32;
        for &child_idx in children {
            let Some(child_slot) = self.dom.get(child_idx) else {
                continue;
            };
            if should_skip_slot(child_slot, self.styles) {
                continue;
            }
            let style = self.style_for(child_idx);
            let mar_x = finite_or(style.margin.left, 0.0) + finite_or(style.margin.right, 0.0);
            fixed_used += mar_x;
            match resolve_explicit_px(style.width, container_w, self.viewport) {
                Some(px) => {
                    fixed_used += style_to_border_box_px(px, BoxInsets::of(style).x, style);
                }
                None => auto_count += 1,
            }
        }
        (auto_count, fixed_used)
    }
}

/// Resolve an explicit `width` or `height` against `basis`. Return `None` for `auto`.
fn resolve_explicit_px(len: Length, basis: f32, viewport: Viewport) -> Option<f32> {
    let px = match len {
        Length::Auto => return None,
        Length::Px(px) => px,
        Length::Percent(pct) => basis * pct / 100.0,
        Length::Calc { px, pct } => basis * pct / 100.0 + px,
        other => other.resolve_viewport_px(viewport.width, viewport.height)?,
    };
    Some(finite_or(px, 0.0).max(0.0))
}

fn resolve_fast_width(
    slot: &NodeSlot,
    style: &ComputedStyle,
    container_w: f32,
    viewport: Viewport,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) -> f32 {
    let insets = BoxInsets::of(style).x;
    if let Some(px) = resolve_explicit_px(style.width, container_w, viewport) {
        return style_to_border_box_px(px, insets, style);
    }
    if matches!(slot.kind, NodeKind::Document) {
        viewport.width.max(1.0)
    } else if let Some(natural) = natural_size(slot, images, base_url) {
        let fixed_height = match (style.height, natural.ratio) {
            (Length::Auto | Length::Percent(_) | Length::Calc { .. }, _) | (_, None) => None,
            (height, Some(ratio)) => resolve_explicit_px(height, 0.0, viewport)
                .map(|px| content_px(px, BoxInsets::of(style).y, style) * ratio),
        };
        let available = finite_or(container_w, 0.0) - insets;
        fixed_height.unwrap_or_else(|| natural.default_content_size(available).0) + insets
    } else if style.display == Display::Inline && is_form_control(slot) {
        DEFAULT_CONTROL_WIDTH + insets
    } else {
        let mar_x = finite_or(style.margin.left, 0.0) + finite_or(style.margin.right, 0.0);
        finite_or(container_w - mar_x, 0.0).max(0.0)
    }
}

/// Convert a used `height` value into the content height it produces.
fn content_px(value: f32, insets: f32, style: &ComputedStyle) -> f32 {
    (style_to_border_box_px(value, insets, style) - insets).max(0.0)
}

impl FastLayouter<'_, '_> {
    /// Return the border-box height of `slot`, or `None` when its children decide it.
    fn resolve_fast_height(
        &mut self,
        slot: &NodeSlot,
        style: &ComputedStyle,
        container_h: f32,
        avail_w: f32,
    ) -> Option<f32> {
        let BoxInsets {
            x: insets_x,
            y: insets,
        } = BoxInsets::of(style);
        if let Some(px) = resolve_explicit_px(style.height, container_h, self.viewport) {
            return Some(style_to_border_box_px(px, insets, style));
        }
        match &slot.kind {
            NodeKind::Text(t) | NodeKind::CDataSection(t) if !t.trim().is_empty() => {
                Some(self.measure_text_height(t, style, avail_w))
            }
            NodeKind::Element { .. } => natural_size(slot, self.images, self.base_url)
                .map(|natural| match natural.ratio {
                    Some(ratio) => ((avail_w - insets_x) / ratio).max(0.0),
                    None => natural.default_content_size(avail_w).1,
                })
                .or_else(|| is_form_control(slot).then(|| default_control_content_height(style)))
                .map(|content| content + insets),
            _ => None,
        }
    }

    fn measure_text_height(&mut self, text: &str, style: &ComputedStyle, avail_w: f32) -> f32 {
        let font_px = finite_or(style.font_size, 16.0).max(0.0);
        let max_w = (avail_w.is_finite() && avail_w > 0.0).then_some(avail_w);
        let axes = VariableAxisConfig::from_css(style.font_weight, style.font_stretch)
            .with_italic(style.font_italic)
            .with_optical_size(font_px);
        let custom_font = self
            .resolve_font
            .and_then(|resolver| resolver(style, text))
            .and_then(|(id, bytes)| self.font_cache.get_or_parse(id, bytes));
        let font_ref = custom_font.as_ref().or_else(|| cached_bundled_font(style));
        let features: Vec<([u8; 4], u32)> = style
            .font_feature_settings
            .iter()
            .map(|f| (f.tag, f.value))
            .collect();
        let props = TextLayoutProps {
            line_height: style.line_height,
            text_transform: style.text_transform,
            letter_spacing: style.letter_spacing,
            word_spacing: style.word_spacing,
            text_indent: 0.0,
            features: &features,
        };
        let (_, measured_h) = measure_text_block_with_props(
            font_ref,
            text,
            font_px,
            max_w,
            axes,
            style.white_space,
            props,
        );
        finite_or(measured_h, 0.0).max(0.0)
    }
}
