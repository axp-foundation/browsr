//! Elements that scroll their content: how far they can scroll and where they stand.

use std::collections::HashMap;

use crate::css::{
    ComputedStyle, Display, Overflow, OverscrollBehavior, Position, StyleMap, WritingMode,
};
use crate::dom::SlabDom;
use crate::layout::entry::finite_or;
use crate::layout::tree::{LayoutBox, Rect, ScrollArea};
use crate::text_shaping::TextDirection;

use super::fc::{Fragment, PlacedChild};
use super::margin_collapse::{MarginCollapse, is_self_collapsing_frag};
use super::transform_shift::resolve_transform_translation;
use super::tree::{BoxTree, LayoutBoxNode};

/// How the page itself scrolls.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct PageOverflow {
    /// Element whose `overflow` counts for the viewport and not for its own box.
    pub(super) source: Option<u32>,
    pub(super) x: Overflow,
    pub(super) y: Overflow,
}

/// Find the element that gives its `overflow` to the viewport: `<html>`, else `<body>`.
pub(super) fn page_overflow(dom: &SlabDom, styles: &StyleMap) -> PageOverflow {
    let child = |parent: u32, tag: &str| {
        let children = &dom.get(parent)?.children;
        children.iter().copied().find(|&slot| {
            dom.get(slot)
                .and_then(|node| node.tag())
                .is_some_and(|t| t.eq_ignore_ascii_case(tag))
        })
    };
    let html = child(dom.document_slot(), "html");
    let body = html.and_then(|html| child(html, "body"));
    for slot in [html, body].into_iter().flatten() {
        if let Some(style) = styles.get(&slot)
            && (style.overflow_x != Overflow::Visible || style.overflow_y != Overflow::Visible)
        {
            return PageOverflow {
                source: Some(slot),
                x: style.overflow_x,
                y: style.overflow_y,
            };
        }
    }
    PageOverflow::default()
}

/// Return whether `overflow` lets scripts scroll the content.
fn is_scroller(overflow: Overflow) -> bool {
    matches!(
        overflow,
        Overflow::Hidden | Overflow::Scroll | Overflow::Auto
    )
}

/// Return whether `overflow` lets the user scroll the content.
fn user_scrolls(overflow: Overflow) -> bool {
    matches!(overflow, Overflow::Scroll | Overflow::Auto)
}

/// Outer edges of some content, relative to the border box of its scroller.
#[derive(Clone, Copy)]
struct Extent {
    left: f32,
    right: f32,
    bottom: f32,
}

impl Extent {
    fn add(&mut self, (on_x, on_y): (bool, bool), left: f32, right: f32, bottom: f32) {
        if on_x {
            self.left = self.left.min(finite_or(left, 0.0));
            self.right = self.right.max(finite_or(right, 0.0));
        }
        if on_y {
            self.bottom = self.bottom.max(finite_or(bottom, 0.0));
        }
    }
}

/// Measure the content of `placed` when its `style` makes it a scroller.
fn measure(
    tree: &BoxTree,
    placed: &PlacedChild,
    style: &ComputedStyle,
    styles: &StyleMap,
    wanted: (f32, f32),
    needs_limits: bool,
) -> Option<ScrollArea> {
    if !is_scroller(style.overflow_x) && !is_scroller(style.overflow_y) {
        return None;
    }
    let fragment = &placed.fragment;
    let [top, right, bottom, left] = style.border_sides.used_widths();
    let port = Rect {
        x: left,
        y: top,
        width: (fragment.width - left - right).max(0.0),
        height: (fragment.height - top - bottom).max(0.0),
    };
    let content = if needs_limits || wanted != (0.0, 0.0) {
        content_extent(tree, fragment, style, styles, port)
    } else {
        Extent {
            left: port.x,
            right: port.x + port.width,
            bottom: port.y + port.height,
        }
    };
    let axes = (is_scroller(style.overflow_x), is_scroller(style.overflow_y));
    let past = |edge: f32, scrolls| if scrolls { edge.max(0.0) } else { 0.0 };
    let past_left = past(port.x - content.left, axes.0);
    let past_right = past(content.right - port.x - port.width, axes.0);
    let past_bottom = past(content.bottom - port.y - port.height, axes.1);
    let starts_right = style.direction == Some(TextDirection::Rtl)
        || matches!(
            style.writing_mode,
            WritingMode::VerticalRl | WritingMode::SidewaysRl
        );
    let (min_x, max_x) = if starts_right {
        (-(past_left + past_right), 0.0)
    } else {
        (0.0, past_right)
    };
    Some(ScrollArea {
        offset: (
            wanted.0.clamp(min_x, max_x),
            wanted.1.clamp(0.0, past_bottom),
        ),
        min_x,
        max: (max_x, past_bottom),
        port,
        axes,
        content: (port.width - min_x + max_x, port.height + past_bottom),
        user: (
            user_scrolls(style.overflow_x),
            user_scrolls(style.overflow_y),
        ),
        chains: (
            style.overscroll_behavior.x == OverscrollBehavior::Auto,
            style.overscroll_behavior.y == OverscrollBehavior::Auto,
        ),
    })
}

fn add_text(extent: &mut Extent, axes: (bool, bool), fragment: &Fragment, x: f32, y: f32) {
    for run in &fragment.inline_runs {
        let left = x + run.x;
        extent.add(axes, left, left + run.width, y + run.y + run.height);
    }
    for part in &fragment.inline_fragments {
        let left = x + part.rect.x;
        let bottom = y + part.rect.y + part.rect.height;
        extent.add(axes, left, left + part.rect.width, bottom);
    }
}

/// Return the edges of all content in `fragment`. A nested scroller counts as its own box only.
fn content_extent(
    tree: &BoxTree,
    fragment: &Fragment,
    style: &ComputedStyle,
    styles: &StyleMap,
    port: Rect,
) -> Extent {
    let default_style = ComputedStyle::default();
    let both = (true, true);
    let mut extent = Extent {
        left: port.x,
        right: port.x,
        bottom: port.y,
    };
    add_text(&mut extent, both, fragment, 0.0, 0.0);
    let style_of = |child: &PlacedChild| {
        tree.get(child.box_id).map_or(&default_style, |node| {
            tree.node_style(node, styles, &default_style)
        })
    };
    let is_in_flow =
        |style: &ComputedStyle| !matches!(style.position, Position::Absolute | Position::Fixed);
    // Flex items and grid items keep their own margins.
    let is_block_flow = !matches!(style.display, Display::Flex | Display::Grid);
    let mut edge = port.y + style.padding.top.max(0.0);
    let mut below = MarginCollapse::default();
    for child in &fragment.children {
        let child_style = style_of(child);
        if is_in_flow(child_style) {
            let part = &child.fragment;
            let margin = child_style.margin;
            let right = child.x + part.width + margin.right.max(0.0);
            let below = if is_block_flow && is_self_collapsing_frag(part) {
                // The margins of an empty block join the margin that is there already.
                below.push(margin.top);
                below.push(part.margin_collapsed_top);
                below.push(margin.bottom);
                below.push(part.margin_collapsed_bottom);
                edge + below.resolve()
            } else {
                below = MarginCollapse::from_margin(margin.bottom);
                below.push(part.margin_collapsed_bottom);
                edge = child.y + part.height;
                edge + below.resolve().max(0.0)
            };
            extent.add(both, child.x, right, below);
        }
    }
    // The padding after the content scrolls too.
    if extent.right > port.x {
        extent.right += style.padding.right.max(0.0);
    }
    if extent.bottom > port.y {
        extent.bottom += style.padding.bottom.max(0.0);
    }
    let mut stack: Vec<(&PlacedChild, f32, f32, (bool, bool))> = fragment
        .children
        .iter()
        .map(|child| (child, 0.0, 0.0, both))
        .collect();
    while let Some((child, x, y, axes)) = stack.pop() {
        let style = style_of(child);
        if style.position == Position::Fixed {
            continue;
        }
        let part = &child.fragment;
        let (tx, ty) = resolve_transform_translation(style, part.width, part.height);
        let (x, y) = (x + child.x + tx, y + child.y + ty);
        extent.add(axes, x, x + part.width, y + part.height);
        let axes = (
            axes.0 && style.overflow_x == Overflow::Visible,
            axes.1 && style.overflow_y == Overflow::Visible,
        );
        if axes == (false, false) {
            continue;
        }
        add_text(&mut extent, axes, part, x, y);
        stack.extend(part.children.iter().map(|child| (child, x, y, axes)));
    }
    extent
}

/// Areas of a document by slot, and how far its boxes reach.
#[derive(Default)]
pub(super) struct ScrollWalk {
    pub(super) page: PageOverflow,
    pub(super) areas: HashMap<u32, ScrollArea>,
    /// Height with all content of the boxes whose content is higher than the box.
    pub(super) overflow_heights: crate::opentype_cache::FxHashMap<u32, f32>,
    reach: (f32, f32),
}

impl ScrollWalk {
    pub(super) fn new(page: PageOverflow) -> Self {
        Self {
            page,
            ..Self::default()
        }
    }

    /// Remember the height of the content of `slot` when it is higher than the box.
    pub(super) fn note_overflow(&mut self, slot: Option<u32>, fragment: &Fragment) {
        if let Some(slot) = slot
            && fragment.overflow_height > fragment.height
        {
            self.overflow_heights.insert(slot, fragment.overflow_height);
        }
    }

    /// Measure the element of `node` when it scrolls its content.
    pub(super) fn measure(
        &self,
        tree: &BoxTree,
        placed: &PlacedChild,
        node: &LayoutBoxNode,
        style: &ComputedStyle,
        styles: &StyleMap,
        dom: &SlabDom,
    ) -> Option<(u32, ScrollArea)> {
        self.measure_for(tree, placed, node, style, styles, dom, true)
    }

    /// Like [`Self::measure`]. Without `needs_limits` the limits are right only for a scrolled
    /// element, which saves a walk over the content.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn measure_for(
        &self,
        tree: &BoxTree,
        placed: &PlacedChild,
        node: &LayoutBoxNode,
        style: &ComputedStyle,
        styles: &StyleMap,
        dom: &SlabDom,
        needs_limits: bool,
    ) -> Option<(u32, ScrollArea)> {
        let slot = node.dom_slot?;
        if node.pseudo.is_some() || self.page.source == Some(slot) {
            return None;
        }
        let wanted = dom.element_scroll(slot);
        let area = measure(tree, placed, style, styles, wanted, needs_limits)?;
        Some((slot, area))
    }

    /// Record `area` with its border box at `(x, y)`. Return the place and size of the box for its
    /// children, with all that it scrolls, and the visible part of the area that scrolls them.
    pub(super) fn enter(
        &mut self,
        area: Option<(u32, ScrollArea)>,
        (x, y): (f32, f32),
        (width, height): (f32, f32),
        port: Rect,
    ) -> (Rect, Rect) {
        let Some((slot, area)) = area else {
            let own = Rect {
                x,
                y,
                width,
                height,
            };
            return (own, port);
        };
        self.areas.insert(slot, area);
        let whole = Rect {
            x: x - area.offset.0,
            y: y - area.offset.1,
            width: width + area.max.0,
            height: height + area.max.1,
        };
        // An axis that never scrolls leaves the area outside in charge.
        let (own_x, own_y) = area.axes;
        let port = Rect {
            x: if own_x { x + area.port.x } else { port.x },
            y: if own_y { y + area.port.y } else { port.y },
            width: if own_x { area.port.width } else { port.width },
            height: if own_y { area.port.height } else { port.height },
        };
        (whole, port)
    }

    /// Count the visible parts of `boxes` for how far the page scrolls.
    pub(super) fn reach_boxes(&mut self, boxes: &[LayoutBox]) {
        for b in boxes {
            self.reach_to(b.bounds, b.clip_rect);
        }
    }

    fn reach_to(&mut self, bounds: Rect, clip: Option<Rect>) {
        let (mut right, mut bottom) = (bounds.x + bounds.width, bounds.y + bounds.height);
        if let Some(clip) = clip {
            if clip.width <= 0.0 || clip.height <= 0.0 {
                return;
            }
            right = right.min(clip.x + clip.width);
            bottom = bottom.min(clip.y + clip.height);
        }
        self.reach.0 = self.reach.0.max(finite_or(right, 0.0));
        self.reach.1 = self.reach.1.max(finite_or(bottom, 0.0));
    }

    pub(super) fn reach(&self) -> (f32, f32) {
        self.reach
    }

    /// Return the axes on which the user can scroll the page.
    pub(super) fn page_user_axes(&self) -> (bool, bool) {
        let scrolls = |overflow| !matches!(overflow, Overflow::Hidden | Overflow::Clip);
        (scrolls(self.page.x), scrolls(self.page.y))
    }
}
