//! Bridge translating `SlabDom` and `StyleMap` into a `taffy` Block/Flex/Grid layout tree.

use std::borrow::Cow;
use std::cell::RefCell;

use taffy::{AvailableSpace, NodeId, Size};

use crate::css::{ComputedStyle, Display, Length, Position, StyleMap, Visibility};
use crate::dom::{NodeKind, NodeSlot, ShadowMode, SlabDom};
use crate::font_face::FontFaceRegistry;
use crate::images::DecodedImageCache;

use super::block_fast::{compute_block_fast_layout, needs_taffy_layout};
use super::inline_flow::{
    can_host_inline_flow, commit_inline_group_boxes, inline_phrasing_run_end,
    layout_inline_group_with_floats, should_group_inline_run,
};
use super::layout_arena::{LayoutArena, LayoutNodeCtx};
use super::taffy_measure::measure_node;
use super::taffy_style::{
    FontRefCache, establishes_containing_block, is_collapsed_select, is_open_dialog_slot,
    is_sensitive_slot, translate_style,
};
use super::tree::{BoxPaintEffects, HitLayer, LayoutBox, LayoutTree, Rect, Viewport};

pub(super) const MAX_LAYOUT_DEPTH: usize = 256;
pub(super) const DEFAULT_CONTROL_WIDTH: f32 = 120.0;
pub(super) const DEFAULT_CONTROL_HEIGHT: f32 = 24.0;
pub(super) const DEFAULT_VIDEO_WIDTH: f32 = 300.0;
pub(super) const DEFAULT_VIDEO_HEIGHT: f32 = 150.0;
pub(super) const DEFAULT_IFRAME_WIDTH: f32 = 300.0;
pub(super) const DEFAULT_IFRAME_HEIGHT: f32 = 150.0;
pub(super) const DEFAULT_AUDIO_WIDTH: f32 = 300.0;
pub(super) const DEFAULT_AUDIO_HEIGHT: f32 = 24.0;

#[derive(Debug, Clone, Copy)]
pub(super) struct ExtractCtx {
    pub(super) origin_x: f32,
    pub(super) origin_y: f32,
    pub(super) container_w: f32,
    pub(super) container_h: f32,
    pub(super) clip: Option<Rect>,
    pub(super) layer: HitLayer,
    pub(super) z_index: i32,
    pub(super) inert: bool,
    pub(super) sensitive: bool,
    pub(super) in_flex_or_grid: bool,
    pub(super) parent_slot: Option<u32>,
    pub(super) parent_box_idx: Option<usize>,
    pub(super) offset_parent_slot: Option<u32>,
    pub(super) containing: ContainingBlock,
    pub(super) in_table_part: bool,
    pub(super) depth: usize,
}

/// Origin and clip of the nearest ancestor that positions `position: absolute` descendants.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct ContainingBlock {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) clip: Option<Rect>,
}

impl ExtractCtx {
    /// Rebase onto the block that positions an `absolute` or `fixed` box.
    fn for_out_of_flow(self, position: Position, viewport: Viewport) -> Self {
        let containing = if position == Position::Fixed {
            ContainingBlock {
                x: viewport.scroll_x,
                y: viewport.scroll_y,
                clip: None,
            }
        } else {
            self.containing
        };
        Self {
            origin_x: containing.x,
            origin_y: containing.y,
            clip: containing.clip,
            ..self
        }
    }
}

struct Bridge<'a, 'f> {
    dom: &'a SlabDom,
    styles: &'a StyleMap,
    images: Option<&'a DecodedImageCache>,
    base_url: Option<&'a str>,
    resolve_font: Option<LayoutFontResolver<'a, 'f>>,
    viewport: Viewport,
    arena: LayoutArena,
    inline_groups: Vec<Vec<u32>>,
    boxes: Vec<LayoutBox>,
    next_paint_order: u32,
}

/// Optional callback resolving raw SFNT font bytes for a styled text node during layout.
pub type LayoutFontResolver<'a, 'f> = &'a dyn Fn(&ComputedStyle, &str) -> Option<&'f [u8]>;

/// Compute a paint-ordered `LayoutTree` over `dom` using `taffy` for Block, Flexbox, and Grid.
#[must_use]
pub fn compute_layout(dom: &SlabDom, styles: &StyleMap, viewport: Viewport) -> LayoutTree {
    compute_layout_with_resources(dom, styles, viewport, None, None, None)
}

/// Compute a paint-ordered `LayoutTree` over `dom`, resolving loaded `@font-face` entries
/// from `font_faces` (falling back to bundled Orlo faces) during text measurement.
#[must_use]
pub fn compute_layout_with_fonts(
    dom: &SlabDom,
    styles: &StyleMap,
    viewport: Viewport,
    font_faces: &FontFaceRegistry,
) -> LayoutTree {
    if font_faces.faces().is_empty() {
        return compute_layout_with_resources(dom, styles, viewport, None, None, None);
    }
    let resolver = |style: &ComputedStyle, text: &str| {
        let fam = style.font_family.as_deref()?;
        font_faces.resolve_family_list_for_text(
            fam,
            style.font_weight,
            style.font_italic,
            Some(text),
        )
    };
    compute_layout_with_resources(dom, styles, viewport, None, None, Some(&resolver))
}

/// Compute a paint-ordered `LayoutTree` over `dom`, resolving intrinsic `<img>` dimensions
/// from `images` when `width`/`height` HTML attributes are omitted.
#[must_use]
pub fn compute_layout_with_images(
    dom: &SlabDom,
    styles: &StyleMap,
    viewport: Viewport,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) -> LayoutTree {
    compute_layout_with_resources(dom, styles, viewport, images, base_url, None)
}

/// Compute a paint-ordered `LayoutTree` over `dom`, resolving intrinsic `<img>` dimensions
/// from `images` and text metrics via `resolve_font` (falling back to bundled Orlo faces).
#[must_use]
pub fn compute_layout_with_resources<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    viewport: Viewport,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
) -> LayoutTree {
    let vp_w = finite_or(viewport.width, 1.0).max(1.0);
    let vp_h = finite_or(viewport.height, 1.0).max(1.0);
    let safe_viewport = Viewport {
        width: vp_w,
        height: vp_h,
        scroll_x: finite_or(viewport.scroll_x, 0.0),
        scroll_y: finite_or(viewport.scroll_y, 0.0),
    };

    if !needs_taffy_layout(styles) {
        return compute_block_fast_layout(
            dom,
            styles,
            safe_viewport,
            images,
            base_url,
            resolve_font,
        );
    }

    let mut bridge = Bridge {
        dom,
        styles,
        images,
        base_url,
        resolve_font,
        viewport: safe_viewport,
        arena: LayoutArena::default(),
        inline_groups: Vec::new(),
        boxes: Vec::with_capacity(dom.len()),
        next_paint_order: 0,
    };

    let root_slot = dom.document_slot();
    let mut visiting = vec![false; dom.slot_capacity()];
    let Some(root_id) = bridge.build_node(root_slot, None, 0, &mut visiting) else {
        return LayoutTree::new(safe_viewport, Vec::new(), 0);
    };

    let available = Size {
        width: AvailableSpace::Definite(vp_w),
        height: AvailableSpace::Definite(vp_h),
    };
    let font_cache = RefCell::new(FontRefCache::new());
    let inline_groups = &bridge.inline_groups;
    bridge
        .arena
        .compute(root_id, available, |inputs, node_ctx| {
            measure_node(
                dom,
                styles,
                images,
                base_url,
                resolve_font,
                &font_cache,
                inline_groups,
                inputs,
                node_ctx,
            )
        });

    let root_ctx = ExtractCtx {
        origin_x: 0.0,
        origin_y: 0.0,
        container_w: vp_w,
        container_h: vp_h,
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
    bridge.extract_node(root_id, root_ctx, &font_cache);

    bridge
        .boxes
        .sort_by_key(|b| (b.layer, b.z_index, b.paint_order));
    LayoutTree::new(safe_viewport, bridge.boxes, dom.len())
}

impl<'a, 'f> Bridge<'a, 'f> {
    fn build_node(
        &mut self,
        slot_idx: u32,
        parent_display: Option<Display>,
        depth: usize,
        visiting: &mut [bool],
    ) -> Option<NodeId> {
        let idx = slot_idx as usize;
        if depth > MAX_LAYOUT_DEPTH || idx >= visiting.len() || visiting[idx] {
            return None;
        }
        visiting[idx] = true;
        let result = self.build_node_inner(slot_idx, parent_display, depth, visiting);
        visiting[idx] = false;
        result
    }

    fn build_node_inner(
        &mut self,
        slot_idx: u32,
        parent_display: Option<Display>,
        depth: usize,
        visiting: &mut [bool],
    ) -> Option<NodeId> {
        let slot = self.dom.get(slot_idx)?;
        if should_skip_slot(slot, self.styles) {
            return None;
        }
        if matches!(parent_display, Some(Display::Flex | Display::Grid))
            && matches!(&slot.kind, NodeKind::Text(t) if t.trim().is_empty())
        {
            return None;
        }

        let default_style = ComputedStyle::default();
        let style = self.styles.get(&slot_idx).unwrap_or(&default_style);
        let taffy_style = translate_style(
            slot,
            style,
            parent_display,
            self.viewport,
            self.images,
            self.base_url,
            &mut self.arena.calc,
        );
        let next_depth = depth.saturating_add(1);

        let mut child_ids = Vec::new();
        if !is_collapsed_select(slot) {
            if can_host_inline_flow(self.dom, self.styles, slot_idx) {
                self.build_inline_aware_children(
                    &slot.children,
                    style.display,
                    next_depth,
                    visiting,
                    &mut child_ids,
                );
            } else {
                for &child in self.children_in_order(&slot.children, style.display).iter() {
                    if self
                        .styles
                        .get(&child)
                        .is_some_and(|s| s.display == Display::Contents)
                    {
                        self.push_contents_children(
                            child,
                            style.display,
                            next_depth,
                            visiting,
                            &mut child_ids,
                        );
                    } else if let Some(child_id) =
                        self.build_node(child, Some(style.display), next_depth, visiting)
                    {
                        child_ids.push(child_id);
                    }
                }
            }
        }
        if let Some(sr_slot) = slot.shadow_root
            && let Some(sr) = self.dom.get(sr_slot)
            && matches!(sr.kind, NodeKind::ShadowRoot(ShadowMode::Open))
            && let Some(sr_id) = self.build_node(sr_slot, Some(style.display), next_depth, visiting)
        {
            child_ids.push(sr_id);
        }

        Some(
            self.arena
                .push(taffy_style, LayoutNodeCtx::Slot(slot_idx), child_ids),
        )
    }

    fn push_contents_children(
        &mut self,
        slot_idx: u32,
        parent_display: Display,
        depth: usize,
        visiting: &mut [bool],
        child_ids: &mut Vec<NodeId>,
    ) {
        if depth > MAX_LAYOUT_DEPTH {
            return;
        }
        let Some(slot) = self.dom.get(slot_idx) else {
            return;
        };
        for &grandchild in &slot.children {
            if self
                .styles
                .get(&grandchild)
                .is_some_and(|s| s.display == Display::Contents)
            {
                self.push_contents_children(
                    grandchild,
                    parent_display,
                    depth.saturating_add(1),
                    visiting,
                    child_ids,
                );
            } else if let Some(cid) = self.build_node(
                grandchild,
                Some(parent_display),
                depth.saturating_add(1),
                visiting,
            ) {
                child_ids.push(cid);
            }
        }
    }

    /// Return flex and grid children sorted by `order`, and all other children unchanged.
    fn children_in_order<'c>(&self, children: &'c [u32], display: Display) -> Cow<'c, [u32]> {
        let order = |slot: &u32| self.styles.get(slot).map_or(0, |style| style.order);
        if !matches!(display, Display::Flex | Display::Grid)
            || children.iter().all(|slot| order(slot) == 0)
        {
            return Cow::Borrowed(children);
        }
        let mut sorted = children.to_vec();
        sorted.sort_by_key(order);
        Cow::Owned(sorted)
    }

    fn build_inline_aware_children(
        &mut self,
        children: &[u32],
        parent_display: Display,
        next_depth: usize,
        visiting: &mut [bool],
        child_ids: &mut Vec<NodeId>,
    ) {
        let mut i = 0usize;
        while i < children.len() {
            let j = inline_phrasing_run_end(
                self.dom,
                self.styles,
                self.images,
                self.base_url,
                children,
                i,
                next_depth,
            );
            if j > i && should_group_inline_run(self.dom, self.styles, &children[i..j]) {
                let group_idx = self.inline_groups.len();
                self.inline_groups.push(children[i..j].to_vec());
                let leaf_style = taffy::Style {
                    display: taffy::Display::Block,
                    ..Default::default()
                };
                child_ids.push(self.arena.push(
                    leaf_style,
                    LayoutNodeCtx::InlineGroup(group_idx),
                    Vec::new(),
                ));
                i = j;
                continue;
            }
            if let Some(child_id) =
                self.build_node(children[i], Some(parent_display), next_depth, visiting)
            {
                child_ids.push(child_id);
            }
            i += 1;
        }
    }

    fn extract_node(
        &mut self,
        node_id: NodeId,
        ctx: ExtractCtx,
        font_cache: &RefCell<FontRefCache<'f>>,
    ) {
        if ctx.depth > MAX_LAYOUT_DEPTH {
            return;
        }
        let layout = self.arena.layout(node_id);
        let slot_idx = match self.arena.ctx(node_id) {
            LayoutNodeCtx::InlineGroup(group_idx) => {
                self.extract_inline_group(group_idx, layout, ctx, font_cache);
                return;
            }
            LayoutNodeCtx::Slot(s) => s,
        };
        let Some(slot) = self.dom.get(slot_idx) else {
            return;
        };

        let default_style = ComputedStyle::default();
        let style = self.styles.get(&slot_idx).unwrap_or(&default_style);
        let is_open_dialog = is_open_dialog_slot(slot);
        let ctx = if self.arena.is_out_of_flow(node_id) {
            ctx.for_out_of_flow(style.position, self.viewport)
        } else {
            ctx
        };
        let (layer, z_index) = resolve_stacking(slot, style, ctx, is_open_dialog);
        let inert_or_disabled = ctx.inert || slot.attr("inert").is_some() || slot.disabled;
        let is_sensitive = ctx.sensitive || style.webkit_text_security || is_sensitive_slot(slot);

        let (raw_x, raw_y) = resolve_viewport_origin(
            style,
            ctx,
            layout.location.x,
            layout.location.y,
            self.viewport,
            is_open_dialog,
        );
        let raw_w = super::table_bridge::table_part_width(slot, style, ctx, layout.size.width);
        let width = finite_or(raw_w, 0.0).max(0.0);
        let height = finite_or(layout.size.height, 0.0).max(0.0);
        // Descendants take their origin from this box, so a translation moves the whole subtree.
        let (shift_x, shift_y) = style.transform.translation(width, height);
        let x = finite_or(raw_x + shift_x, 0.0);
        let y = finite_or(raw_y + shift_y, 0.0);

        let box_idx = self.boxes.len();
        let paint_order = self.next_paint_order;
        self.next_paint_order = self.next_paint_order.saturating_add(1);
        let bounds = Rect {
            x,
            y,
            width,
            height,
        };
        let flags = (layer, z_index, paint_order, inert_or_disabled, is_sensitive);
        self.boxes
            .push(make_layout_box(slot, style, ctx, bounds, flags));

        let mut child_ctx = build_child_ctx(
            style,
            ctx,
            slot.slot_index,
            x,
            y,
            width,
            height,
            layer,
            z_index,
            inert_or_disabled,
            is_sensitive,
        );
        child_ctx.parent_box_idx = Some(box_idx);
        if is_open_dialog {
            child_ctx.containing = ContainingBlock {
                x,
                y,
                clip: child_ctx.clip,
            };
        }
        if style.display == Display::Table && slot.is_real_element() {
            let (sid, x0, y0) = (slot.slot_index, x, y);
            self.extract_table_node(node_id, sid, box_idx, x0, y0, style, ctx, font_cache);
            return;
        }
        let is_mc = super::multicol::is_multicol_container(style);
        let child_ids: Vec<NodeId> = self.arena.children(node_id).to_vec();
        let child_slots: Vec<Option<u32>> = child_ids.iter().map(|&cid| match self.arena.ctx(cid) {
            LayoutNodeCtx::Slot(s) => Some(s),
            LayoutNodeCtx::InlineGroup(_) => None,
        }).collect();
        let use_floats = !is_mc && super::float_layout::has_float_or_clear(style, self.styles, child_slots.iter().copied().flatten());
        let mut records = (is_mc || use_floats).then(|| Vec::with_capacity(child_ids.len()));
        for (child_id, slot_opt) in child_ids.into_iter().zip(child_slots) {
            let start_idx = self.boxes.len();
            self.extract_node(child_id, child_ctx, font_cache);
            if let Some(recs) = &mut records && let Some(slot_idx) = slot_opt {
                let (end_idx, is_out_of_flow) = (self.boxes.len(), self.arena.is_out_of_flow(child_id));
                recs.push(super::float_layout::FloatChildRecord { start_idx, end_idx, slot_idx, is_out_of_flow });
            }
        }
        if let Some(recs) = records {
            let (cw, ch) = (child_ctx.container_w, child_ctx.container_h);
            if is_mc {
                super::multicol::reflow_multicol_children(style, box_idx, x, y, cw, ch, self.styles, &recs, &mut self.boxes);
            } else {
                super::float_layout::reflow_float_children(style, box_idx, x, y, cw, self.styles, &recs, &mut self.boxes);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn extract_table_node(
        &mut self,
        node_id: NodeId,
        slot_index: u32,
        box_idx: usize,
        x: f32,
        y: f32,
        style: &ComputedStyle,
        ctx: ExtractCtx,
        font_cache: &RefCell<FontRefCache<'f>>,
    ) {
        let subtrees = super::table_bridge::emit_table_boxes(
            self.dom, self.styles, &self.arena, self.resolve_font, font_cache,
            node_id, slot_index, box_idx, x, y, style, ctx, &mut self.boxes,
            &mut self.next_paint_order,
        );
        for sub in subtrees {
            self.extract_node(sub.node_id, sub.ctx, font_cache);
        }
    }

    fn extract_inline_group(
        &mut self,
        group_idx: usize,
        layout: taffy::Layout,
        ctx: ExtractCtx,
        font_cache: &RefCell<FontRefCache<'f>>,
    ) {
        let Some(children) = self.inline_groups.get(group_idx) else {
            return;
        };
        let loc_x = finite_or(layout.location.x, 0.0);
        let loc_y = finite_or(layout.location.y, 0.0);
        let avail_w = finite_or(
            super::table_bridge::table_part_inline_width(ctx, layout.size.width),
            0.0,
        );
        let max_w = (avail_w > 0.0).then_some(avail_w);
        let group = {
            let mut cache = font_cache.borrow_mut();
            layout_inline_group_with_floats(
                self.dom,
                self.styles,
                self.images,
                self.base_url,
                self.resolve_font,
                &mut cache,
                children,
                max_w,
                None,
            )
        };
        let _ = commit_inline_group_boxes(
            self.dom,
            self.styles,
            group,
            ctx,
            loc_x,
            loc_y,
            &mut self.boxes,
            &mut self.next_paint_order,
        );
    }
}

fn make_layout_box(
    slot: &NodeSlot,
    style: &ComputedStyle,
    ctx: ExtractCtx,
    bounds: Rect,
    flags: (HitLayer, i32, u32, bool, bool),
) -> LayoutBox {
    let (layer, z_index, paint_order, inert_or_disabled, is_sensitive) = flags;
    LayoutBox {
        slot_index: slot.slot_index,
        slot_generation: slot.generation,
        parent_slot: ctx.parent_slot,
        offset_parent_slot: ctx.offset_parent_slot,
        bounds,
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
    }
}

pub(super) fn should_skip_slot(slot: &NodeSlot, styles: &StyleMap) -> bool {
    if matches!(
        slot.kind,
        NodeKind::Comment(_)
            | NodeKind::ProcessingInstruction { .. }
            | NodeKind::ShadowRoot(ShadowMode::Closed)
    ) {
        return true;
    }
    if slot.tag().is_some_and(|tag| {
        tag.eq_ignore_ascii_case("script")
            || tag.eq_ignore_ascii_case("style")
            || tag.eq_ignore_ascii_case("meta")
    }) {
        return true;
    }
    styles
        .get(&slot.slot_index)
        .is_some_and(|s| s.display == Display::None)
}

pub(super) fn resolve_viewport_origin(
    style: &ComputedStyle,
    ctx: ExtractCtx,
    loc_x: f32,
    loc_y: f32,
    viewport: Viewport,
    is_open_dialog: bool,
) -> (f32, f32) {
    let scroll_x = finite_or(viewport.scroll_x, 0.0);
    let scroll_y = finite_or(viewport.scroll_y, 0.0);
    let top_px = resolve_length_px(style.top, ctx.container_h)
        .or_else(|| resolve_length_px(style.bottom, ctx.container_h).map(|px| -px))
        .unwrap_or(0.0);
    let left_px = resolve_length_px(style.left, ctx.container_w)
        .or_else(|| resolve_length_px(style.right, ctx.container_w).map(|px| -px))
        .unwrap_or(0.0);
    let natural_x = finite_or(ctx.origin_x + finite_or(loc_x, 0.0), 0.0);
    let natural_y = finite_or(ctx.origin_y + finite_or(loc_y, 0.0), 0.0);
    let (x, y) = match style.position {
        Position::Static if is_open_dialog => (
            scroll_x + finite_or(style.margin.left, 0.0),
            scroll_y + finite_or(style.margin.top, 0.0),
        ),
        Position::Static | Position::Absolute | Position::Fixed => (natural_x, natural_y),
        Position::Relative => (natural_x + left_px, natural_y + top_px),
        Position::Sticky if style.top == Length::Auto => (natural_x, natural_y),
        Position::Sticky => (natural_x, natural_y.max(scroll_y + top_px)),
    };
    (finite_or(x, 0.0), finite_or(y, 0.0))
}

pub(super) fn resolve_length_px(len: Length, basis: f32) -> Option<f32> {
    let px = match len {
        Length::Auto => return None,
        Length::Px(px) => px,
        Length::Percent(pct) => finite_or(basis, 0.0) * pct / 100.0,
        Length::Calc { px, pct } => finite_or(basis, 0.0) * pct / 100.0 + px,
        other => other.resolve_viewport_px(finite_or(basis, 0.0), finite_or(basis, 0.0))?,
    };
    px.is_finite().then_some(px)
}

pub(super) fn finite_or(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

pub(super) fn resolve_stacking(
    slot: &NodeSlot,
    style: &ComputedStyle,
    ctx: ExtractCtx,
    is_open_dialog: bool,
) -> (HitLayer, i32) {
    let creates_top_layer = is_open_dialog || slot.attr("popover").is_some();
    let respects_z_index = style.position != Position::Static || ctx.in_flex_or_grid;
    let effective_z_prop = if respects_z_index {
        style.z_index
    } else {
        None
    };
    let creates_stacking = creates_top_layer
        || effective_z_prop.is_some()
        || style.opacity < 1.0
        || style.isolation_isolate
        || style.has_transform
        || style.has_filter
        || style.has_clip_path
        || style.contain_paint;
    let layer = if creates_top_layer {
        HitLayer::TopLayer
    } else {
        ctx.layer
    };
    let z_index = if creates_stacking {
        effective_z_prop.unwrap_or(ctx.z_index)
    } else {
        ctx.z_index
    };
    (layer, z_index)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_child_ctx(
    style: &ComputedStyle,
    ctx: ExtractCtx,
    slot_index: u32,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    layer: HitLayer,
    z_index: i32,
    inert: bool,
    sensitive: bool,
) -> ExtractCtx {
    let clip = if style.clips_overflow() {
        let clip_box = Rect { x, y, width, height };
        Some(ctx.clip.map_or(clip_box, |p| p.intersect(&clip_box).unwrap_or_default()))
    } else {
        ctx.clip
    };
    let containing = if establishes_containing_block(style) {
        ContainingBlock { x, y, clip }
    } else {
        ctx.containing
    };
    let bw = finite_or(style.border_width, 0.0).max(0.0);
    ExtractCtx {
        origin_x: x,
        origin_y: y,
        container_w: (width - style.padding.left - style.padding.right - 2.0 * bw).max(0.0),
        container_h: height,
        clip,
        layer,
        z_index,
        inert,
        sensitive,
        in_flex_or_grid: matches!(style.display, Display::Flex | Display::Grid),
        parent_slot: Some(slot_index),
        parent_box_idx: None,
        offset_parent_slot: if style.position != Position::Static {
            Some(slot_index)
        } else {
            ctx.offset_parent_slot
        },
        containing,
        in_table_part: false,
        depth: ctx.depth.saturating_add(1),
    }
}

#[cfg(test)]
mod tests {
    use skrifa::FontRef;

    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::fonts::resolve_bundled_orlo_font;

    use super::*;

    fn find_slot_by_id(dom: &SlabDom, id: &str) -> u32 {
        (0..dom.len() as u32)
            .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some(id))
            .expect("slot with id")
    }

    #[test]
    fn intrinsic_video_and_audio_sizing_fast_and_taffy() {
        for container_style in ["", "display: flex; flex-direction: column;"] {
            let html = format!(
                r#"<!doctype html><html><body><div style="{container_style}">
                    <video id="v-default"></video>
                    <video id="v-sized" width="640" height="360"></video>
                    <audio id="a-hidden"></audio>
                    <audio id="a-controls" controls></audio>
                </div></body></html>"#
            );
            let dom = parse_html_chunked(&html);
            let styles = compute_styles(&dom);
            let layout = compute_layout(&dom, &styles, Viewport::default());

            let vd = layout
                .get(find_slot_by_id(&dom, "v-default"))
                .expect("v-default box");
            assert_eq!((vd.bounds.width, vd.bounds.height), (300.0, 150.0));

            let vs = layout
                .get(find_slot_by_id(&dom, "v-sized"))
                .expect("v-sized box");
            assert_eq!((vs.bounds.width, vs.bounds.height), (640.0, 360.0));

            let ah = layout
                .get(find_slot_by_id(&dom, "a-hidden"))
                .expect("a-hidden box");
            assert_eq!((ah.bounds.width, ah.bounds.height), (0.0, 0.0));

            let ac = layout
                .get(find_slot_by_id(&dom, "a-controls"))
                .expect("a-controls box");
            assert_eq!((ac.bounds.width, ac.bounds.height), (300.0, 24.0));
        }
    }

    #[test]
    fn flex_auto_height_with_background_grows_to_parent_height() {
        let html = r#"<!doctype html><html><body>
            <div id="outer" style="display: flex; flex-direction: column; width: 400px; height: 300px;">
                <div id="grow" style="flex: 1; background: #1e1e1e;">
                    <div id="inner" style="width: 100%; height: 100%;"></div>
                </div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());

        let grow = layout.get(find_slot_by_id(&dom, "grow")).expect("grow box");
        let inner = layout
            .get(find_slot_by_id(&dom, "inner"))
            .expect("inner box");
        assert_eq!(grow.bounds.height, 300.0);
        assert_eq!(inner.bounds.height, 300.0);
    }

    #[test]
    fn flex_basis_inset_right_bottom_and_margin_auto_layout() {
        let html = r#"<!doctype html><html><body>
            <div id="row" style="display: flex; width: 400px; height: 100px;">
                <div id="a" style="flex: 1; height: 20px;"></div>
                <div id="b" style="flex: 0 0 120px; height: 20px;"></div>
                <div id="c" style="width: 40px; height: 20px; margin-left: auto;"></div>
            </div>
            <div id="rel" style="position: relative; width: 300px; height: 200px;">
                <div id="abs" style="position: absolute; right: 20px; bottom: 10px; width: 50px; height: 30px;"></div>
            </div>
            <div id="flex_auto_wrap" style="display: flex; flex-direction: column; width: 400px;">
                <div id="centered" style="width: 100px; height: 20px; margin: 0 auto;"></div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(&dom, &styles, Viewport::default());

        let a = layout.get(find_slot_by_id(&dom, "a")).expect("a box");
        let b = layout.get(find_slot_by_id(&dom, "b")).expect("b box");
        let c = layout.get(find_slot_by_id(&dom, "c")).expect("c box");
        assert_eq!(a.bounds.width, 240.0);
        assert_eq!(b.bounds.width, 120.0);
        assert_eq!(c.bounds.x, 368.0);

        let abs = layout.get(find_slot_by_id(&dom, "abs")).expect("abs box");
        assert_eq!((abs.bounds.x, abs.bounds.y), (238.0, 268.0));

        let centered = layout
            .get(find_slot_by_id(&dom, "centered"))
            .expect("centered box");
        assert_eq!(centered.bounds.x, 158.0);
    }

    #[test]
    fn flex_column_full_height_gives_map_viewport_height() {
        let html = r#"<!doctype html><html style="height: 100%;"><head><style>
            html, body { height: 100%; margin: 0; }
            body { display: flex; flex-direction: column; }
            #header { height: 55px; }
            #map { flex-grow: 1; }
        </style></head><body>
            <div id="header"></div>
            <div id="map"></div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let layout = compute_layout(
            &dom,
            &styles,
            Viewport {
                width: 1280.0,
                height: 720.0,
                scroll_x: 0.0,
                scroll_y: 0.0,
            },
        );
        let map = layout.get(find_slot_by_id(&dom, "map")).expect("map box");
        assert!(
            map.bounds.height > 600.0,
            "expected #map height > 600, got {}",
            map.bounds.height
        );
    }

    #[test]
    fn small_font_size_text_not_clamped_to_6px_or_20px() {
        for wrapper in ["", "display: flex; flex-direction: column;"] {
            let html = format!(
                r#"<!doctype html><html><body style="margin:0;">
                    <div style="{wrapper}">
                        <span id="tiny" style="font-size: 4px;">hi</span>
                    </div>
                </body></html>"#
            );
            let dom = parse_html_chunked(&html);
            let styles = compute_styles(&dom);
            let layout = compute_layout(&dom, &styles, Viewport::default());
            let tiny_slot = find_slot_by_id(&dom, "tiny");
            let text_slot = dom
                .get(tiny_slot)
                .expect("tiny slot")
                .children
                .first()
                .copied()
                .expect("text child");
            let text_box = layout.get(text_slot).expect("text box");
            assert!(
                text_box.bounds.height > 0.0 && text_box.bounds.height < 6.0,
                "expected 4px text height < 6px, got {} (wrapper: {wrapper:?})",
                text_box.bounds.height
            );
        }
    }

    #[test]
    fn vh_flex_column_and_minmax_grid_size_absolute_editor_layer() {
        let html = r#"<!doctype html><html><head><style>
            html, body { margin: 0; padding: 0; }
            .shell { display: flex; flex-direction: column; height: 100vh; width: 100vw; }
            .bar { height: 60px; }
            .grid {
                --min-track: 100px;
                display: grid;
                width: 100%;
                height: 100%;
                grid-template-columns: minmax(var(--min-track), 1fr);
                grid-template-rows: minmax(var(--min-track), 1fr);
            }
            .cell { border: 4px solid #ccc; min-width: 0; min-height: 0; width: 100%; height: 100%; }
            .rel { position: relative; width: 100%; height: 100%; }
            .abs { position: absolute; width: 100%; height: 100%; }
        </style></head><body>
            <div id="shell" class="shell">
                <div class="bar"></div>
                <div id="grid" class="grid">
                    <div id="cell" class="cell">
                        <div class="rel">
                            <div id="editor" class="abs"></div>
                        </div>
                    </div>
                </div>
            </div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 1280.0,
            height: 720.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, vp);

        let shell = layout.get(find_slot_by_id(&dom, "shell")).expect("shell");
        assert!(
            (shell.bounds.width - 1280.0).abs() < 1.0,
            "expected shell width ~1280 from 100vw, got {}",
            shell.bounds.width
        );
        assert!(
            (shell.bounds.height - 720.0).abs() < 1.0,
            "expected shell height ~720 from 100vh, got {}",
            shell.bounds.height
        );

        let grid = layout.get(find_slot_by_id(&dom, "grid")).expect("grid");
        let cell = layout.get(find_slot_by_id(&dom, "cell")).expect("cell");
        let editor = layout.get(find_slot_by_id(&dom, "editor")).expect("editor");
        assert!(
            editor.bounds.width > 1200.0,
            "expected editor width > 1200 from minmax(100px, 1fr), got {} (grid={:?}, cell={:?})",
            editor.bounds.width,
            grid.bounds,
            cell.bounds
        );
        assert!(
            editor.bounds.height > 600.0,
            "expected editor height > 600 from 100vh + minmax(100px, 1fr), got {} (grid={:?}, cell={:?})",
            editor.bounds.height,
            grid.bounds,
            cell.bounds
        );
    }

    #[test]
    fn bordered_result_cards_expand_without_overlapping_fast_and_taffy() {
        let viewport = Viewport {
            width: 480.0,
            height: 800.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        for container_style in [
            "",
            "max-width: 480px;",
            "display: flex; flex-direction: column;",
        ] {
            let html = format!(
                r#"<!doctype html><html><body style="background: #f5f5f5;">
                <div class="results" style="background: #ffffff; border: 1px solid #e0e0e0; {container_style}">
                    <div id="r0" class="result" style="background: #ffffff; border: 1px solid #cccccc; padding: 12px; margin-bottom: 10px;">
                        <div id="b0" class="result__body" style="background: #fafafa; padding: 8px;">
                            <h2 id="t0" style="font-size: 24px; margin: 0;">First Search Result Heading</h2>
                            <div id="u0" style="font-size: 13px;">https://example.com/first-result</div>
                            <p id="s0" style="font-size: 14px; margin: 4px 0 0 0;">This is a multi-line search result snippet with enough words to wrap across several lines inside a 480px viewport so the card height must grow naturally.</p>
                        </div>
                    </div>
                    <div id="r1" class="result" style="background: #ffffff; border: 1px solid #cccccc; padding: 12px; margin-bottom: 10px;">
                        <div id="b1" class="result__body" style="background: #fafafa; padding: 8px;">
                            <h2 id="t1" style="font-size: 24px; margin: 0;">Second Search Result Heading</h2>
                            <div id="u1" style="font-size: 13px;">https://example.com/second-result</div>
                            <p id="s1" style="font-size: 14px; margin: 4px 0 0 0;">Another multi-line snippet verifying that consecutive bordered and backgrounded cards stack cleanly below each other with zero overlap.</p>
                        </div>
                    </div>
                    <div id="empty-box" style="border: 1px solid #cccccc; background: #eeeeee;"></div>
                </div>
                </body></html>"#
            );
            let dom = parse_html_chunked(&html);
            let styles = compute_styles(&dom);
            let layout = compute_layout(&dom, &styles, viewport);

            let r0 = layout.get(find_slot_by_id(&dom, "r0")).expect("r0 box");
            let b0 = layout.get(find_slot_by_id(&dom, "b0")).expect("b0 box");
            let t0 = layout.get(find_slot_by_id(&dom, "t0")).expect("t0 box");
            let u0 = layout.get(find_slot_by_id(&dom, "u0")).expect("u0 box");
            let s0 = layout.get(find_slot_by_id(&dom, "s0")).expect("s0 box");
            let r1 = layout.get(find_slot_by_id(&dom, "r1")).expect("r1 box");
            let empty = layout
                .get(find_slot_by_id(&dom, "empty-box"))
                .expect("empty-box");

            assert!(
                t0.bounds.height > 20.0,
                "24px heading must exceed 20px ({container_style}): {}",
                t0.bounds.height
            );
            assert!(
                s0.bounds.height > 40.0,
                "wrapped snippet should span multiple lines ({container_style}): {}",
                s0.bounds.height
            );
            assert!(
                b0.bounds.height >= t0.bounds.height + u0.bounds.height + s0.bounds.height,
                "result__body must accommodate its children ({container_style}): body={} children={}",
                b0.bounds.height,
                t0.bounds.height + u0.bounds.height + s0.bounds.height
            );
            assert!(
                r0.bounds.height >= b0.bounds.height,
                "result card must accommodate result__body ({container_style}): r0={} b0={}",
                r0.bounds.height,
                b0.bounds.height
            );
            assert!(
                r1.bounds.y >= r0.bounds.y + r0.bounds.height,
                "consecutive result cards must not overlap ({container_style}): r1.y={} r0.bottom={}",
                r1.bounds.y,
                r0.bounds.y + r0.bounds.height
            );
            assert_eq!(empty.bounds.height, empty.border_width * 2.0);
        }
    }

    fn count_tail_ink_pixels(frame: &crate::raster::RasterFrame, bounds: Rect) -> usize {
        let x0 = (bounds.x + bounds.width * 0.72).floor().max(0.0) as u32;
        let x1 = (bounds.x + bounds.width + 1.0)
            .ceil()
            .min(frame.width as f32) as u32;
        let y0 = bounds.y.floor().max(0.0) as u32;
        let y1 = (bounds.y + bounds.height).ceil().min(frame.height as f32) as u32;
        let mut ink = 0usize;
        for y in y0..y1 {
            for x in x0..x1 {
                let idx = ((y * frame.width + x) * 4) as usize;
                if frame.rgba[idx] < 0xE0
                    && frame.rgba[idx + 1] < 0xE0
                    && frame.rgba[idx + 2] < 0xE0
                {
                    ink += 1;
                }
            }
        }
        ink
    }

    #[test]
    fn custom_webfont_layout_widths_prevent_last_char_clipping() {
        let html = r#"<!doctype html><html><head><style>
            body { margin: 0; font-family: "WideGauge", sans-serif; font-size: 16px; background: #ffffff; color: #000000; }
            nav { display: flex; gap: 16px; padding: 8px; }
            a { display: flex; }
        </style></head><body><nav>
            <a id="l-menu">Menu</a>
            <a id="l-english">English</a>
            <a id="l-download">Download</a>
            <a id="l-results">Results</a>
            <a id="l-settings">Settings</a>
            <a id="l-go">Go</a>
        </nav></body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 800.0,
            height: 100.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };

        let sans_font =
            FontRef::new(resolve_bundled_orlo_font(None, 400, false)).expect("bundled sans font");
        let wide_bytes = resolve_bundled_orlo_font(Some("Orlo Mono"), 700, false);
        let wide_font = FontRef::new(wide_bytes).expect("bundled wide font");
        let mut font_faces = FontFaceRegistry::new();
        assert!(font_faces.register_from_block(
            r#"font-family: "WideGauge"; src: url("https://cdn.example/wide.ttf"); font-weight: 400;"#
        ));
        assert!(font_faces.mark_loaded("WideGauge", 400, false, wide_bytes.to_vec()));

        let fallback_layout = compute_layout(&dom, &styles, vp);
        let webfont_layout = compute_layout_with_fonts(&dom, &styles, vp, &font_faces);
        let frame = crate::raster::render_rgba_with_text_font_resolver(
            &dom,
            &webfont_layout,
            &styles,
            &crate::raster::PaintContext::default(),
            |fam, weight, italic, text| {
                fam.and_then(|f| font_faces.resolve_family_list_for_text(f, weight, italic, text))
                    .or_else(|| Some(resolve_bundled_orlo_font(fam, weight, italic)))
            },
            800,
            100,
        )
        .expect("render webfont nav");

        let mut wider_count = 0usize;
        for (id, label) in [
            ("l-menu", "Menu"),
            ("l-english", "English"),
            ("l-download", "Download"),
            ("l-results", "Results"),
            ("l-settings", "Settings"),
            ("l-go", "Go"),
        ] {
            let slot = find_slot_by_id(&dom, id);
            let fb_box = fallback_layout.get(slot).expect("fallback box");
            let wf_box = webfont_layout.get(slot).expect("webfont box");
            let (sans_w, _) =
                crate::layout::measure_text_block(Some(&sans_font), label, 16.0, None);
            let (expected_w, _) =
                crate::layout::measure_text_block(Some(&wide_font), label, 16.0, None);
            assert!(
                (wf_box.bounds.width - expected_w).abs() <= 1.0,
                "{label}: layout width ({}) must match resolved font measurement ({expected_w}; sans={sans_w})",
                wf_box.bounds.width
            );
            if expected_w > sans_w {
                assert!(wf_box.bounds.width > fb_box.bounds.width);
                wider_count += 1;
            }
            let wrapped = crate::layout::wrap_text_lines(
                Some(&wide_font),
                label,
                16.0,
                f64::from(wf_box.bounds.width),
            );
            assert_eq!(wrapped, vec![label], "{label} must stay on a single line");
            assert!(
                count_tail_ink_pixels(&frame, wf_box.bounds) > 0,
                "{label}: expected last-character ink pixels"
            );
        }
        assert!(
            wider_count >= 2,
            "expected >= 2 wider labels, got {wider_count}"
        );
    }
}
