//! Flex and Grid formatting contexts executed directly on [`BoxTree`] via `taffy`'s low-level traits.
//!
//! No secondary `TaffyTree` is constructed. [`BoxId`] values map directly to `taffy::NodeId`
//! and each child item delegates back into the unified box-tree layout engine so flex and grid
//! items can hold blocks, inlines, floats, or nested flex/grid containers.

use std::sync::Arc;

use crate::opentype_cache::FxHashMap;

use taffy::{
    AvailableSpace, Baselines, CacheTree, CalcHandle, CoreStyle, DetailedGridInfo, Dimension,
    Layout, LayoutFlexboxContainer, LayoutGridContainer, LayoutInput, LayoutOutput,
    LayoutPartialTree, NodeId, RunMode, ScrollableOverflow, Size, SizingMode as TaffySizingMode,
    Style, TraversePartialTree, TraverseTree, compute_cached_layout, compute_flexbox_layout,
    compute_grid_layout,
};

use crate::css::{ComputedStyle, Display, Length, StyleMap};
use crate::layout::layout_arena::CalcTable;
use crate::layout::taffy_style::{
    apply_box_edges_with_borders, apply_flex_grid_style, apply_named_grid_area, map_grid_placement,
    map_overflow, to_size_limit,
};
use crate::layout::text_measure::{
    measure_line_width_identified, normalize_whitespace, resolve_line_height_px,
};
use crate::layout::tree::{InlineRun, Viewport};
use crate::shaping_metrics::VariableAxisConfig;

use super::block_fc::{BoxEdgesResolved, FontContext, layout_block_box_with_known_size};
use super::cache::FragmentCache;
use super::fc::{AvailableSize, ConstraintSpace, FloatSpace, Fragment, PlacedChild, SizingMode};
use super::memo::LayoutMemo;
use super::positioned_fc::{OutOfFlowEntry, shift_oof_entries};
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
        let mut calc = CalcTable::default();
        let root_style = translate_box_style(
            container_style,
            None,
            None,
            true,
            base_space.viewport,
            &mut calc,
        );

        let raw_children = tree.children(box_id);
        let mut direct_oof = Vec::new();
        let mut in_flow = Vec::with_capacity(raw_children.len());
        for &cid in raw_children {
            let Some(cnode) = tree.get(cid) else {
                continue;
            };
            if let Some(pos) = cnode.out_of_flow {
                direct_oof.push(OutOfFlowEntry {
                    box_id: cid,
                    position: pos,
                    static_x: 0.0,
                    static_y: 0.0,
                });
            } else {
                in_flow.push(cid);
            }
        }
        let order_of = |cid: &BoxId| -> i32 {
            tree.get(*cid)
                .and_then(|n| n.dom_slot)
                .and_then(|s| styles.get(&s))
                .map_or(0, |s| s.order)
        };
        if in_flow.iter().any(|cid| order_of(cid) != 0) {
            in_flow.sort_by_key(order_of);
        }

        let len = in_flow.len();
        let mut ordered_children = Vec::with_capacity(len);
        let mut child_index = (len > CHILD_INDEX_MAP_THRESHOLD)
            .then(|| FxHashMap::with_capacity_and_hasher(len, Default::default()));
        let mut child_styles = Vec::with_capacity(len);

        for (idx, cid) in in_flow.into_iter().enumerate() {
            let cstyle = tree.box_style_of(cid, styles, &default_style);
            let tstyle = translate_box_style(
                cstyle,
                Some(container_style),
                parent_display,
                false,
                base_space.viewport,
                &mut calc,
            );
            ordered_children.push(box_to_node(cid));
            if let Some(map) = child_index.as_mut() {
                map.insert(cid.0, idx);
            }
            child_styles.push(tstyle);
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
            return layout_text_item(
                self.tree,
                cnode,
                self.styles,
                parent_dec,
                self.fonts,
                inputs,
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
            pct_base_height: inputs.parent_size.height,
            sizing_mode: match (inputs.known_dimensions.width, inputs.available_space.width) {
                (Some(_), _) => SizingMode::Normal,
                (None, AvailableSpace::MinContent) => SizingMode::MinContent,
                (None, AvailableSpace::MaxContent) => SizingMode::MaxContent,
                (None, AvailableSpace::Definite(_)) => SizingMode::Normal,
            },
            viewport: self.base_space.viewport,
        };
        let mut local_floats = FloatSpace::new();
        let compute_size_only = inputs.run_mode == RunMode::ComputeSize;
        let known_size = Some((
            inputs.known_dimensions.width,
            inputs.known_dimensions.height,
        ));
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

    fn finish(
        mut self,
        output: LayoutOutput,
        run_mode: RunMode,
        parent_oof: &mut Vec<OutOfFlowEntry>,
    ) -> Fragment {
        if run_mode == RunMode::ComputeSize {
            return Fragment {
                width: output.size.width,
                height: output.size.height,
                baseline: output.baselines.first,
                overflow_width: output.size.width,
                overflow_height: output.size.height,
                margin_collapsed_top: 0.0,
                margin_collapsed_bottom: 0.0,
                inline_runs: Vec::new(),
                inline_fragments: Vec::new(),
                children: Vec::new(),
            };
        }
        parent_oof.append(&mut self.direct_oof);
        let len = self.ordered_children.len();
        let mut children = Vec::with_capacity(len);
        let mut overflow_w = self.root_layout.size.width;
        let mut overflow_h = self.root_layout.size.height;

        for idx in 0..len {
            let cid = node_to_box(self.ordered_children[idx]);
            let layout = self.child_layouts[idx];
            let (frag, mut child_oof) = if let Some(f) = self.child_fragments[idx].take() {
                let oof = self.child_oof[idx]
                    .take()
                    .map(|a| a.to_vec())
                    .unwrap_or_default();
                (f, oof)
            } else if let Some(f) = self.memo.get_perform_fragment(cid).cloned() {
                let oof = self
                    .memo
                    .get_perform_oof(cid)
                    .map(|a| a.to_vec())
                    .unwrap_or_default();
                (f, oof)
            } else {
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
            };
            shift_oof_entries(&mut child_oof, layout.location.x, layout.location.y);
            parent_oof.extend(child_oof);
            overflow_w = overflow_w.max(layout.location.x + frag.overflow_width.max(frag.width));
            overflow_h = overflow_h.max(layout.location.y + frag.overflow_height.max(frag.height));
            children.push(PlacedChild {
                box_id: cid,
                x: layout.location.x,
                y: layout.location.y,
                fragment: frag,
            });
        }

        let baseline = output.baselines.first.or_else(|| {
            children
                .first()
                .and_then(|c| c.fragment.baseline.map(|b| c.y + b))
        });

        Fragment {
            width: self.root_layout.size.width,
            height: self.root_layout.size.height,
            baseline,
            overflow_width: overflow_w,
            overflow_height: overflow_h,
            margin_collapsed_top: 0.0,
            margin_collapsed_bottom: 0.0,
            inline_runs: Vec::new(),
            inline_fragments: Vec::new(),
            children,
        }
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

fn fragment_to_layout_output(frag: &Fragment) -> LayoutOutput {
    let overflow = ScrollableOverflow::new(
        taffy::Rect {
            left: 0.0,
            top: 0.0,
            right: frag.overflow_width.max(0.0),
            bottom: frag.overflow_height.max(0.0),
        },
        taffy::Point { x: false, y: false },
    );
    LayoutOutput::from_sizes_and_baselines(
        Size {
            width: frag.width,
            height: frag.height,
        },
        overflow,
        Baselines {
            first: frag.baseline,
            last: frag.baseline,
        },
    )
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

    fn set_detailed_grid_info(&mut self, _node_id: NodeId, _info: DetailedGridInfo) {}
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
) -> Fragment {
    let Some(node) = tree.get(box_id) else {
        return Fragment::default();
    };
    let mut adapter = BoxTreeTaffyAdapter::new(tree, box_id, styles, space, fonts, cache, memo);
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

    let output = match node.formatting_context {
        FormattingContext::Grid => compute_grid_layout(&mut adapter, root_id, inputs),
        _ => compute_flexbox_layout(&mut adapter, root_id, inputs),
    };
    adapter.root_layout.size = output.size;
    adapter.finish(output, run_mode, parent_oof)
}

fn translate_box_style(
    style: &ComputedStyle,
    parent_style: Option<&ComputedStyle>,
    parent_display: Option<Display>,
    is_root: bool,
    viewport: Viewport,
    calc: &mut CalcTable,
) -> Style {
    let display = match style.display_computed.as_deref() {
        Some("inline-flex") => taffy::Display::Flex,
        Some("inline-grid") => taffy::Display::Grid,
        _ => match style.display {
            Display::Flex => taffy::Display::Flex,
            Display::Grid => taffy::Display::Grid,
            Display::FlowRoot => taffy::Display::FlowRoot,
            Display::None | Display::Contents => taffy::Display::None,
            _ => taffy::Display::Block,
        },
    };
    let mut out = Style {
        display,
        box_sizing: if style.border_box_sizing {
            taffy::BoxSizing::BorderBox
        } else {
            taffy::BoxSizing::ContentBox
        },
        size: Size {
            width: dimension_from_length(style.width, viewport, calc),
            height: dimension_from_length(style.height, viewport, calc),
        },
        min_size: Size {
            width: to_size_limit(style.min_width, viewport, calc),
            height: to_size_limit(style.min_height, viewport, calc),
        },
        max_size: Size {
            width: to_size_limit(style.max_width, viewport, calc),
            height: to_size_limit(style.max_height, viewport, calc),
        },
        overflow: taffy::Point {
            x: map_overflow(style.overflow_x),
            y: map_overflow(style.overflow_y),
        },
        aspect_ratio: style.aspect_ratio.map(|r| r.ratio),
        grid_column: map_grid_placement(style.grid_column),
        grid_row: map_grid_placement(style.grid_row),
        ..Default::default()
    };
    let margin = if is_root {
        [Length::Px(0.0); 4]
    } else {
        style.margin_lengths
    };
    apply_box_edges_with_borders(
        &mut out,
        style.border_sides.used_widths(),
        margin,
        style.padding_lengths,
        viewport,
        calc,
    );
    apply_flex_grid_style(&mut out, style, parent_display, viewport, calc);
    if !is_root {
        apply_named_grid_area(&mut out, style, parent_style, parent_display);
    }
    out
}

fn dimension_from_length(len: Length, viewport: Viewport, calc: &mut CalcTable) -> Dimension {
    match len {
        Length::Px(px) => Dimension::length(px.max(0.0)),
        Length::Percent(pct) => Dimension::percent((pct / 100.0).max(0.0)),
        Length::Calc { px, pct } => Dimension::calc(calc.insert(px, pct, true)),
        Length::Math(id) => Dimension::calc(calc.insert_math(id, true)),
        Length::Auto | Length::MinContent | Length::MaxContent | Length::FitContent(_) => {
            Dimension::auto()
        }
        other => other
            .resolve_viewport_px(viewport.width, viewport.height)
            .map_or_else(Dimension::auto, |vp| Dimension::length(vp.max(0.0))),
    }
}

fn available_to_taffy(avail: AvailableSize) -> AvailableSpace {
    match avail {
        AvailableSize::Definite(px) => AvailableSpace::Definite(px.max(0.0)),
        AvailableSize::MinContent => AvailableSpace::MinContent,
        AvailableSize::MaxContent | AvailableSize::Indefinite => AvailableSpace::MaxContent,
    }
}

fn taffy_to_available(avail: AvailableSpace) -> AvailableSize {
    match avail {
        AvailableSpace::Definite(px) => AvailableSize::Definite(px.max(0.0)),
        AvailableSpace::MinContent => AvailableSize::MinContent,
        AvailableSpace::MaxContent => AvailableSize::MaxContent,
    }
}

fn layout_text_item(
    tree: &BoxTree,
    node: &super::tree::LayoutBoxNode,
    styles: &StyleMap,
    parent_dec: crate::css::TextDecoration,
    fonts: FontContext<'_>,
    inputs: LayoutInput,
) -> Fragment {
    let default_style = ComputedStyle::default();
    let style = tree.node_style(node, styles, &default_style);
    let text_decoration = if style.text_decoration.is_none() {
        parent_dec
    } else {
        style.text_decoration
    };
    let raw = node.text.as_deref().unwrap_or("");
    let text = normalize_whitespace(raw, style.white_space, false);
    if text.is_empty() {
        return Fragment::default();
    }
    let axes = VariableAxisConfig::from_css(style.font_weight, style.font_stretch);
    let (measured_w, lh) = fonts.with_font(style, &text, |font, font_id| {
        let w = measure_line_width_identified(font, font_id, &text, style.font_size, axes).max(0.0);
        let h = resolve_line_height_px(font, style.font_size, axes, style.line_height)
            .max(style.font_size);
        (w, h)
    });
    let w = inputs.known_dimensions.width.unwrap_or(measured_w);
    let h = inputs.known_dimensions.height.unwrap_or(lh);
    let baseline = (h > 0.0).then_some(h * 0.8);
    let run = InlineRun {
        slot_index: node.dom_slot.unwrap_or(0),
        text,
        x: 0.0,
        y: 0.0,
        width: w,
        height: h,
        background: style.background,
        color: style.color,
        font_size: style.font_size,
        font_weight: style.font_weight,
        font_italic: style.font_italic,
        font_stretch: style.font_stretch,
        opacity: style.opacity,
        text_decoration,
    };
    Fragment {
        width: w,
        height: h,
        baseline,
        overflow_width: w.max(measured_w),
        overflow_height: h,
        margin_collapsed_top: 0.0,
        margin_collapsed_bottom: 0.0,
        inline_runs: vec![run],
        inline_fragments: Vec::new(),
        children: Vec::new(),
    }
}
