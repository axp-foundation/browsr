//! Layout node arena implementing the `taffy` low-level tree traits.
//!
//! `taffy::TaffyTree` resolves every `calc()` value to zero. This arena resolves `calc()`
//! against the percentage basis that the layout algorithms supply for each containing block.

use taffy::{
    AvailableSpace, BlockContext, Cache, CacheTree, CalcHandle, CoreStyle, DetailedGridInfo,
    DetailedLayoutInfo, Display, Layout, LayoutBlockContainer, LayoutContainingBlock,
    LayoutFlexboxContainer, LayoutGridContainer, LayoutInput, LayoutOutput, LayoutPartialTree,
    NodeId, RoundTree, RunMode, Size, Style, TraversePartialTree, TraverseTree,
    compute_block_layout, compute_cached_layout, compute_flexbox_layout, compute_grid_layout,
    compute_hidden_layout, compute_leaf_layout, compute_oof_layout, compute_root_layout,
    round_layout,
};

use super::taffy_bridge::finite_or;
use crate::css::{CalcId, eval_calc};

/// Handle bits reserved by `taffy` for its length tag.
const CALC_HANDLE_SHIFT: u32 = 3;

/// Deferred `calc()` expression referenced by `taffy::CalcHandle`.
#[derive(Debug, Clone, Copy)]
enum CalcExpr {
    /// Linear expression: `basis * fraction + px`.
    Linear {
        px: f32,
        fraction: f32,
        non_negative: bool,
    },
    /// Interned math expression tree (`min`, `max`, `clamp`, nested `calc`).
    Math { id: CalcId, non_negative: bool },
}

/// `calc()` expressions referenced by the styles of one layout arena.
#[derive(Debug, Default)]
pub(super) struct CalcTable {
    exprs: Vec<CalcExpr>,
}

impl CalcTable {
    /// Store `calc(pct% + px)` and return its handle. A `non_negative` expression clamps at zero.
    pub(super) fn insert(&mut self, px: f32, pct: f32, non_negative: bool) -> CalcHandle {
        self.exprs.push(CalcExpr::Linear {
            px: finite_or(px, 0.0),
            fraction: finite_or(pct, 0.0) / 100.0,
            non_negative,
        });
        // The handle is one-based because `taffy` reserves the zero handle.
        CalcHandle::from_bits((self.exprs.len() as u64) << CALC_HANDLE_SHIFT)
    }

    /// Store a deferred [`CalcId`] expression and return its handle.
    pub(super) fn insert_math(&mut self, id: CalcId, non_negative: bool) -> CalcHandle {
        self.exprs.push(CalcExpr::Math { id, non_negative });
        CalcHandle::from_bits((self.exprs.len() as u64) << CALC_HANDLE_SHIFT)
    }

    pub(super) fn resolve(&self, handle: CalcHandle, basis: f32) -> f32 {
        let one_based = (handle.to_bits() >> CALC_HANDLE_SHIFT) as usize;
        let Some(expr) = one_based.checked_sub(1).and_then(|i| self.exprs.get(i)) else {
            return 0.0;
        };
        let (value, non_negative) = match *expr {
            CalcExpr::Linear {
                px,
                fraction,
                non_negative,
            } => (finite_or(basis * fraction + px, 0.0), non_negative),
            CalcExpr::Math { id, non_negative } => {
                (finite_or(eval_calc(id, basis), 0.0), non_negative)
            }
        };
        if non_negative { value.max(0.0) } else { value }
    }
}

/// What a layout node measures or represents in the document.
#[derive(Debug, Clone, Copy)]
pub(super) enum LayoutNodeCtx {
    /// A DOM slot.
    Slot(u32),
    /// An index into the bridge's list of flowing inline groups.
    InlineGroup(usize),
}

struct ArenaNode {
    style: Style,
    ctx: LayoutNodeCtx,
    children: Vec<NodeId>,
    hoisted: Vec<NodeId>,
    unrounded: Layout,
    rounded: Layout,
    cache: Cache,
    detailed: DetailedLayoutInfo,
}

/// Append-only arena of layout nodes. A node is created after its children.
#[derive(Default)]
pub(super) struct LayoutArena {
    nodes: Vec<ArenaNode>,
    pub(super) calc: CalcTable,
}

impl LayoutArena {
    /// Create a node owning `children` and return its identifier.
    pub(super) fn push(
        &mut self,
        style: Style,
        ctx: LayoutNodeCtx,
        children: Vec<NodeId>,
    ) -> NodeId {
        let id = NodeId::from(self.nodes.len());
        self.nodes.push(ArenaNode {
            style,
            ctx,
            children,
            hoisted: Vec::new(),
            unrounded: Layout::new(),
            rounded: Layout::new(),
            cache: Cache::new(),
            detailed: DetailedLayoutInfo::None,
        });
        id
    }

    /// Return what `id` represents in the document.
    pub(super) fn ctx(&self, id: NodeId) -> LayoutNodeCtx {
        self.node(id).ctx
    }

    /// Return the pixel-snapped layout of `id`.
    pub(super) fn layout(&self, id: NodeId) -> Layout {
        self.node(id).rounded
    }

    /// Return the children of `id` in document order.
    pub(super) fn children(&self, id: NodeId) -> &[NodeId] {
        &self.node(id).children
    }

    /// Return `true` when `id` is positioned against its containing block, not its parent.
    pub(super) fn is_out_of_flow(&self, id: NodeId) -> bool {
        self.node(id).style.position.is_out_of_flow()
    }

    /// Lay out the tree under `root`. `measure` returns `None` for nodes without text content.
    pub(super) fn compute<M>(&mut self, root: NodeId, available: Size<AvailableSpace>, measure: M)
    where
        M: FnMut(LayoutInput, LayoutNodeCtx) -> Option<LayoutOutput>,
    {
        let mut view = ArenaView {
            arena: self,
            measure,
        };
        compute_root_layout(&mut view, root, available);
        round_layout(&mut view, root);
    }

    // Identifiers come only from `push`, and the arena never removes a node.
    fn node(&self, id: NodeId) -> &ArenaNode {
        &self.nodes[usize::from(id)]
    }

    fn node_mut(&mut self, id: NodeId) -> &mut ArenaNode {
        &mut self.nodes[usize::from(id)]
    }
}

/// Borrow of a [`LayoutArena`] paired with the text measurement callback for one layout run.
struct ArenaView<'t, M> {
    arena: &'t mut LayoutArena,
    measure: M,
}

impl<M> ArenaView<'_, M>
where
    M: FnMut(LayoutInput, LayoutNodeCtx) -> Option<LayoutOutput>,
{
    fn compute_child(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        if inputs.run_mode == RunMode::PerformHiddenLayout {
            self.arena.node_mut(node_id).rounded = Layout::with_order(0);
            return compute_hidden_layout(self, node_id);
        }
        compute_cached_layout(self, node_id, inputs, |tree, node_id, inputs| {
            let node = tree.arena.node(node_id);
            let mut output = match (node.style.display, node.children.is_empty()) {
                (Display::None, _) => compute_hidden_layout(tree, node_id),
                (_, true) => tree.compute_leaf(node_id, inputs),
                (Display::Block, false) => compute_block_layout(tree, node_id, inputs, block_ctx),
                (Display::FlowRoot, false) => compute_block_layout(tree, node_id, inputs, None),
                (Display::Flex, false) => compute_flexbox_layout(tree, node_id, inputs),
                (Display::Grid, false) => compute_grid_layout(tree, node_id, inputs),
            };
            if inputs.run_mode == RunMode::PerformLayout {
                compute_oof_layout(tree, node_id, &mut output);
            }
            output
        })
    }

    fn compute_leaf(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        let ctx = self.arena.node(node_id).ctx;
        if let Some(measured) = (self.measure)(inputs, ctx) {
            return measured;
        }
        let calc = &self.arena.calc;
        compute_leaf_layout(
            inputs,
            &self.arena.node(node_id).style,
            |handle, basis| calc.resolve(handle, basis),
            |_, _| Size::ZERO,
        )
    }
}

impl<M> TraversePartialTree for ArenaView<'_, M> {
    type ChildIter<'a>
        = std::iter::Copied<std::slice::Iter<'a, NodeId>>
    where
        Self: 'a;

    fn child_ids(&self, parent: NodeId) -> Self::ChildIter<'_> {
        self.arena.children(parent).iter().copied()
    }

    fn child_count(&self, parent: NodeId) -> usize {
        self.arena.children(parent).len()
    }

    fn get_child_id(&self, parent: NodeId, index: usize) -> NodeId {
        self.arena.children(parent)[index]
    }
}

impl<M> TraverseTree for ArenaView<'_, M> {}

impl<M> LayoutPartialTree for ArenaView<'_, M>
where
    M: FnMut(LayoutInput, LayoutNodeCtx) -> Option<LayoutOutput>,
{
    type CoreContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type CustomIdent = <Style as CoreStyle>::CustomIdent;

    fn get_core_container_style(&self, node_id: NodeId) -> Self::CoreContainerStyle<'_> {
        &self.arena.node(node_id).style
    }

    fn resolve_calc_value(&self, handle: CalcHandle, basis: f32) -> f32 {
        self.arena.calc.resolve(handle, basis)
    }

    fn set_unrounded_layout(&mut self, node_id: NodeId, layout: &Layout) {
        self.arena.node_mut(node_id).unrounded = *layout;
    }

    fn compute_child_layout(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        self.compute_child(node_id, inputs, None)
    }
}

impl<M> LayoutContainingBlock for ArenaView<'_, M>
where
    M: FnMut(LayoutInput, LayoutNodeCtx) -> Option<LayoutOutput>,
{
    type OofItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_oof_item_style(&self, node_id: NodeId) -> Self::OofItemStyle<'_> {
        &self.arena.node(node_id).style
    }

    fn clear_hoisted_children(&mut self, node_id: NodeId) {
        self.arena.node_mut(node_id).hoisted.clear();
    }

    fn add_hoisted_children(&mut self, node_id: NodeId, hoisted: &[NodeId]) {
        self.arena
            .node_mut(node_id)
            .hoisted
            .extend_from_slice(hoisted);
    }

    fn get_detailed_layout_info(&self, node_id: NodeId) -> &DetailedLayoutInfo {
        &self.arena.node(node_id).detailed
    }
}

impl<M> CacheTree for ArenaView<'_, M> {
    fn cache_get(&self, node_id: NodeId, input: &LayoutInput) -> Option<LayoutOutput> {
        self.arena.node(node_id).cache.get(input)
    }

    fn cache_store(&mut self, node_id: NodeId, input: &LayoutInput, output: LayoutOutput) {
        self.arena.node_mut(node_id).cache.store(input, output);
    }

    fn cache_clear(&mut self, node_id: NodeId) {
        let _ = self.arena.node_mut(node_id).cache.clear();
    }
}

impl<M> LayoutBlockContainer for ArenaView<'_, M>
where
    M: FnMut(LayoutInput, LayoutNodeCtx) -> Option<LayoutOutput>,
{
    type BlockContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type BlockItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_block_container_style(&self, node_id: NodeId) -> Self::BlockContainerStyle<'_> {
        &self.arena.node(node_id).style
    }

    fn get_block_child_style(&self, node_id: NodeId) -> Self::BlockItemStyle<'_> {
        &self.arena.node(node_id).style
    }

    fn compute_block_child_layout(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        self.compute_child(node_id, inputs, block_ctx)
    }
}

impl<M> LayoutFlexboxContainer for ArenaView<'_, M>
where
    M: FnMut(LayoutInput, LayoutNodeCtx) -> Option<LayoutOutput>,
{
    type FlexboxContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type FlexboxItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, node_id: NodeId) -> Self::FlexboxContainerStyle<'_> {
        &self.arena.node(node_id).style
    }

    fn get_flexbox_child_style(&self, node_id: NodeId) -> Self::FlexboxItemStyle<'_> {
        &self.arena.node(node_id).style
    }
}

impl<M> LayoutGridContainer for ArenaView<'_, M>
where
    M: FnMut(LayoutInput, LayoutNodeCtx) -> Option<LayoutOutput>,
{
    type GridContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type GridItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_grid_container_style(&self, node_id: NodeId) -> Self::GridContainerStyle<'_> {
        &self.arena.node(node_id).style
    }

    fn get_grid_child_style(&self, node_id: NodeId) -> Self::GridItemStyle<'_> {
        &self.arena.node(node_id).style
    }

    fn set_detailed_grid_info(&mut self, node_id: NodeId, info: DetailedGridInfo) {
        self.arena.node_mut(node_id).detailed = DetailedLayoutInfo::Grid(Box::new(info));
    }
}

impl<M> RoundTree for ArenaView<'_, M> {
    fn get_unrounded_layout(&self, node_id: NodeId) -> Layout {
        self.arena.node(node_id).unrounded
    }

    fn set_final_layout(&mut self, node_id: NodeId, layout: &Layout) {
        self.arena.node_mut(node_id).rounded = *layout;
    }

    fn is_out_of_flow(&self, node_id: NodeId) -> bool {
        let style = &self.arena.node(node_id).style;
        style.position.is_out_of_flow() && style.display != Display::None
    }

    fn hoisted_child_count(&self, node_id: NodeId) -> usize {
        self.arena.node(node_id).hoisted.len()
    }

    fn get_hoisted_child_id(&self, node_id: NodeId, index: usize) -> NodeId {
        self.arena.node(node_id).hoisted[index]
    }
}
