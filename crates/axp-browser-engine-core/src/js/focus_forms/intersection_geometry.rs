//! Which part of an element shows in its `IntersectionObserver` root.

use ecmar::{EcmaResult, Vm};

use crate::css::Overflow;
use crate::js::doc_layout_cache::compute_client_layout;
use crate::js::dom_bridge::with_bridge;
use crate::js::element::ElementHandle;
use crate::js::iframe::with_doc_dom;

/// Most frames around an element that its visible part is cut to.
const MAX_FRAME_DEPTH: usize = 16;

/// Edges of a rectangle in CSS pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Edges {
    pub(super) left: f32,
    pub(super) top: f32,
    pub(super) right: f32,
    pub(super) bottom: f32,
}

impl Edges {
    pub(super) fn width(self) -> f32 {
        self.right - self.left
    }

    pub(super) fn height(self) -> f32 {
        self.bottom - self.top
    }

    fn moved(self, dx: f32, dy: f32) -> Self {
        Self {
            left: self.left + dx,
            top: self.top + dy,
            right: self.right + dx,
            bottom: self.bottom + dy,
        }
    }

    /// Return the shared part. Rectangles that only touch share an empty part.
    fn shared_with(self, other: Self) -> Option<Self> {
        let shared = Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        (shared.left <= shared.right && shared.top <= shared.bottom).then_some(shared)
    }
}

/// One edge of `rootMargin`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Margin {
    Px(f32),
    Percent(f32),
}

impl Margin {
    fn of(self, size: f32) -> f32 {
        match self {
            Self::Px(px) => px,
            Self::Percent(percent) => size * percent / 100.0,
        }
    }
}

impl std::fmt::Display for Margin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Px(px) => write!(f, "{px}px"),
            Self::Percent(percent) => write!(f, "{percent}%"),
        }
    }
}

/// Parse `rootMargin` into its top, right, bottom, and left edges.
pub(super) fn parse_margins(text: &str) -> Option<[Margin; 4]> {
    let mut edges = Vec::with_capacity(4);
    for part in text.split_whitespace() {
        let lower = part.to_ascii_lowercase();
        let number = |digits: &str| digits.parse::<f32>().ok().filter(|n| n.is_finite());
        let edge = if let Some(digits) = lower.strip_suffix("px") {
            Margin::Px(number(digits)?)
        } else if let Some(digits) = lower.strip_suffix('%') {
            Margin::Percent(number(digits)?)
        } else {
            // Only a zero has no unit.
            Margin::Px(number(&lower).filter(|n| *n == 0.0)?)
        };
        edges.push(edge);
    }
    match edges[..] {
        [] => Some([Margin::Px(0.0); 4]),
        [all] => Some([all; 4]),
        [y, x] => Some([y, x, y, x]),
        [top, x, bottom] => Some([top, x, bottom, x]),
        [top, right, bottom, left] => Some([top, right, bottom, left]),
        _ => None,
    }
}

/// What an observer compares its targets with.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Root {
    /// The viewport of the page, through all frames around the target.
    Page,
    /// The viewport of one document.
    Document(Option<u32>),
    /// One element that holds the target.
    Element(ElementHandle),
}

/// Position of a target and its visible part, in the viewport of its document.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Sight {
    pub(super) target: Edges,
    pub(super) visible: Option<Edges>,
    pub(super) root: Edges,
}

impl Sight {
    /// Return the visible share of the target, from 0 to 1.
    pub(super) fn ratio(&self) -> f64 {
        let Some(visible) = self.visible else {
            return 0.0;
        };
        let area = f64::from(self.target.width()) * f64::from(self.target.height());
        if area <= 0.0 {
            return 1.0;
        }
        let shown = f64::from(visible.width()) * f64::from(visible.height());
        (shown / area).clamp(0.0, 1.0)
    }
}

/// Border box of an element, the padding box that clips its content, and its visible part.
struct Clipped {
    border_box: Edges,
    padding_box: Edges,
    visible: Option<Edges>,
    met_stop: bool,
}

/// Cut `part` of the element `handle` to the boxes around it that clip, up to the element `stop`.
fn clip_in_document(
    vm: &mut Vm,
    handle: &ElementHandle,
    part: Option<Edges>,
    stop: Option<&ElementHandle>,
) -> EcmaResult<Option<Clipped>> {
    let offsets = crate::js::dom_extras::element_scroll_offsets(vm, handle.doc_id);
    compute_client_layout(vm, handle, |dom, tree, styles, (sx, sy)| {
        let edges = |slot: u32| {
            let rect = tree.bounding_client_rect(slot, sx, sy)?;
            Some(Edges {
                left: rect.x,
                top: rect.y,
                right: rect.x + rect.width,
                bottom: rect.y + rect.height,
            })
        };
        let padding_edges = |slot: u32| {
            let border_box = edges(slot)?;
            let inner = tree.client_metrics(slot)?;
            let (left, top) = (
                border_box.left + inner.client_left,
                border_box.top + inner.client_top,
            );
            Some(Edges {
                left,
                top,
                right: left + inner.client_width,
                bottom: top + inner.client_height,
            })
        };
        dom.get_checked(handle.slot, handle.generation)?;
        let mut border_box = edges(handle.slot)?;
        let mut padding_box = padding_edges(handle.slot)?;
        let mut visible = Some(part.map_or(border_box, |part| {
            part.moved(padding_box.left, padding_box.top)
        }));
        let mut met_stop = false;
        let mut is_fixed = tree.get(handle.slot).is_some_and(|b| b.is_fixed);
        let mut slot = dom.get(handle.slot)?.parent;
        while let Some(node) = dom.get(slot) {
            let is_stop = stop.is_some_and(|s| (s.slot, s.generation) == (slot, node.generation));
            // The page scrolls and clips for `html` and `body`.
            let is_page = node
                .tag()
                .is_none_or(|t| t.eq_ignore_ascii_case("html") || t.eq_ignore_ascii_case("body"));
            if !is_fixed && !is_page {
                if let Some(&(x, y)) = offsets.get(&(slot, node.generation)) {
                    border_box = border_box.moved(-x, -y);
                    padding_box = padding_box.moved(-x, -y);
                    visible = visible.map(|v| v.moved(-x, -y));
                }
                let clips = styles.get(&slot).is_some_and(|s| {
                    s.overflow_x != Overflow::Visible || s.overflow_y != Overflow::Visible
                });
                if clips
                    && !is_stop
                    && let Some(clip) = padding_edges(slot)
                {
                    visible = visible.and_then(|v| v.shared_with(clip));
                }
            }
            if is_stop {
                met_stop = true;
                break;
            }
            is_fixed |= tree.get(slot).is_some_and(|b| b.is_fixed);
            slot = node.parent;
        }
        Some(Clipped {
            border_box,
            padding_box,
            visible,
            met_stop,
        })
    })
}

fn viewport_edges(vm: &Vm, doc_id: Option<u32>) -> Edges {
    let env = crate::js::dom_extras::media_env_for_doc(vm, doc_id);
    Edges {
        left: 0.0,
        top: 0.0,
        right: env.viewport_width,
        bottom: env.viewport_height,
    }
}

fn grown(root: Edges, [top, right, bottom, left]: [Margin; 4]) -> Edges {
    let (width, height) = (root.width(), root.height());
    Edges {
        left: root.left - left.of(width),
        top: root.top - top.of(height),
        right: root.right + right.of(width),
        bottom: root.bottom + bottom.of(height),
    }
}

/// Return the `<iframe>` element that shows the document `doc_id`.
fn frame_element(vm: &Vm, doc_id: u32) -> Option<ElementHandle> {
    let (parent, slot) = with_bridge(vm, |s| s.frame_tree.lookup_parent_and_slot(doc_id)).ok()?;
    let generation = with_doc_dom(vm, parent, |state| {
        state.dom.get(slot).map(|node| node.generation)
    })
    .ok()
    .flatten()?;
    Some(ElementHandle {
        doc_id: parent,
        slot,
        generation,
    })
}

/// Return the part of `visible` that the frames around the document `doc_id` show.
fn clip_to_page(
    vm: &mut Vm,
    doc_id: Option<u32>,
    visible: Edges,
    margins: [Margin; 4],
) -> EcmaResult<Option<Edges>> {
    let (mut dx, mut dy) = (0.0, 0.0);
    let mut part = Some(visible);
    let mut doc_id = doc_id;
    for _ in 0..MAX_FRAME_DEPTH {
        let viewport = viewport_edges(vm, doc_id);
        let Some(id) = doc_id else {
            part = part.and_then(|p| p.shared_with(grown(viewport, margins)));
            break;
        };
        part = part.and_then(|p| p.shared_with(viewport));
        let (Some(seen), Some(frame)) = (part, frame_element(vm, id)) else {
            break;
        };
        let Some(clipped) = clip_in_document(vm, &frame, Some(seen), None)? else {
            return Ok(None);
        };
        dx += clipped.padding_box.left;
        dy += clipped.padding_box.top;
        part = clipped.visible;
        doc_id = frame.doc_id;
    }
    Ok(part.map(|p| p.moved(-dx, -dy)))
}

/// Measure how much of `target` shows in `root`, grown by `margins`.
pub(super) fn sight_of(
    vm: &mut Vm,
    target: &ElementHandle,
    root: &Root,
    margins: [Margin; 4],
) -> EcmaResult<Sight> {
    let root_edges = match root {
        Root::Page => {
            let viewport = viewport_edges(vm, None);
            if target.doc_id.is_none() {
                grown(viewport, margins)
            } else {
                viewport
            }
        }
        Root::Document(doc_id) => grown(viewport_edges(vm, *doc_id), margins),
        Root::Element(element) => clip_in_document(vm, element, None, None)?
            .map(|clipped| grown(clipped.padding_box, margins))
            .unwrap_or_default(),
    };
    let stop = match root {
        Root::Element(element) => Some(element),
        _ => None,
    };
    let Some(clipped) = clip_in_document(vm, target, None, stop)? else {
        return Ok(Sight {
            root: root_edges,
            ..Sight::default()
        });
    };
    let visible = match (clipped.visible, root) {
        (None, _) => None,
        (Some(visible), Root::Page) => clip_to_page(vm, target.doc_id, visible, margins)?,
        (Some(visible), Root::Document(doc_id)) => (target.doc_id == *doc_id)
            .then(|| visible.shared_with(root_edges))
            .flatten(),
        (Some(visible), Root::Element(_)) => clipped
            .met_stop
            .then(|| visible.shared_with(root_edges))
            .flatten(),
    };
    Ok(Sight {
        target: clipped.border_box,
        visible,
        root: root_edges,
    })
}
