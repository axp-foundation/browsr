//! Flex and Grid formatting contexts executed directly on [`BoxTree`] via `taffy`'s low-level traits.
//!
//! No secondary `TaffyTree` is constructed. [`BoxId`] values map directly to `taffy::NodeId`
//! and each child item delegates back into the unified box-tree layout engine so flex and grid
//! items can hold blocks, inlines, floats, or nested flex/grid containers.

use std::sync::Arc;

use crate::opentype_cache::FxHashMap;

use taffy::{
    AvailableSpace, CacheTree, CalcHandle, CoreStyle, DetailedGridInfo, Layout,
    LayoutFlexboxContainer, LayoutGridContainer, LayoutInput, LayoutOutput, LayoutPartialTree,
    NodeId, RunMode, Size, SizingMode as TaffySizingMode, Style, TraversePartialTree, TraverseTree,
    compute_cached_layout, compute_flexbox_layout, compute_grid_layout,
};

use crate::css::{ComputedStyle, Display, Position, StyleMap};
use crate::layout::layout_arena::CalcTable;
use crate::layout::taffy_style::compute_flex_abspos_static_pos;
use crate::layout::taffy_tracks::{
    adjust_grid_child_style, available_to_taffy, collect_flex_grid_children,
    fragment_to_layout_output, mirror_rtl_grid_child_pos, resolve_box_grid_container_and_children,
    resolve_grid_first_baseline, taffy_to_available, translate_box_style,
};

use super::block_fc::{
    BoxEdgesResolved, FontContext, layout_block_box_with_known_size, resolve_edges,
};
use super::cache::FragmentCache;
use super::fc::{AvailableSize, ConstraintSpace, FloatSpace, Fragment, PlacedChild, SizingMode};
use super::memo::LayoutMemo;
use super::positioned_fc::{OutOfFlowEntry, resolve_flex_grid_oof_static_pos, shift_oof_entries};
use super::tree::{BoxId, BoxKind, BoxTree, FormattingContext};

/// Threshold above which `BoxTreeTaffyAdapter` allocates a `HashMap` for child lookup.
const CHILD_INDEX_MAP_THRESHOLD: usize = 16;

/// Map a [`BoxId`] directly to a `taffy::NodeId`.
#[inline]
fn box_to_node(id: BoxId) -> NodeId {
    NodeId::from(id.0 as usize)
}

/// Map a `taffy::NodeId` back to a [`BoxId`].
#[inline]
fn node_to_box(id: NodeId) -> BoxId {
    BoxId(usize::from(id) as u32)
}

/// Thin adapter exposing a single flex/grid [`BoxTree`] container and its direct in-flow
/// children directly to `taffy`'s low-level flexbox and grid algorithms.
struct BoxTreeTaffyAdapter<'a, 'f, 'c, 'm> {
    tree: &'a BoxTree,
    styles: &'a StyleMap,
    fonts: FontContext<'f>,
    cache: Option<&'c mut FragmentCache>,
    memo: &'m mut LayoutMemo,
    base_space: ConstraintSpace,
    root_id: NodeId,
    root_style: Style,
    ordered_children: Vec<NodeId>,
    child_index: Option<FxHashMap<u32, usize>>,
    child_styles: Vec<Style>,
    child_layouts: Vec<Layout>,
    child_fragments: Vec<Option<Arc<Fragment>>>,
    child_oof: Vec<Option<Arc<[OutOfFlowEntry]>>>,
    direct_oof: Vec<OutOfFlowEntry>,
    root_layout: Layout,
    container_edges: BoxEdgesResolved,
    is_grid: bool,
    is_vertical_grid: bool,
    is_rtl_grid: bool,
    detailed_grid_info: Option<DetailedGridInfo>,
    calc: CalcTable,
}

impl<'a, 'f, 'c, 'm> BoxTreeTaffyAdapter<'a, 'f, 'c, 'm> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        tree: &'a BoxTree,
        box_id: BoxId,
        styles: &'a StyleMap,
        base_space: ConstraintSpace,
        fonts: FontContext<'f>,
        container_edges: BoxEdgesResolved,
        cache: Option<&'c mut FragmentCache>,
        memo: &'m mut LayoutMemo,
    ) -> Self {
        let default_style = ComputedStyle::default();
        let container_style = tree.box_style_of(box_id, styles, &default_style);
        let parent_display = match tree.get(box_id).map(|n| n.formatting_context) {
            Some(FormattingContext::Grid) => Some(Display::Grid),
            Some(FormattingContext::Flex) => Some(Display::Flex),
            _ => None,
        };
        let is_grid = parent_display == Some(Display::Grid);
        let is_vertical_grid = is_grid && container_style.writing_mode.is_vertical();
        let is_rtl_grid =
            is_grid && container_style.direction == Some(crate::text_shaping::TextDirection::Rtl);
        let mut calc = CalcTable::default();
        let mut root_style = translate_box_style(
            container_style,
            None,
            None,
            true,
            base_space.viewport,
            &mut calc,
        );

        let (in_flow, direct_oof) = collect_flex_grid_children(tree, box_id, styles);
        let len = in_flow.len();
        let mut ordered_children = Vec::with_capacity(len);
        let mut child_index = (len > CHILD_INDEX_MAP_THRESHOLD)
            .then(|| FxHashMap::with_capacity_and_hasher(len, Default::default()));
        let mut child_styles = Vec::with_capacity(len);
        let mut child_cstyles: Vec<&ComputedStyle> = Vec::with_capacity(len);
        for (idx, cid) in in_flow.into_iter().enumerate() {
            let cstyle = tree.box_style_of(cid, styles, &default_style);
            let mut tstyle = translate_box_style(
                cstyle,
                Some(container_style),
                parent_display,
                false,
                base_space.viewport,
                &mut calc,
            );
            adjust_grid_child_style(&mut tstyle, is_vertical_grid, is_rtl_grid);
            ordered_children.push(box_to_node(cid));
            if let Some(map) = child_index.as_mut() {
                map.insert(cid.0, idx);
            }
            child_cstyles.push(cstyle);
            child_styles.push(tstyle);
        }
        if is_grid {
            resolve_box_grid_container_and_children(
                container_style,
                is_vertical_grid,
                &mut root_style,
                &child_cstyles,
                &mut child_styles,
            );
        }

        Self {
            tree,
            styles,
            fonts,
            cache,
            memo,
            base_space,
            root_id: box_to_node(box_id),
            root_style,
            ordered_children,
            child_index,
            child_styles,
            child_layouts: vec![Layout::new(); len],
            child_fragments: (0..len).map(|_| None).collect(),
            child_oof: (0..len).map(|_| None).collect(),
            direct_oof,
            root_layout: Layout::new(),
            container_edges,
            is_grid,
            is_vertical_grid,
            is_rtl_grid,
            detailed_grid_info: None,
            calc,
        }
    }

    #[inline]
    fn child_idx(&self, cid: BoxId) -> Option<usize> {
        if let Some(map) = self.child_index.as_ref() {
            return map.get(&cid.0).copied();
        }
        let target = box_to_node(cid);
        self.ordered_children.iter().position(|&id| id == target)
    }

    fn style_for(&self, node_id: NodeId) -> &Style {
        if node_id == self.root_id {
            return &self.root_style;
        }
        let cid = node_to_box(node_id);
        self.child_idx(cid)
            .and_then(|idx| self.child_styles.get(idx))
            .unwrap_or(&self.root_style)
    }

    fn layout_child_node(
        &mut self,
        cid: BoxId,
        inputs: LayoutInput,
        out_oof: &mut Vec<OutOfFlowEntry>,
    ) -> Fragment {
        let Some(cnode) = self.tree.get(cid) else {
            return Fragment::default();
        };
        if matches!(
            cnode.kind,
            BoxKind::Text | BoxKind::Pseudo | BoxKind::Marker
        ) {
            let parent_id = node_to_box(self.root_id);
            let default_style = ComputedStyle::default();
            let parent_dec = self
                .tree
                .box_style_of(parent_id, self.styles, &default_style)
                .text_decoration;
            return super::intrinsic_sizing::layout_text_item(
                self.tree,
                cnode,
                self.styles,
                parent_dec,
                self.fonts,
                inputs.known_dimensions.width,
                inputs.known_dimensions.height,
            );
        }
        let child_space = ConstraintSpace {
            available_width: taffy_to_available(inputs.available_space.width),
            available_height: taffy_to_available(inputs.available_space.height),
            pct_base_width: match inputs.available_space.width {
                AvailableSpace::MinContent | AvailableSpace::MaxContent => inputs.parent_size.width,
                AvailableSpace::Definite(_) => {
                    inputs.parent_size.width.or(self.base_space.pct_base_width)
                }
            },
            pct_base_height: inputs.parent_size.height.or(inputs
                .known_dimensions
                .height
                .filter(|_| inputs.known_dimensions_are_definite.height)),
            sizing_mode: match (inputs.known_dimensions.width, inputs.available_space.width) {
                (Some(_), _) => SizingMode::Normal,
                (None, AvailableSpace::MinContent) => SizingMode::MinContent,
                (None, AvailableSpace::MaxContent) => SizingMode::MaxContent,
                (None, AvailableSpace::Definite(_)) => SizingMode::FitContent,
            },
            viewport: self.base_space.viewport,
        };
        let known_w = inputs.known_dimensions.width.or_else(|| {
            if inputs.run_mode != RunMode::ComputeSize
                || child_space.pct_base_width.is_some()
                || !matches!(
                    child_space.sizing_mode,
                    SizingMode::MinContent | SizingMode::MaxContent
                )
                || cnode.formatting_context == FormattingContext::Replaced
                || cnode.kind == BoxKind::Replaced
            {
                return None;
            }
            let ds = ComputedStyle::default();
            let cs = self.tree.node_style(cnode, self.styles, &ds);
            if !matches!(cs.width, crate::css::Length::Percent(_)) {
                return None;
            }
            let cw = super::intrinsic_sizing::measure_intrinsic_width(
                self.tree,
                cid,
                self.styles,
                child_space,
                self.fonts,
                self.memo,
            );
            Some(cw + resolve_edges(cs, child_space).h_bp())
        });
        let mut local_floats = FloatSpace::new();
        let compute_size_only = inputs.run_mode == RunMode::ComputeSize;
        let known_size = Some((known_w, inputs.known_dimensions.height));
        if compute_size_only
            && let Some(fc) = self.cache.as_deref_mut()
            && let Some(cached) = fc
                .get_measure_if_clean(cid, child_space, known_size)
                .or_else(|| {
                    fc.get_if_clean(cid, child_space, known_size, false)
                        .map(|f| (*f).clone())
                })
        {
            return cached;
        }
        let child_cache = if compute_size_only {
            None
        } else {
            self.cache.as_deref_mut()
        };
        let frag = layout_block_box_with_known_size(
            self.tree,
            cid,
            self.styles,
            child_space,
            &mut local_floats,
            self.fonts,
            known_size,
            compute_size_only,
            out_oof,
            child_cache,
            self.memo,
        );
        if compute_size_only && let Some(fc) = self.cache.as_deref_mut() {
            fc.store_measure(
                cid,
                child_space,
                known_size,
                frag.width,
                frag.height,
                frag.baseline,
            );
        }
        frag
    }

    fn take_or_layout_child_fragment(
        &mut self,
        idx: usize,
        cid: BoxId,
        layout: Layout,
    ) -> (Arc<Fragment>, Vec<OutOfFlowEntry>) {
        if let Some(f) = self.child_fragments[idx].take() {
            let oof = self.child_oof[idx]
                .take()
                .map(|a| a.to_vec())
                .unwrap_or_default();
            return (f, oof);
        }
        if let Some(f) = self.memo.get_perform_fragment(cid).cloned() {
            let oof = self
                .memo
                .get_perform_oof(cid)
                .map(|a| a.to_vec())
                .unwrap_or_default();
            return (f, oof);
        }
        let mut oof = Vec::new();
        let f = self.layout_child_node(
            cid,
            LayoutInput {
                run_mode: RunMode::PerformLayout,
                sizing_mode: TaffySizingMode::InherentSize,
                axis: taffy::RequestedAxis::Both,
                known_dimensions: Size {
                    width: Some(layout.size.width),
                    height: Some(layout.size.height),
                },
                known_dimensions_are_definite: Size {
                    width: true,
                    height: true,
                },
                parent_size: Size {
                    width: Some(self.root_layout.size.width),
                    height: Some(self.root_layout.size.height),
                },
                available_space: Size {
                    width: AvailableSpace::Definite(layout.size.width),
                    height: AvailableSpace::Definite(layout.size.height),
                },
                vertical_margins_are_collapsible: taffy::Line::FALSE,
            },
            &mut oof,
        );
        (Arc::new(f), oof)
    }

    fn finish(
        mut self,
        output: LayoutOutput,
        run_mode: RunMode,
        edges: BoxEdgesResolved,
        is_grid: bool,
        parent_oof: &mut Vec<OutOfFlowEntry>,
    ) -> (Fragment, Option<DetailedGridInfo>) {
        if run_mode == RunMode::ComputeSize {
            return (
                Fragment {
                    width: output.size.width,
                    height: output.size.height,
                    baseline: output.baselines.first,
                    overflow_width: output.size.width,
                    overflow_height: output.size.height,
                    ..Fragment::default()
                },
                None,
            );
        }
        if is_grid {
            self.resolve_direct_oof(edges, true, parent_oof);
        } else {
            self.apply_flex_oof_static_pos();
            parent_oof.append(&mut self.direct_oof);
        }
        let len = self.ordered_children.len();
        let mut children = Vec::with_capacity(len);
        let mut overflow_w = self.root_layout.size.width;
        let mut overflow_h = self.root_layout.size.height;

        for idx in 0..len {
            let cid = node_to_box(self.ordered_children[idx]);
            let layout = self.child_layouts[idx];
            let (frag, mut child_oof) = self.take_or_layout_child_fragment(idx, cid, layout);
            let (cx, cy) = if self.is_rtl_grid {
                let e = self.container_edges;
                mirror_rtl_grid_child_pos(
                    layout.location,
                    layout.size,
                    self.root_layout.size,
                    e.border,
                    e.padding,
                    self.is_vertical_grid,
                )
            } else {
                (layout.location.x, layout.location.y)
            };
            shift_oof_entries(&mut child_oof, cx, cy);
            parent_oof.extend(child_oof);
            overflow_w = overflow_w.max(cx + frag.overflow_width.max(frag.width));
            overflow_h = overflow_h.max(cy + frag.overflow_height.max(frag.height));
            children.push(PlacedChild {
                box_id: cid,
                x: cx,
                y: cy,
                fragment: frag,
            });
        }

        let baseline = if self.is_grid {
            resolve_grid_first_baseline(
                &children,
                self.detailed_grid_info.as_ref(),
                &self.child_styles,
                self.root_style.align_items,
                self.root_layout.size.height,
                self.container_edges.margin[2],
                self.is_vertical_grid,
                output.baselines.first,
            )
        } else {
            output.baselines.first.or_else(|| {
                children
                    .first()
                    .and_then(|c| c.fragment.baseline.map(|b| c.y + b))
            })
        };

        (
            Fragment {
                width: self.root_layout.size.width,
                height: self.root_layout.size.height,
                baseline,
                overflow_width: overflow_w,
                overflow_height: overflow_h,
                children,
                ..Fragment::default()
            },
            self.detailed_grid_info,
        )
    }

    fn apply_flex_oof_static_pos(&mut self) {
        if self.direct_oof.is_empty() {
            return;
        }
        let Some(node) = self.tree.get(node_to_box(self.root_id)) else {
            return;
        };
        if node.formatting_context != FormattingContext::Flex {
            return;
        }
        let default_style = ComputedStyle::default();
        let pstyle = self.tree.node_style(node, self.styles, &default_style);
        let e = self.container_edges;
        let (cx, cy) = (e.border[3] + e.padding[3], e.border[0] + e.padding[0]);
        let (cw, ch) = (
            (self.root_layout.size.width - e.h_bp()).max(0.0),
            (self.root_layout.size.height - e.v_bp()).max(0.0),
        );
        let abs_space = ConstraintSpace {
            available_width: AvailableSize::Definite(cw),
            available_height: AvailableSize::Definite(ch),
            pct_base_width: Some(cw),
            pct_base_height: Some(ch),
            sizing_mode: SizingMode::FitContent,
            viewport: self.base_space.viewport,
        };
        for idx in 0..self.direct_oof.len() {
            let entry = self.direct_oof[idx];
            if entry.position != Position::Absolute {
                continue;
            }
            let cs = self
                .tree
                .box_style_of(entry.box_id, self.styles, &default_style);
            let (mut floats, mut ignored_oof) = (FloatSpace::new(), Vec::new());
            let frag = layout_block_box_with_known_size(
                self.tree,
                entry.box_id,
                self.styles,
                abs_space,
                &mut floats,
                self.fonts,
                None,
                true,
                &mut ignored_oof,
                None,
                self.memo,
            );
            let margin = resolve_edges(cs, abs_space).margin;
            let (sx, sy) = compute_flex_abspos_static_pos(
                pstyle,
                cs,
                frag.width,
                frag.height,
                margin,
                cx,
                cy,
                cw,
                ch,
            );
            self.direct_oof[idx].static_x = sx;
            self.direct_oof[idx].static_y = sy;
        }
    }

    fn resolve_direct_oof(
        &mut self,
        edges: BoxEdgesResolved,
        is_grid: bool,
        parent_oof: &mut Vec<OutOfFlowEntry>,
    ) {
        let default_style = ComputedStyle::default();
        let container_style =
            self.tree
                .box_style_of(node_to_box(self.root_id), self.styles, &default_style);
        for entry in &mut self.direct_oof {
            let child_style = self
                .tree
                .box_style_of(entry.box_id, self.styles, &default_style);
            let (sx, sy) = resolve_flex_grid_oof_static_pos(
                container_style,
                child_style,
                is_grid,
                self.root_layout.size.width,
                self.root_layout.size.height,
                edges,
            );
            entry.static_x = sx;
            entry.static_y = sy;
        }
        parent_oof.append(&mut self.direct_oof);
    }
}

impl TraversePartialTree for BoxTreeTaffyAdapter<'_, '_, '_, '_> {
    type ChildIter<'a>
        = std::iter::Copied<std::slice::Iter<'a, NodeId>>
    where
        Self: 'a;

    fn child_ids(&self, parent: NodeId) -> Self::ChildIter<'_> {
        if parent == self.root_id {
            self.ordered_children.iter().copied()
        } else {
            [].iter().copied()
        }
    }

    fn child_count(&self, parent: NodeId) -> usize {
        if parent == self.root_id {
            self.ordered_children.len()
        } else {
            0
        }
    }

    fn get_child_id(&self, parent: NodeId, index: usize) -> NodeId {
        if parent == self.root_id {
            self.ordered_children[index]
        } else {
            parent
        }
    }
}

impl TraverseTree for BoxTreeTaffyAdapter<'_, '_, '_, '_> {}

impl CacheTree for BoxTreeTaffyAdapter<'_, '_, '_, '_> {
    fn cache_get(&self, node_id: NodeId, input: &LayoutInput) -> Option<LayoutOutput> {
        self.memo.taffy_cache_get(node_to_box(node_id), input)
    }

    fn cache_store(&mut self, node_id: NodeId, input: &LayoutInput, layout_output: LayoutOutput) {
        self.memo
            .taffy_cache_store(node_to_box(node_id), input, layout_output);
    }

    fn cache_clear(&mut self, node_id: NodeId) {
        self.memo.taffy_cache_clear(node_to_box(node_id));
    }
}

impl LayoutPartialTree for BoxTreeTaffyAdapter<'_, '_, '_, '_> {
    type CoreContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type CustomIdent = <Style as CoreStyle>::CustomIdent;

    fn get_core_container_style(&self, node_id: NodeId) -> Self::CoreContainerStyle<'_> {
        self.style_for(node_id)
    }

    fn resolve_calc_value(&self, handle: CalcHandle, basis: f32) -> f32 {
        self.calc.resolve(handle, basis)
    }

    fn set_unrounded_layout(&mut self, node_id: NodeId, layout: &Layout) {
        if node_id == self.root_id {
            self.root_layout = *layout;
            return;
        }
        let cid = node_to_box(node_id);
        if let Some(idx) = self.child_idx(cid) {
            self.child_layouts[idx] = *layout;
        }
    }

    fn compute_child_layout(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        if inputs.run_mode == RunMode::PerformHiddenLayout {
            return LayoutOutput::HIDDEN;
        }
        let cid = node_to_box(node_id);
        let Some(idx) = self.child_idx(cid) else {
            return LayoutOutput::HIDDEN;
        };
        let is_perform = inputs.run_mode == RunMode::PerformLayout;
        let mut computed_frag: Option<Fragment> = None;
        let mut computed_oof: Vec<OutOfFlowEntry> = Vec::new();
        let output = compute_cached_layout(self, node_id, inputs, |tree, _nid, inp| {
            let mut oof = Vec::new();
            let frag = tree.layout_child_node(cid, inp, &mut oof);
            let out = fragment_to_layout_output(&frag);
            if is_perform {
                computed_frag = Some(frag);
                computed_oof = oof;
            }
            out
        });
        if is_perform {
            if let Some(frag) = computed_frag {
                let arc_frag = Arc::new(frag);
                self.memo.store_perform_fragment(cid, Arc::clone(&arc_frag));
                self.child_fragments[idx] = Some(arc_frag);
                if computed_oof.is_empty() {
                    self.child_oof[idx] = None;
                } else {
                    let arc_oof: Arc<[OutOfFlowEntry]> = computed_oof.into();
                    self.memo.store_perform_oof(cid, Arc::clone(&arc_oof));
                    self.child_oof[idx] = Some(arc_oof);
                }
            } else if self.child_fragments[idx].is_none() {
                self.child_fragments[idx] = self.memo.get_perform_fragment(cid).cloned();
                self.child_oof[idx] = self.memo.get_perform_oof(cid).cloned();
            }
        }
        output
    }
}

impl LayoutFlexboxContainer for BoxTreeTaffyAdapter<'_, '_, '_, '_> {
    type FlexboxContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type FlexboxItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, node_id: NodeId) -> Self::FlexboxContainerStyle<'_> {
        self.style_for(node_id)
    }

    fn get_flexbox_child_style(&self, node_id: NodeId) -> Self::FlexboxItemStyle<'_> {
        self.style_for(node_id)
    }
}

impl LayoutGridContainer for BoxTreeTaffyAdapter<'_, '_, '_, '_> {
    type GridContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type GridItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_grid_container_style(&self, node_id: NodeId) -> Self::GridContainerStyle<'_> {
        self.style_for(node_id)
    }

    fn get_grid_child_style(&self, node_id: NodeId) -> Self::GridItemStyle<'_> {
        self.style_for(node_id)
    }

    fn set_detailed_grid_info(&mut self, node_id: NodeId, info: DetailedGridInfo) {
        if node_id == self.root_id {
            self.detailed_grid_info = Some(info);
        }
    }
}

/// Pre-resolved container dimensions passed from `block_fc` into `layout_flex_grid_box`.
#[derive(Debug, Clone, Copy)]
pub(super) struct FlexGridContainerSize {
    pub(super) border_box_w: f32,
    pub(super) is_auto_w: bool,
    pub(super) explicit_h: Option<f32>,
    pub(super) edges: BoxEdgesResolved,
    pub(super) known_size: Option<(Option<f32>, Option<f32>)>,
}

/// Lay out a [`FormattingContext::Flex`] or [`FormattingContext::Grid`] box directly on [`BoxTree`].
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(super) fn layout_flex_grid_box(
    tree: &BoxTree,
    box_id: BoxId,
    styles: &StyleMap,
    space: ConstraintSpace,
    fonts: FontContext<'_>,
    container: FlexGridContainerSize,
    compute_size_only: bool,
    parent_oof: &mut Vec<OutOfFlowEntry>,
    cache: Option<&mut FragmentCache>,
    memo: &mut LayoutMemo,
) -> (Fragment, Option<DetailedGridInfo>) {
    let Some(node) = tree.get(box_id) else {
        return (Fragment::default(), None);
    };
    let mut adapter = BoxTreeTaffyAdapter::new(
        tree,
        box_id,
        styles,
        space,
        fonts,
        container.edges,
        cache,
        memo,
    );
    let root_id = adapter.root_id;

    let (known_w, known_h) = if let Some((kw, kh)) = container.known_size {
        (kw, kh)
    } else {
        let kw = match space.sizing_mode {
            SizingMode::Normal => Some(container.border_box_w),
            SizingMode::FitContent | SizingMode::MinContent | SizingMode::MaxContent => {
                (!container.is_auto_w).then_some(container.border_box_w)
            }
        };
        let kh = container.explicit_h.map(|h| h + container.edges.v_bp());
        (kw, kh)
    };

    let run_mode = if compute_size_only
        || matches!(
            space.sizing_mode,
            SizingMode::MinContent | SizingMode::MaxContent
        ) {
        RunMode::ComputeSize
    } else {
        RunMode::PerformLayout
    };

    let inputs = LayoutInput {
        run_mode,
        sizing_mode: TaffySizingMode::InherentSize,
        axis: taffy::RequestedAxis::Both,
        known_dimensions: Size {
            width: known_w,
            height: known_h,
        },
        known_dimensions_are_definite: Size {
            width: known_w.is_some(),
            height: known_h.is_some(),
        },
        parent_size: Size {
            width: space.pct_base_width,
            height: space.pct_base_height,
        },
        available_space: Size {
            width: available_to_taffy(space.available_width),
            height: available_to_taffy(space.available_height),
        },
        vertical_margins_are_collapsible: taffy::Line::FALSE,
    };

    let is_grid = node.formatting_context == FormattingContext::Grid;
    let output = if is_grid {
        compute_grid_layout(&mut adapter, root_id, inputs)
    } else {
        compute_flexbox_layout(&mut adapter, root_id, inputs)
    };
    adapter.root_layout.size = output.size;
    adapter.finish(output, run_mode, container.edges, is_grid, parent_oof)
}

#[cfg(test)]
mod tests {
    #[test]
    fn vert_rl_flex_abspos_staticpos_align_self_matches_spec() {
        let cases: &[(&str, f32, f32)] = &[
            ("auto", 10.0, -2.0),
            ("normal", 10.0, -2.0),
            ("stretch", 10.0, -2.0),
            ("baseline", 10.0, -2.0),
            ("last baseline", 2.0, 2.0),
            ("center", 6.0, 0.0),
            ("start", 10.0, -2.0),
            ("end", 2.0, 2.0),
            ("self-start", 2.0, 2.0),
            ("self-end", 10.0, -2.0),
            ("flex-start", 10.0, -2.0),
            ("flex-end", 2.0, 2.0),
            ("left", 10.0, -2.0),
            ("right", 10.0, -2.0),
        ];
        let mut html = String::from(
            r#"<!doctype html><style>
                body { margin: 0; }
                .container {
                    display: flex;
                    position: relative;
                    flex-flow: row;
                    writing-mode: vertical-rl;
                    padding: 1px 2px;
                    border: 1px solid black;
                }
                .big > .container { height: 10px; width: 16px; }
                .small > .container { height: 2px; width: 4px; }
                .container > * {
                    position: absolute;
                    writing-mode: horizontal-tb;
                    height: 6px;
                    width: 8px;
                }
            </style><div class="big">"#,
        );
        for (i, (val, _, _)) in cases.iter().enumerate() {
            html.push_str(&format!(
                r#"<div class="container"><div id="b{i}" style="align-self: {val}"></div></div>"#
            ));
        }
        html.push_str(r#"</div><div class="small">"#);
        for (i, (val, _, _)) in cases.iter().enumerate() {
            html.push_str(&format!(
                r#"<div class="container"><div id="s{i}" style="align-self: {val}"></div></div>"#
            ));
        }
        html.push_str("</div>");

        let dom = crate::dom::parse_html_chunked(&html);
        let styles = crate::css::compute_styles(&dom);
        let tree = crate::layout::compute_layout(&dom, &styles, crate::layout::Viewport::default());
        for (i, (val, exp_big, exp_small)) in cases.iter().enumerate() {
            let big_id = format!("b{i}");
            let big_slot = dom
                .iter_slots()
                .find(|s| s.attr("id") == Some(big_id.as_str()))
                .map(|s| s.slot_index)
                .expect("big slot");
            let big_m = tree.offset_metrics(big_slot).expect("big metrics");
            assert_eq!(
                (big_m.offset_left, big_m.offset_top),
                (*exp_big, 1.0),
                "big align-self: {val}"
            );

            let small_id = format!("s{i}");
            let small_slot = dom
                .iter_slots()
                .find(|s| s.attr("id") == Some(small_id.as_str()))
                .map(|s| s.slot_index)
                .expect("small slot");
            let small_m = tree.offset_metrics(small_slot).expect("small metrics");
            assert_eq!(
                (small_m.offset_left, small_m.offset_top),
                (*exp_small, 1.0),
                "small align-self: {val}"
            );
        }
    }
}
