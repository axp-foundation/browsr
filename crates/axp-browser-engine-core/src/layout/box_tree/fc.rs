//! Common formatting-context interface, float exclusion space, and `LayoutTree` bridge.

pub(super) use super::fc_emit::has_dom_ancestor_inert_or_disabled;
use super::fc_emit::{build_layout_box, resolve_frame_flags};
use super::tree::{BoxId, BoxTree};
use crate::css::{ClearMode, ComputedStyle, StyleMap, Visibility};
use crate::dom::SlabDom;
use crate::layout::tree::{
    HitLayer, InlineElementFragment, InlineRun, LayoutBox, LayoutTree, Rect, Viewport,
};
use std::sync::Arc;

/// Available space along one axis supplied to a formatting context.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AvailableSize {
    /// Fixed available space in CSS pixels.
    Definite(f32),
    /// Shrink to minimum content contribution.
    MinContent,
    /// Grow to maximum content contribution.
    MaxContent,
    /// Unconstrained space.
    Indefinite,
}

impl AvailableSize {
    /// Return the definite size in CSS pixels, if any.
    #[must_use]
    pub const fn to_definite(self) -> Option<f32> {
        match self {
            Self::Definite(px) => Some(px),
            Self::MinContent | Self::MaxContent | Self::Indefinite => None,
        }
    }

    /// Return the definite size or `fallback`.
    #[must_use]
    pub const fn unwrap_or(self, fallback: f32) -> f32 {
        match self {
            Self::Definite(px) => px,
            Self::MinContent | Self::MaxContent | Self::Indefinite => fallback,
        }
    }
}

/// Intrinsic or normal sizing mode for a formatting-context layout pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SizingMode {
    /// Normal layout pass.
    #[default]
    Normal,
    /// Compute minimum intrinsic content size.
    MinContent,
    /// Compute maximum intrinsic content size.
    MaxContent,
    /// Compute shrink-to-fit content size clamped to available space.
    FitContent,
}

/// Input constraints passed to every formatting context.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConstraintSpace {
    /// Available inline width.
    pub available_width: AvailableSize,
    /// Available block height.
    pub available_height: AvailableSize,
    /// Percentage base for inline-axis lengths (`width`, `padding`, `margin`).
    pub pct_base_width: Option<f32>,
    /// Percentage base for block-axis lengths (`height`).
    pub pct_base_height: Option<f32>,
    /// Sizing mode (`Normal`, `MinContent`, `MaxContent`, `FitContent`).
    pub sizing_mode: SizingMode,
    /// Document viewport dimensions and scroll offset.
    pub viewport: Viewport,
}

impl ConstraintSpace {
    /// Build a normal-mode constraint space from definite viewport dimensions.
    #[must_use]
    pub const fn from_viewport(viewport: Viewport) -> Self {
        Self {
            available_width: AvailableSize::Definite(viewport.width),
            available_height: AvailableSize::Definite(viewport.height),
            pct_base_width: Some(viewport.width),
            pct_base_height: Some(viewport.height),
            sizing_mode: SizingMode::Normal,
            viewport,
        }
    }

    /// Derive a child constraint space with definite width and optional percentage base height.
    #[must_use]
    pub const fn for_child(&self, width: f32, height: Option<f32>) -> Self {
        Self {
            available_width: AvailableSize::Definite(width),
            available_height: AvailableSize::Indefinite,
            pct_base_width: Some(width),
            pct_base_height: height,
            sizing_mode: SizingMode::Normal,
            viewport: self.viewport,
        }
    }
}

/// Placed child fragment relative to its parent's border box.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedChild {
    /// Box id in the [`BoxTree`].
    pub box_id: BoxId,
    /// Horizontal offset relative to parent border-box left edge.
    pub x: f32,
    /// Vertical offset relative to parent border-box top edge.
    pub y: f32,
    /// Laid-out child fragment shared via `Arc` so ancestor cache copies stay `O(direct children)`.
    pub fragment: Arc<Fragment>,
}

/// Output geometry produced by any formatting context.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fragment {
    /// Border-box width in CSS pixels.
    pub width: f32,
    /// Border-box height in CSS pixels.
    pub height: f32,
    /// First baseline offset from border-box top edge, if any.
    pub baseline: Option<f32>,
    /// Last baseline offset from border-box top edge (left edge in vertical modes), if any.
    pub last_baseline: Option<f32>,
    /// Maximum horizontal overflow extent relative to border-box left edge.
    pub overflow_width: f32,
    /// Maximum vertical overflow extent relative to border-box top edge.
    pub overflow_height: f32,
    /// Collapsed top margin propagated out of this fragment.
    pub margin_collapsed_top: f32,
    /// Collapsed bottom margin propagated out of this fragment.
    pub margin_collapsed_bottom: f32,
    /// Positioned inline text runs owned directly by this fragment.
    pub inline_runs: Vec<InlineRun>,
    /// Per-line rectangles for inline elements laid out inside this fragment.
    pub inline_fragments: Vec<InlineElementFragment>,
    /// Placed child fragments.
    pub children: Vec<PlacedChild>,
}

/// Physical side of an active float.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FloatSide {
    /// Float anchored to the left edge.
    Left,
    /// Float anchored to the right edge.
    Right,
}

/// Exclusion rectangle stored in [`FloatSpace`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloatRect {
    /// Left coordinate in BFC content space.
    pub x: f32,
    /// Top coordinate in BFC content space.
    pub y: f32,
    /// Margin-box width in CSS pixels.
    pub width: f32,
    /// Margin-box height in CSS pixels.
    pub height: f32,
    /// Physical float side.
    pub side: FloatSide,
}

impl FloatRect {
    /// Bottom edge coordinate (`y + height`).
    #[must_use]
    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    /// Right edge coordinate (`x + width`).
    #[must_use]
    pub fn right(&self) -> f32 {
        self.x + self.width
    }
}

/// Active left/right float exclusion list for a Block Formatting Context.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FloatSpace {
    floats: Vec<FloatRect>,
    last_float_top: f32,
    origin_x: f32,
    origin_y: f32,
}

impl FloatSpace {
    /// Create an empty float exclusion list.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Shift the active local coordinate origin by `(dx, dy)` and return the previous origin.
    #[must_use]
    pub fn push_origin(&mut self, dx: f32, dy: f32) -> (f32, f32) {
        let prev = (self.origin_x, self.origin_y);
        self.origin_x += dx;
        self.origin_y += dy;
        prev
    }

    /// Restore a coordinate origin previously returned by [`Self::push_origin`].
    pub fn pop_origin(&mut self, prev: (f32, f32)) {
        (self.origin_x, self.origin_y) = prev;
    }

    /// Return `true` when no floats are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.floats.is_empty()
    }

    /// Record a placed float rectangle in the active local coordinate space.
    pub fn push(&mut self, rect: FloatRect) {
        let bfc_rect = FloatRect {
            x: rect.x + self.origin_x,
            y: rect.y + self.origin_y,
            ..rect
        };
        if self.floats.is_empty() {
            self.last_float_top = bfc_rect.y;
        } else {
            self.last_float_top = self.last_float_top.max(bfc_rect.y);
        }
        self.floats.push(bfc_rect);
    }

    /// Return the top coordinate of the lowest previously placed float in local space (CSS 2.1 §9.5.1 rule 5).
    #[must_use]
    pub fn last_float_top(&self) -> f32 {
        if self.floats.is_empty() {
            0.0
        } else {
            self.last_float_top - self.origin_y
        }
    }

    /// Return all recorded float rectangles in BFC space.
    #[must_use]
    pub fn floats(&self) -> &[FloatRect] {
        &self.floats
    }

    /// Advance local `y` below active floats matching `clear`.
    #[must_use]
    pub fn clear_y(&self, clear: ClearMode, y: f32, is_rtl: bool) -> f32 {
        let (clr_left, clr_right) = clear.resolve_physical(is_rtl);
        if !clr_left && !clr_right {
            return y;
        }
        let bfc_y = y + self.origin_y;
        bfc_y.max(self.max_bottom(clr_left, clr_right)) - self.origin_y
    }

    /// Return the lowest bottom edge among floats matching `left` / `right` in BFC space.
    #[must_use]
    pub fn max_bottom(&self, left: bool, right: bool) -> f32 {
        let mut bottom = 0.0f32;
        for f in &self.floats {
            let matches =
                (left && f.side == FloatSide::Left) || (right && f.side == FloatSide::Right);
            if matches && f.bottom() > bottom {
                bottom = f.bottom();
            }
        }
        bottom
    }

    /// Return the lowest bottom edge among all active floats in BFC space.
    #[must_use]
    pub fn max_any_bottom(&self) -> f32 {
        self.max_bottom(true, true)
    }

    /// Return `(left_edge, right_edge)` available inside `[0.0, container_w]` for local band `[y, y + height)`.
    #[must_use]
    pub fn band_edges(&self, y: f32, height: f32, container_w: f32) -> (f32, f32) {
        let bfc_y = y + self.origin_y;
        let band_bottom = bfc_y + height.max(0.001);
        let mut left = 0.0f32;
        let mut right = container_w.max(0.0);
        for f in &self.floats {
            if f.y < band_bottom && f.bottom() > bfc_y {
                match f.side {
                    FloatSide::Left => left = left.max(f.right() - self.origin_x),
                    FloatSide::Right => right = right.min(f.x - self.origin_x),
                }
            }
        }
        (left, right.max(left))
    }

    /// Find the highest local `(x, y)` position `>= start_y` where a float of `(w, h)` fits inside `container_w`.
    #[must_use]
    pub fn place_float(
        &self,
        side: FloatSide,
        start_y: f32,
        w: f32,
        h: f32,
        container_w: f32,
    ) -> (f32, f32) {
        let mut y = start_y;
        let max_iters = self.floats.len().saturating_add(1);
        for _ in 0..max_iters {
            let (left, right) = self.band_edges(y, h, container_w);
            if right - left + 0.01 >= w || (left <= 0.0 && right >= container_w) {
                let x = match side {
                    FloatSide::Left => left,
                    FloatSide::Right => (right - w).max(left),
                };
                return (x, y);
            }
            let bfc_y = y + self.origin_y;
            let next_bfc_y = self
                .floats
                .iter()
                .filter(|f| f.bottom() > bfc_y)
                .map(FloatRect::bottom)
                .fold(f32::INFINITY, f32::min);
            if !next_bfc_y.is_finite() || next_bfc_y <= bfc_y {
                break;
            }
            y = next_bfc_y - self.origin_y;
        }
        let x = match side {
            FloatSide::Left => 0.0,
            FloatSide::Right => (container_w - w).max(0.0),
        };
        (x, y)
    }
}

struct WalkFrame<'a> {
    placed: &'a PlacedChild,
    parent_x: f32,
    parent_y: f32,
    parent_h: f32,
    parent_slot: Option<u32>,
    offset_parent: Option<u32>,
    clip: Option<Rect>,
    layer: HitLayer,
    z_index: i32,
    inert: bool,
    sensitive: bool,
    hidden_by_details: bool,
    sc_id: usize,
    is_root: bool,
}

/// Convert a laid-out [`Fragment`] tree into the existing paint-ordered [`LayoutTree`].
///
/// Uses an explicit stack so deeply nested documents never overflow the call stack.
#[must_use]
pub fn fragment_to_layout_tree(
    tree: &BoxTree,
    root: &PlacedChild,
    dom: &SlabDom,
    styles: &StyleMap,
    viewport: Viewport,
) -> LayoutTree {
    let mut boxes = Vec::with_capacity(tree.len());
    let mut metas = Vec::with_capacity(tree.len());
    let dom_ranks = super::stacking::compute_dom_ranks(dom);
    let mut contexts = vec![super::stacking::StackingContext {
        parent: None,
        layer: HitLayer::Normal,
        z_index: 0,
        dom_rank: 0,
        walk_seq: 0,
        entries: Vec::new(),
        neg_children: Vec::new(),
        zero_children: Vec::new(),
        pos_children: Vec::new(),
    }];
    let mut tree_inline_frags = std::collections::HashMap::new();
    let mut scroll_oh = crate::opentype_cache::FxHashMap::default();
    let mut paint_order = 0u32;
    let mut stack = vec![WalkFrame { placed: root, parent_x: 0.0, parent_y: 0.0, parent_h: viewport.height, parent_slot: None, offset_parent: None, clip: None, layer: HitLayer::Normal, z_index: 0, inert: false, sensitive: false, hidden_by_details: false, sc_id: 0, is_root: true }];
    while let Some(frame) = stack.pop() {
        process_walk_frame(
            frame,
            tree,
            dom,
            styles,
            viewport,
            &dom_ranks,
            &mut paint_order,
            &mut boxes,
            &mut metas,
            &mut contexts,
            &mut tree_inline_frags,
            &mut scroll_oh,
            &mut stack,
        );
    }
    super::stacking::sort_boxes_by_stacking_order(&mut boxes, &metas, contexts);
    LayoutTree::new(viewport, boxes, dom.slot_capacity())
        .with_inline_fragments(tree_inline_frags)
        .with_scroll_overflow_heights(scroll_oh)
        .with_used_end_margins(styles)
}

#[allow(clippy::too_many_arguments)]
fn emit_node_and_svg(
    tree: &BoxTree,
    frame: &WalkFrame<'_>,
    node: &super::tree::LayoutBoxNode,
    node_style: &ComputedStyle,
    dom: &SlabDom,
    styles: &StyleMap,
    default_style: &ComputedStyle,
    abs_pos: (f32, f32),
    own_clip: Option<Rect>,
    child_clip: Option<Rect>,
    next_offset_parent: Option<u32>,
    flags: (HitLayer, i32, bool, bool),
    paint_order: &mut u32,
    boxes: &mut Vec<LayoutBox>,
) -> Option<u32> {
    let mut my_slot = frame.parent_slot;
    if let Some(slot_idx) = node.dom_slot
        && let Some(lb) = build_layout_box(
            node,
            slot_idx,
            Some(node_style),
            &frame.placed.fragment,
            abs_pos.0,
            abs_pos.1,
            frame.parent_slot,
            frame.offset_parent,
            own_clip,
            *paint_order,
            flags.0,
            flags.1,
            flags.2,
            flags.3,
        )
    {
        *paint_order = paint_order.saturating_add(1);
        boxes.push(lb);
        if node.pseudo.is_none() {
            my_slot = Some(slot_idx);
        }
        super::fc_emit::emit_svg_children_if_needed(
            tree,
            frame.placed,
            dom,
            styles,
            default_style,
            slot_idx,
            abs_pos,
            next_offset_parent,
            child_clip,
            flags,
            paint_order,
            boxes,
        );
    }
    my_slot
}

#[allow(clippy::too_many_arguments)]
fn process_walk_frame<'a>(
    frame: WalkFrame<'a>,
    tree: &BoxTree,
    dom: &SlabDom,
    styles: &StyleMap,
    viewport: Viewport,
    dom_ranks: &[u32],
    paint_order: &mut u32,
    boxes: &mut Vec<LayoutBox>,
    metas: &mut Vec<super::stacking::BoxPaintMeta>,
    contexts: &mut Vec<super::stacking::StackingContext>,
    tree_inline_frags: &mut std::collections::HashMap<u32, Vec<Rect>>,
    scroll_oh: &mut crate::opentype_cache::FxHashMap<u32, f32>,
    stack: &mut Vec<WalkFrame<'a>>,
) {
    let placed = frame.placed;
    let Some(node) = tree.get(placed.box_id) else {
        return;
    };
    if let Some(s) = node.dom_slot
        && placed.fragment.overflow_height > placed.fragment.height
    {
        scroll_oh.insert(s, placed.fragment.overflow_height);
    }
    let default_style = ComputedStyle::default();
    let node_style = tree.node_style(node, styles, &default_style);
    let (abs_x, abs_y, own_clip, child_clip, next_offset_parent) =
        super::fc_emit::resolve_frame_position(
            frame.placed.x,
            frame.placed.y,
            frame.parent_x,
            frame.parent_y,
            frame.parent_h,
            frame.parent_slot,
            frame.offset_parent,
            frame.clip,
            dom,
            node.dom_slot,
            node_style,
            &placed.fragment,
            styles,
            viewport,
        );
    let flags @ (node_layer, node_z, node_inert, node_sensitive) = resolve_frame_flags(
        frame.layer,
        frame.z_index,
        frame.inert,
        frame.sensitive,
        node.dom_slot,
        node_style,
        dom,
    );
    let (node_sc_id, own_bucket) = super::stacking::enter_node_stacking_context(
        contexts,
        frame.sc_id,
        node_layer,
        frame.is_root,
        node_layer == HitLayer::TopLayer && frame.layer != HitLayer::TopLayer,
        node.dom_slot,
        dom_ranks,
        node_style,
        node.kind == super::tree::BoxKind::Inline,
        *paint_order,
    );
    let (boxes_start, my_slot) = emit_frame_boxes(
        tree,
        &frame,
        node,
        node_style,
        dom,
        styles,
        &default_style,
        (abs_x, abs_y),
        (own_clip, child_clip),
        next_offset_parent,
        flags,
        dom_ranks,
        (node_sc_id, own_bucket),
        paint_order,
        boxes,
        metas,
        tree_inline_frags,
    );
    push_child_walk_frames(
        tree,
        placed,
        abs_x,
        abs_y,
        my_slot,
        next_offset_parent,
        child_clip,
        node_layer,
        node_z,
        node_inert,
        node_sensitive,
        frame.hidden_by_details,
        node_sc_id,
        stack,
    );
    let _ = boxes_start;
}

#[allow(clippy::too_many_arguments)]
fn emit_frame_boxes(
    tree: &BoxTree,
    frame: &WalkFrame<'_>,
    node: &super::tree::LayoutBoxNode,
    node_style: &ComputedStyle,
    dom: &SlabDom,
    styles: &StyleMap,
    default_style: &ComputedStyle,
    abs_pos: (f32, f32),
    clips: (Option<Rect>, Option<Rect>),
    next_offset_parent: Option<u32>,
    flags: (HitLayer, i32, bool, bool),
    dom_ranks: &[u32],
    sc_info: (usize, super::stacking::PaintBucket),
    paint_order: &mut u32,
    boxes: &mut Vec<LayoutBox>,
    metas: &mut Vec<super::stacking::BoxPaintMeta>,
    tree_inline_frags: &mut std::collections::HashMap<u32, Vec<Rect>>,
) -> (usize, Option<u32>) {
    let boxes_start = boxes.len();
    let my_slot = emit_node_and_svg(
        tree,
        frame,
        node,
        node_style,
        dom,
        styles,
        default_style,
        abs_pos,
        clips.0,
        clips.1,
        next_offset_parent,
        flags,
        paint_order,
        boxes,
    );
    let after_node = boxes.len();
    super::fc_emit::emit_inline_layer(
        &frame.placed.fragment,
        node.dom_slot.is_none(),
        dom,
        styles,
        default_style,
        abs_pos,
        my_slot,
        next_offset_parent,
        clips.1,
        flags,
        paint_order,
        boxes,
        tree_inline_frags,
    );
    super::stacking::record_paint_metas(
        boxes,
        boxes_start,
        after_node,
        dom_ranks,
        sc_info.0,
        sc_info.1,
        metas,
    );
    if frame.hidden_by_details {
        boxes[boxes_start..]
            .iter_mut()
            .for_each(|b| b.visible = false);
    }
    (boxes_start, my_slot)
}

#[allow(clippy::too_many_arguments)]
fn push_child_walk_frames<'a>(
    tree: &BoxTree,
    placed: &'a PlacedChild,
    abs_x: f32,
    abs_y: f32,
    my_slot: Option<u32>,
    next_offset_parent: Option<u32>,
    child_clip: Option<Rect>,
    node_layer: HitLayer,
    node_z: i32,
    node_inert: bool,
    node_sensitive: bool,
    parent_hidden_by_details: bool,
    node_sc_id: usize,
    stack: &mut Vec<WalkFrame<'a>>,
) {
    let (is_closed, first_summary) = super::fc_emit::closed_details_first_summary(
        tree,
        placed.box_id,
        &placed.fragment.children,
    );
    for child in placed.fragment.children.iter().rev() {
        let hidden_by_details =
            parent_hidden_by_details || (is_closed && Some(child.box_id) != first_summary);
        stack.push(WalkFrame {
            placed: child,
            parent_x: abs_x,
            parent_y: abs_y,
            parent_h: placed.fragment.height,
            parent_slot: my_slot,
            offset_parent: next_offset_parent,
            clip: child_clip,
            layer: node_layer,
            z_index: node_z,
            inert: node_inert,
            sensitive: node_sensitive,
            hidden_by_details,
            sc_id: node_sc_id,
            is_root: false,
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_inline_run_boxes(
    runs: &[InlineRun],
    inline_owned: &std::collections::HashSet<u32>,
    attach_runs_to_text: bool,
    dom: &SlabDom,
    styles: &StyleMap,
    default_style: &ComputedStyle,
    abs_x: f32,
    abs_y: f32,
    my_slot: Option<u32>,
    next_offset_parent: Option<u32>,
    child_clip: Option<Rect>,
    node_layer: HitLayer,
    node_z: i32,
    node_inert: bool,
    node_sensitive: bool,
    paint_order: &mut u32,
    boxes: &mut Vec<LayoutBox>,
) {
    for run in runs {
        let Some(tslot) = dom.get(run.slot_index) else {
            continue;
        };
        if !matches!(tslot.kind, crate::dom::NodeKind::Text(_)) {
            continue;
        }
        let tstyle = styles
            .get(&run.slot_index)
            .or_else(|| {
                (tslot.parent != crate::dom::NO_NODE)
                    .then(|| styles.get(&tslot.parent))
                    .flatten()
            })
            .unwrap_or(default_style);
        let run_bounds = Rect {
            x: abs_x + run.x,
            y: abs_y + run.y,
            width: run.width,
            height: run.height,
        };
        let run_inert = node_inert || has_dom_ancestor_inert_or_disabled(dom, run.slot_index);
        let run_sensitive = node_sensitive || tstyle.webkit_text_security;
        let mut text_parent_slot = my_slot;
        if tslot.parent != crate::dom::NO_NODE
            && Some(tslot.parent) != my_slot
            && let Some(pslot) = dom.get(tslot.parent)
            && matches!(pslot.kind, crate::dom::NodeKind::Element { .. })
            && !super::build::is_display_contents(styles.get(&tslot.parent))
        {
            if !inline_owned.contains(&tslot.parent) {
                let pstyle = styles.get(&tslot.parent).unwrap_or(default_style);
                super::fc_emit::push_inline_run_parent_box(
                    boxes,
                    paint_order,
                    tslot.parent,
                    pslot.generation,
                    my_slot,
                    next_offset_parent,
                    run_bounds,
                    child_clip,
                    node_layer,
                    node_z,
                    pstyle,
                    run_inert,
                    run_sensitive,
                );
            }
            text_parent_slot = Some(tslot.parent);
        }
        let effects = attach_runs_to_text.then(|| {
            let mut local_run = run.clone();
            local_run.x = 0.0;
            local_run.y = 0.0;
            Box::new(crate::layout::tree::BoxPaintEffects {
                inline_runs: vec![local_run],
                ..Default::default()
            })
        });
        boxes.push(LayoutBox {
            slot_index: run.slot_index,
            slot_generation: tslot.generation,
            parent_slot: text_parent_slot,
            offset_parent_slot: next_offset_parent,
            bounds: run_bounds,
            clip_rect: child_clip,
            layer: node_layer,
            z_index: node_z,
            paint_order: *paint_order,
            visible: tstyle.visibility == Visibility::Visible,
            pointer_events_none: tstyle.pointer_events_none,
            is_text: true,
            is_pseudo: false,
            inert_or_disabled: run_inert,
            is_sensitive: run_sensitive,
            is_sticky: false,
            is_fixed: false,
            background: None,
            color: run.color.or(tstyle.color),
            border_color: None,
            border_width: 0.0,
            border_radius: 0.0,
            font_size: run.font_size,
            opacity: run.opacity,
            effects,
        });
        *paint_order = paint_order.saturating_add(1);
    }
}
