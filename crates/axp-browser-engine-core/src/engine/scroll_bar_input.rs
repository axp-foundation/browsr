//! Scroll bars under the mouse: dragging the thumb, and pressing beside it.

use axp_browser_ipc::WireInputOutcome;

use crate::css::ScrollBarStyles;
use crate::layout::{ScrollBar, Scrolled};
use crate::raster::ShownScrollBars;

use super::child_frames::{
    ChildRef, Scroller, Target, child_by_frame, child_view, locate, user_scroll_limit,
};
use super::input_context::{InputContext, bump_version};
use super::input_scroll::{ScrollStep, scroll_one, scroll_page};
use super::reveal::path_to;

/// Part of the visible size that a press beside the thumb scrolls.
const PAGE_PART: f32 = 0.875;

/// One scroll bar of a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BarId {
    /// Frame of the document. `None` is the page.
    frame_id: Option<u64>,
    /// Slot and generation of the element. `None` is the document itself.
    element: Option<(u32, u32)>,
    is_vertical: bool,
}

/// Thumb that follows the mouse.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drag {
    bar: BarId,
    /// Place of the pointer and scroll offset at the press.
    from: (f32, f32),
    per_pixel: f32,
}

/// What the mouse does with the scroll bars of one page.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct ScrollBarMouse {
    hovered: Option<BarId>,
    drag: Option<Drag>,
    /// The primary button went down on a bar.
    is_down: bool,
}

impl ScrollBarMouse {
    /// End the press. Return whether the button went down on a bar.
    pub(super) fn release(&mut self) -> bool {
        self.drag = None;
        std::mem::take(&mut self.is_down)
    }

    /// Return the look of the bars in the document of `frame_id`. `None` is the page.
    pub(super) fn shown_in(&self, frame_id: Option<u64>) -> ShownScrollBars {
        let active = self.drag.map(|drag| drag.bar).or(self.hovered);
        ShownScrollBars {
            active: active
                .filter(|bar| bar.frame_id == frame_id)
                .map(|bar| (bar.element.map(|(slot, _)| slot), bar.is_vertical)),
        }
    }
}

/// Return the part of `(x, y)` along a bar.
const fn along(at: (f32, f32), is_vertical: bool) -> f32 {
    if is_vertical { at.1 } else { at.0 }
}

/// Return a step of `by` along a bar.
const fn step_along(by: f32, is_vertical: bool) -> ScrollStep {
    if is_vertical {
        ScrollStep::Pixels(0.0, by)
    } else {
        ScrollStep::Pixels(by, 0.0)
    }
}

/// Bar under the pointer.
struct Hit {
    id: BarId,
    bar: ScrollBar,
    /// What it scrolls. `None` is the page.
    scroller: Option<Scroller>,
    area: Scrolled,
}

impl InputContext<'_> {
    /// Find the scroll bar at `at` in the viewport of the page. `target` is the element there.
    fn scroll_bar_at(&self, target: Option<&Target>, at: (f32, f32)) -> Option<Hit> {
        let child = target.and_then(|target| target.child.as_ref());
        let ports = match target {
            Some(target) if child.is_some() || !target.scrollers.is_empty() => {
                self.ports_around(child, target.slot)?
            }
            _ => Vec::new(),
        };
        for (scroller, rect) in ports {
            let (area, user) = match &scroller {
                Scroller::Element(_, _, area) => {
                    let mut scrolled = area.scrolled_at((0.0, 0.0));
                    scrolled.port = rect;
                    (scrolled, area.user)
                }
                Scroller::Document(child, limit) => {
                    let offset = child_view(self.frame, child)?.1;
                    (whole_page(rect, offset, *limit), (true, true))
                }
            };
            if let Some(hit) = self.hit(Some(scroller), area, user, at) {
                return Some(hit);
            }
        }
        if self.frame.child_input.entry.is_some() {
            return None;
        }
        let view = &self.frame.viewport;
        let rect = crate::layout::Rect {
            x: 0.0,
            y: 0.0,
            width: view.width,
            height: view.height,
        };
        let limit = user_scroll_limit(&self.frame.layout, view.width, view.height);
        let area = whole_page(rect, (view.scroll_x, view.scroll_y), limit);
        self.hit(None, area, (true, true), at)
    }

    fn hit(
        &self,
        scroller: Option<Scroller>,
        area: Scrolled,
        user: (bool, bool),
        at: (f32, f32),
    ) -> Option<Hit> {
        let bar = ScrollBar::of(area, user, false)
            .into_iter()
            .find(|bar| bar.strip.contains(at.0, at.1))?;
        let (child, slot) = match &scroller {
            None => (None, None),
            Some(Scroller::Document(child, _)) => (Some(child), None),
            Some(Scroller::Element(child, slot, _)) => (child.as_ref(), Some(*slot)),
        };
        let is_shown = self.read_document(child, |document| {
            let size = document.layout.viewport();
            let looks =
                ScrollBarStyles::new(document.dom, document.styles, (size.width, size.height));
            slot.map_or_else(|| looks.of_page(), |slot| looks.of(slot))
                .is_some()
        });
        if is_shown != Some(true) {
            return None;
        }
        let generation = |slot| Some(self.dom(child)?.get(slot)?.generation);
        let element = match slot {
            Some(slot) => Some((slot, generation(slot)?)),
            None => None,
        };
        Some(Hit {
            id: BarId {
                frame_id: child.map(|child| child.frame_id),
                element,
                is_vertical: bar.is_vertical,
            },
            bar,
            scroller,
            area,
        })
    }

    /// Return the element of the page at `(x, y)`, unless a scroll bar is there.
    pub(super) fn uncovered_slot_at(&mut self, x: u32, y: u32) -> Option<u32> {
        let target = locate(self.frame, x, y)?;
        let bar = self.scroll_bar_at(Some(&target), (x as f32, y as f32));
        (bar.is_none() && target.child.is_none()).then_some(target.slot)
    }

    /// Show the bar under the pointer. Return whether there is one.
    pub(super) fn hover_scroll_bar(&mut self, target: Option<&Target>) -> bool {
        let hovered = self.frame.last_pointer_xy.and_then(|(x, y)| {
            let hit = self.scroll_bar_at(target, (x as f32, y as f32))?;
            Some(hit.id)
        });
        self.set_hovered_bar(hovered);
        hovered.is_some()
    }

    /// The pointer left the page, so no bar is under it.
    pub(super) fn leave_scroll_bar(&mut self) {
        self.set_hovered_bar(None);
    }

    fn set_hovered_bar(&mut self, hovered: Option<BarId>) {
        let old = std::mem::replace(&mut self.frame.buttons.scroll_bars.hovered, hovered);
        if old != hovered {
            bump_version(self.frame);
        }
    }

    /// Press the scroll bar at `(x, y)`. Return whether there is one.
    pub(super) fn press_scroll_bar(&mut self, x: u32, y: u32) -> bool {
        let at = (x as f32, y as f32);
        let target = locate(self.frame, x, y);
        let Some(hit) = self.scroll_bar_at(target.as_ref(), at) else {
            return false;
        };
        let is_vertical = hit.id.is_vertical;
        let place = along(at, is_vertical);
        let (start, end) = hit.bar.thumb_ends();
        let mouse = &mut self.frame.buttons.scroll_bars;
        mouse.is_down = true;
        mouse.drag = None;
        if (start..end).contains(&place) {
            mouse.drag = Some(Drag {
                bar: hit.id,
                from: (place, along(hit.area.offset, is_vertical)),
                per_pixel: hit.bar.per_pixel,
            });
            bump_version(self.frame);
            return true;
        }
        let size = along((hit.area.port.width, hit.area.port.height), is_vertical);
        let by = if place < start { -size } else { size } * PAGE_PART;
        self.scroll_bar_step(hit.scroller.as_ref(), step_along(by, is_vertical));
        true
    }

    fn scroll_bar_step(&mut self, scroller: Option<&Scroller>, step: ScrollStep) {
        match scroller {
            Some(scroller) => {
                scroll_one(self.frame, scroller, step);
            }
            None => {
                scroll_page(self.frame, step);
            }
        }
    }

    /// Move the thumb that the user holds to the pointer at `at`. Return `None` when the button
    /// did not go down on a bar.
    pub(super) fn drag_scroll_bar(&mut self, at: (f32, f32)) -> Option<WireInputOutcome> {
        let mouse = self.frame.buttons.scroll_bars;
        if !mouse.is_down {
            return None;
        }
        let before = self.frame.mutation_seq;
        if let Some(drag) = mouse.drag {
            self.frame.ensure_layout_fresh();
            if let Some((scroller, offset)) = self.scroller_of(drag.bar) {
                let is_vertical = drag.bar.is_vertical;
                let moved = along(at, is_vertical) - drag.from.0;
                let to = drag.from.1 + moved * drag.per_pixel;
                let by = to - along(offset, is_vertical);
                if by != 0.0 {
                    self.scroll_bar_step(scroller.as_ref(), step_along(by, is_vertical));
                }
            }
        }
        Some(self.outcome(self.frame.mutation_seq != before))
    }

    /// Return what `bar` scrolls, and its offset now. The page has no scroller.
    fn scroller_of(&self, bar: BarId) -> Option<(Option<Scroller>, (f32, f32))> {
        let frame = &*self.frame;
        let child: Option<ChildRef> = match bar.frame_id {
            Some(id) => Some(child_by_frame(frame, id)?),
            None => None,
        };
        let path = path_to(frame, child.as_ref())?;
        let inner = path.last();
        if let Some((slot, generation)) = bar.element {
            self.dom(child.as_ref())?.get_checked(slot, generation)?;
            let layout = inner.map_or(&frame.layout, |inner| &inner.layout);
            let area = *layout.scroll_area(slot)?;
            return Some((Some(Scroller::Element(child, slot, area)), area.offset));
        }
        let Some((inner, child)) = inner.zip(child) else {
            let view = &frame.viewport;
            return Some((None, (view.scroll_x, view.scroll_y)));
        };
        let limit = user_scroll_limit(&inner.layout, inner.content.width, inner.content.height);
        Some((Some(Scroller::Document(child, limit)), inner.scroll))
    }
}

const fn whole_page(port: crate::layout::Rect, offset: (f32, f32), max: (f32, f32)) -> Scrolled {
    Scrolled {
        port,
        offset,
        min: (0.0, 0.0),
        max,
    }
}

#[cfg(test)]
mod tests {
    use axp_browser_ipc::{RendererToHost, WireInputEvent};

    use super::super::tab_order_tests::Page;

    const BOX: &str = "<style>#s{overflow:auto;width:200px;height:100px}
        #c{height:400px}</style><div id=s><div id=c></div></div>";

    impl Page {
        fn button(&mut self, is_down: bool, x: u32, y: u32) {
            let button = 0;
            self.send(if is_down {
                WireInputEvent::PointerDown { x, y, button }
            } else {
                WireInputEvent::PointerUp { x, y, button }
            });
        }

        /// Return the pixel at `(x, y)` of a picture for the user or for an agent.
        pub(in crate::engine) fn pixel(&mut self, for_agent: bool, x: usize, y: usize) -> [u8; 3] {
            let reply = self.0.capture_page(self.1, 1280, 720, for_agent, true);
            let RendererToHost::CaptureFrame { width, rgba, .. } = reply.expect("capture") else {
                panic!("no picture");
            };
            let at = (y * width as usize + x) * 4;
            [rgba[at], rgba[at + 1], rgba[at + 2]]
        }
    }

    #[test]
    fn dragging_the_thumb_scrolls_an_element() {
        // The element stands at 20, its thumb is 25 px long, and 75 px of way scroll 300 px.
        let mut page = Page::open(BOX);
        page.value("(s.onmousedown = () => out.title = 'pressed', 0)");
        assert_eq!(page.pixel(true, 194, 30), [255, 255, 255]);
        assert_ne!(page.pixel(false, 194, 30), [255, 255, 255]);
        assert_eq!(page.pixel(false, 194, 80), [255, 255, 255]);
        page.button(true, 194, 30);
        page.send(WireInputEvent::PointerMove { x: 194, y: 55 });
        assert_eq!(page.value("s.scrollTop"), "100");
        // The thumb follows a pointer that left the bar and the page.
        page.send(WireInputEvent::DragStep { x: 900, y: 2000 });
        assert_eq!(page.value("s.scrollTop"), "300");
        page.send(WireInputEvent::PointerMove { x: 194, y: 30 });
        assert_eq!(page.value("s.scrollTop"), "0");
        page.button(false, 194, 30);
        page.send(WireInputEvent::PointerMove { x: 194, y: 90 });
        assert_eq!(page.value("s.scrollTop"), "0");
        assert_eq!(page.value("out.title"), "");
        assert_eq!(page.value("String(getSelection())"), "");
    }

    #[test]
    fn a_press_beside_the_thumb_scrolls_one_page() {
        let mut page = Page::open(BOX);
        page.click(194, 110);
        assert_eq!(page.value("s.scrollTop"), "87.5");
        page.click(194, 22);
        assert_eq!(page.value("s.scrollTop"), "0");
        page.value("(s.style.scrollbarWidth = 'none', 0)");
        assert_eq!(page.value("getComputedStyle(s).scrollbarWidth"), "none");
        assert_eq!(page.value("getComputedStyle(c).scrollbarWidth"), "auto");
        page.click(194, 110);
        assert_eq!(page.value("s.scrollTop"), "0");
        assert_eq!(page.pixel(false, 194, 30), [255, 255, 255]);
    }

    #[test]
    fn a_dialog_over_an_element_covers_its_bar() {
        let mut page = Page::open(&format!(
            "{BOX}<div style='position:fixed;left:150px;top:0;width:100px;height:100px;\
             background:#fff'></div>"
        ));
        assert_eq!(page.pixel(false, 194, 30), [255, 255, 255]);
        page.click(194, 98);
        assert_eq!(page.value("s.scrollTop"), "0");
        page.click(194, 110);
        assert_eq!(page.value("s.scrollTop"), "87.5");
    }

    #[test]
    fn the_page_and_an_iframe_have_bars() {
        let mut page = Page::open(
            "<iframe id=f style='display:block;border:0;width:200px;height:100px' \
             srcdoc='<body style=\"margin:0;height:400px\">'></iframe><div style='height:5000px'>",
        );
        page.run_tasks();
        let size = page.value("innerWidth + ' ' + innerHeight");
        let (width, height) = size.split_once(' ').expect("size");
        let (width, height): (u32, u32) = (width.parse().expect("w"), height.parse().expect("h"));
        let top = "f.contentWindow.scrollY + ' ' + scrollY";
        page.button(true, 194, 30);
        page.send(WireInputEvent::PointerMove { x: 194, y: 55 });
        page.button(false, 194, 55);
        assert_eq!(page.value(top), "100 0");
        page.click(width - 5, height - 5);
        let moved: f32 = page.value("scrollY").parse().expect("scroll");
        assert!((moved - height as f32 * 0.875).abs() < 1.0, "{moved}");
    }
}
