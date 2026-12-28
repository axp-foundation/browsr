//! Interactive pointer, wheel, keyboard, and text input dispatch for [`CoreRenderer`].

use axp_browser_ipc::{RendererToHost, WireInputEvent, WireInputOutcome};

use crate::error::CoreEngineError;
use crate::js::activation::{Mouse, UserEvent};
use crate::layout::HitTestOutcome;

use super::child_frames::{
    ChildElement, Target, child_by_frame, child_view, locate, max_scroll, set_child_scroll,
};
use super::frame_state::FrameState;
use super::input_context::{ElementRef, InputContext, bump_version, restyle_for_interaction};
use super::renderer::CoreRenderer;

impl CoreRenderer {
    /// Dispatch a live interactive input event against `frame_id`.
    pub fn handle_input_event(
        &mut self,
        frame_id: u64,
        event: WireInputEvent,
    ) -> Result<RendererToHost, CoreEngineError> {
        if matches!(
            event,
            WireInputEvent::PointerMove { .. }
                | WireInputEvent::PointerDown { .. }
                | WireInputEvent::PointerUp { .. }
                | WireInputEvent::Wheel { .. }
        ) {
            self.refresh_frame_layout_with_resources(frame_id)?;
        }
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        if let WireInputEvent::PointerMove { x, y }
        | WireInputEvent::PointerDown { x, y, .. }
        | WireInputEvent::PointerUp { x, y, .. } = event
        {
            frame.last_pointer_xy = Some((x, y));
        }
        let mut input = InputContext {
            frame,
            fetch_cache: &self.fetch_cache,
            storage: &mut self.local_storage_by_origin,
            fetch_meta: &mut self.pending_fetch_meta,
        };
        let before = input.frame.mutation_seq;
        let mut outcome = match event {
            WireInputEvent::PointerMove { x, y } => input.pointer_move(x, y),
            WireInputEvent::PointerDown { x, y, button: 0 } => input.pointer_down(x, y),
            WireInputEvent::PointerUp { x, y, button: 0 } => input.pointer_up(x, y),
            WireInputEvent::PointerDown { .. } | WireInputEvent::PointerUp { .. } => {
                input.outcome(false)
            }
            WireInputEvent::Wheel { dx, dy } => input.wheel(dx, dy),
            WireInputEvent::TextInput { text } => input.text_input(&text),
            WireInputEvent::KeyDown { key } => input.key_down(&key),
            WireInputEvent::Blur => input.blur(),
            WireInputEvent::PointerLeave => input.pointer_leave(),
            WireInputEvent::KeyUp { key } => input.key_up(&key),
            WireInputEvent::Modifiers(modifiers) => {
                input.frame.keys.modifiers = modifiers;
                input.outcome(false)
            }
        };
        // A listener can change the page without any default action.
        outcome.applied |= outcome.mutation_seq != before;
        if self
            .frames
            .get(&frame_id)
            .is_some_and(|f| f.styles_dirty || f.layout_dirty || f.layout_partial)
        {
            self.refresh_frame_layout_with_resources(frame_id)?;
        }
        Ok(RendererToHost::InputOutcome(outcome))
    }
}

fn hit_test_viewport(frame: &mut FrameState, x: u32, y: u32) -> HitTestOutcome {
    frame.ensure_layout_fresh();
    let px = x as f32 + frame.viewport.scroll_x;
    let py = y as f32 + frame.viewport.scroll_y;
    frame.layout.hit_test_point(px, py)
}

fn element_of(target: &Target) -> ElementRef {
    ElementRef {
        child: target.child.clone(),
        slot: target.slot,
        generation: target.generation,
    }
}

fn page_element(slot: u32, generation: u32) -> ElementRef {
    ElementRef {
        child: None,
        slot,
        generation,
    }
}

impl InputContext<'_> {
    fn mouse(&self, at: (f32, f32)) -> Mouse {
        let frame = &*self.frame;
        Mouse {
            at,
            pressed: frame.pointer_down_slot.is_some() || frame.child_input.pressed.is_some(),
            modifiers: frame.keys.modifiers,
        }
    }

    fn pointer_move(&mut self, x: u32, y: u32) -> WireInputOutcome {
        let over_page = match hit_test_viewport(self.frame, x, y) {
            HitTestOutcome::Hit { slot_index } => self
                .frame
                .dom
                .get(slot_index)
                .map(|slot| (slot_index, slot.generation)),
            HitTestOutcome::Miss | HitTestOutcome::BlockedByInert { .. } => None,
        };
        let inside = over_page
            .and_then(|_| locate(self.frame, x, y))
            .filter(|target| target.child.is_some());
        let at = (x as f32, y as f32);
        let was_inside = self.leave_child(inside.as_ref(), at);
        let old = std::mem::replace(&mut self.frame.hovered_slot, over_page);
        let changed = old != over_page;
        if changed {
            restyle_for_interaction(self.frame);
        }
        if let Some((slot, generation)) = over_page {
            // Inside an iframe, only the document of the iframe gets the moves.
            if changed || inside.is_none() {
                let event = UserEvent::PointerMove {
                    mouse: self.mouse(at),
                    from: old,
                };
                self.send(&page_element(slot, generation), event);
            }
        } else if let Some((slot, generation)) = old {
            let mouse = self.mouse(at);
            self.send(
                &page_element(slot, generation),
                UserEvent::PointerLeave { mouse },
            );
        }
        if let Some(target) = &inside {
            let event = UserEvent::PointerMove {
                mouse: self.mouse(target.at),
                from: was_inside,
            };
            self.send(&element_of(target), event);
        }
        self.outcome(changed)
    }

    /// Record the iframe element under the pointer. Tell the iframe that the pointer left when
    /// `next` is not inside it, else return the element that the pointer was over.
    fn leave_child(&mut self, next: Option<&Target>, at: (f32, f32)) -> Option<(u32, u32)> {
        let hovered = next.and_then(|target| {
            Some(ChildElement {
                frame_id: target.child.as_ref()?.frame_id,
                slot: target.slot,
                generation: target.generation,
            })
        });
        let old = std::mem::replace(&mut self.frame.child_input.hovered, hovered)?;
        if hovered.is_some_and(|new| new.frame_id == old.frame_id) {
            return Some((old.slot, old.generation));
        }
        let child = child_by_frame(self.frame, old.frame_id)?;
        let element = ElementRef {
            child: Some(child),
            slot: old.slot,
            generation: old.generation,
        };
        let mouse = self.mouse(at);
        self.send(&element, UserEvent::PointerLeave { mouse });
        None
    }

    fn pointer_leave(&mut self) -> WireInputOutcome {
        let (x, y) = self.frame.last_pointer_xy.unwrap_or_default();
        let at = (x as f32, y as f32);
        self.leave_child(None, at);
        let Some((slot, generation)) = self.frame.hovered_slot.take() else {
            return self.outcome(false);
        };
        restyle_for_interaction(self.frame);
        let mouse = self.mouse(at);
        self.send(
            &page_element(slot, generation),
            UserEvent::PointerLeave { mouse },
        );
        self.outcome(true)
    }

    fn pointer_down(&mut self, x: u32, y: u32) -> WireInputOutcome {
        let before = (
            self.frame.focused_slot,
            self.frame.pointer_down_slot.take(),
            self.frame.child_input,
        );
        self.frame.child_input.pressed = None;
        self.frame.autofocus_done = true;
        let old_focus = self.focused();
        let target = locate(self.frame, x, y);
        self.record_activation(target.as_ref().and_then(|t| t.child.as_ref()));
        match &target {
            Some(target) => self.press(target, old_focus.as_ref()),
            None => {
                self.set_focus(None);
                if let Some(old) = &old_focus {
                    self.blur_other_realm(old, None);
                }
            }
        }
        let after = (
            self.frame.focused_slot,
            self.frame.pointer_down_slot,
            self.frame.child_input,
        );
        if before != after {
            restyle_for_interaction(self.frame);
        }
        self.outcome(target.is_some() || before != after)
    }

    fn press(&mut self, target: &Target, old_focus: Option<&ElementRef>) {
        let element = element_of(target);
        match &target.child {
            None => self.frame.pointer_down_slot = Some((target.slot, target.generation)),
            Some(child) => {
                self.frame.child_input.pressed = Some(ChildElement {
                    frame_id: child.frame_id,
                    slot: target.slot,
                    generation: target.generation,
                });
            }
        }
        let mouse = self.mouse(target.at);
        // A focus listener can select the text again.
        if target.child.is_none() {
            place_caret(self.frame, target.slot, target.at);
        } else {
            self.select_in_field(&element, false);
        }
        let sent = self.send(&element, UserEvent::PointerDown { mouse });
        if sent.prevented {
            return;
        }
        if !sent.focus_moved {
            // A document without scripts has no focus of its own, so the engine keeps it. Keys go
            // to the body of the iframe when nothing in it takes the focus.
            let next = self
                .focusable(&element)
                .or_else(|| element.child.is_some().then(|| element.clone()));
            self.set_focus(next.as_ref());
        }
        if let Some(old) = old_focus {
            self.blur_other_realm(old, Some(&element));
        }
    }

    fn pointer_up(&mut self, x: u32, y: u32) -> WireInputOutcome {
        let page_down = self.frame.pointer_down_slot.take();
        let child_down = self.frame.child_input.pressed.take();
        if page_down.is_none() && child_down.is_none() {
            return self.outcome(false);
        }
        let Some(target) = locate(self.frame, x, y) else {
            restyle_for_interaction(self.frame);
            return self.outcome(false);
        };
        let down = match &target.child {
            None => page_down,
            Some(child) => child_down
                .filter(|d| d.frame_id == child.frame_id)
                .map(|d| (d.slot, d.generation)),
        };
        self.frame.pending_navigation = None;
        let before = self.frame.mutation_seq;
        let mouse = self.mouse(target.at);
        self.send(&element_of(&target), UserEvent::PointerUp { mouse, down });
        if self.frame.mutation_seq == before {
            restyle_for_interaction(self.frame);
        }
        self.outcome(down.is_some() && (self.frame.js_actor.is_some() || self.focused().is_some()))
    }

    /// Take the focus away, because a frame of another process has it now.
    fn blur(&mut self) -> WireInputOutcome {
        let Some(old) = self.focused() else {
            return self.outcome(false);
        };
        self.send(&old, UserEvent::Blur);
        self.set_focus(None);
        restyle_for_interaction(self.frame);
        self.outcome(true)
    }

    /// Scroll the innermost document under the pointer that can still scroll.
    fn wheel(&mut self, dx: f32, dy: f32) -> WireInputOutcome {
        let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
        let (dx, dy) = (finite(dx), finite(dy));
        let scrollers = self
            .frame
            .last_pointer_xy
            .and_then(|(x, y)| locate(self.frame, x, y))
            .map(|target| target.scrollers)
            .unwrap_or_default();
        for (child, limit) in scrollers.iter().rev() {
            let Some((_, from)) = child_view(self.frame, child) else {
                continue;
            };
            let to = (
                (from.0 + dx).clamp(0.0, limit.0),
                (from.1 + dy).clamp(0.0, limit.1),
            );
            if to != from {
                set_child_scroll(self.frame, child, to);
                bump_version(self.frame);
                return self.outcome(true);
            }
        }
        self.scroll_page(dx, dy)
    }

    /// Scroll the page by `(dx, dy)` within its limits.
    pub(super) fn scroll_page(&mut self, dx: f32, dy: f32) -> WireInputOutcome {
        let frame = &mut *self.frame;
        frame.ensure_layout_fresh();
        let limit = max_scroll(&frame.layout, frame.viewport.width, frame.viewport.height);
        let from = (frame.viewport.scroll_x, frame.viewport.scroll_y);
        let to = (
            (from.0 + dx).clamp(0.0, limit.0),
            (from.1 + dy).clamp(0.0, limit.1),
        );
        if to == from {
            return self.outcome(false);
        }
        frame.history_scroll.cancel_restore();
        (frame.viewport.scroll_x, frame.viewport.scroll_y) = to;
        frame.layout_dirty = true;
        bump_version(frame);
        self.outcome(true)
    }
}

/// Put the caret of the text field `slot_index` at the point `(x, y)` of the viewport.
fn place_caret(frame: &mut FrameState, slot_index: u32, (x, y): (f32, f32)) {
    let Some(lb) = frame.layout.get(slot_index) else {
        return;
    };
    let Some(slot_ref) = frame.dom.get(slot_index) else {
        return;
    };
    if !crate::raster::is_text_field_slot(slot_ref) {
        return;
    }
    // The text of a field that nobody edited is in its content.
    let mut field = slot_ref.clone();
    field.value = Some(super::input_helpers::editable_value(&frame.dom, slot_index));
    let style = frame.styles.get(&slot_index);
    let rect = vello_cpu::kurbo::Rect::new(
        f64::from(lb.bounds.x),
        f64::from(lb.bounds.y),
        f64::from(lb.bounds.x + lb.bounds.width),
        f64::from(lb.bounds.y + lb.bounds.height),
    );
    let font_bytes = crate::fonts::resolve_bundled_orlo_font(
        style.and_then(|s| s.font_family.as_deref()),
        style.map_or(400, |s| s.font_weight),
        style.is_some_and(|s| s.font_italic),
    );
    let font = skrifa::FontRef::new(font_bytes).ok();
    let offset = crate::raster::field_offset_from_point(
        &field,
        lb,
        style,
        rect,
        1.0,
        font.as_ref(),
        (
            f64::from(x + frame.viewport.scroll_x),
            f64::from(y + frame.viewport.scroll_y),
        ),
    );
    if let Some(slot_mut) = frame.dom.get_mut(slot_index) {
        slot_mut.selection = Some(crate::dom::TextSelection {
            start: offset,
            end: offset,
            backward: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_test_frame(html: &str) -> (CoreRenderer, u64) {
        let mut renderer = CoreRenderer::new();
        let reply = renderer
            .open_url(1, "https://example.test/page", Some(html), Vec::new())
            .expect("open url");
        let frame_id = match reply {
            RendererToHost::Navigated { frame_id, .. } => frame_id,
            other => panic!("unexpected reply: {other:?}"),
        };
        (renderer, frame_id)
    }

    fn center_of_tag(renderer: &CoreRenderer, frame_id: u64, tag: &str) -> (u32, u32) {
        let dom = renderer.dom(frame_id).expect("dom");
        let layout = renderer.layout(frame_id).expect("layout");
        let slot = dom
            .iter_slots()
            .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)))
            .expect("element present");
        let bounds = layout.bounds(slot.slot_index).expect("layout bounds");
        (
            (bounds[0] + bounds[2] * 0.5).round() as u32,
            (bounds[1] + bounds[3] * 0.5).round() as u32,
        )
    }

    fn send_input(
        renderer: &mut CoreRenderer,
        frame_id: u64,
        ev: WireInputEvent,
    ) -> WireInputOutcome {
        match renderer.handle_input_event(frame_id, ev).expect("input ok") {
            RendererToHost::InputOutcome(outcome) => outcome,
            other => panic!("unexpected reply: {other:?}"),
        }
    }

    #[test]
    fn link_click_returns_resolved_navigate_url() {
        let (mut renderer, fid) = open_test_frame(
            r#"<!doctype html><html><body><a href="/next" style="display:block;width:120px;height:40px">Next</a></body></html>"#,
        );
        let (x, y) = center_of_tag(&renderer, fid, "a");
        let down = send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerDown { x, y, button: 0 },
        );
        assert!(down.applied);
        let up = send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerUp { x, y, button: 0 },
        );
        assert!(up.applied);
        assert_eq!(
            up.navigation.as_ref().map(|n| n.url.as_str()),
            Some("https://example.test/next")
        );
    }

    #[test]
    fn input_typing_and_backspace_update_value() {
        let (mut renderer, fid) = open_test_frame(
            r#"<!doctype html><html><body><input type="text" style="width:160px;height:30px"></body></html>"#,
        );
        let (x, y) = center_of_tag(&renderer, fid, "input");
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerDown { x, y, button: 0 },
        );
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerUp { x, y, button: 0 },
        );

        let typed = send_input(
            &mut renderer,
            fid,
            WireInputEvent::TextInput {
                text: "hi!".to_owned(),
            },
        );
        assert!(typed.applied);
        let back = send_input(
            &mut renderer,
            fid,
            WireInputEvent::KeyDown {
                key: "Backspace".to_owned(),
            },
        );
        assert!(back.applied);

        let val = renderer
            .dom(fid)
            .expect("dom")
            .iter_slots()
            .find(|s| s.tag() == Some("input"))
            .and_then(|s| s.value.clone());
        assert_eq!(val.as_deref(), Some("hi"));
    }

    #[test]
    fn contenteditable_typing_enter_and_backspace_update_text() {
        let (mut renderer, fid) = open_test_frame(
            r#"<!doctype html><html><body><div contenteditable="true" style="width:200px;height:60px">a</div></body></html>"#,
        );
        let (x, y) = center_of_tag(&renderer, fid, "div");
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerDown { x, y, button: 0 },
        );
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerUp { x, y, button: 0 },
        );

        send_input(
            &mut renderer,
            fid,
            WireInputEvent::TextInput {
                text: "bc".to_owned(),
            },
        );
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::KeyDown {
                key: "Enter".to_owned(),
            },
        );
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::KeyDown {
                key: "Backspace".to_owned(),
            },
        );

        let text = renderer
            .dom(fid)
            .expect("dom")
            .iter_slots()
            .find(|s| s.tag() == Some("div"))
            .map(|s| renderer.dom(fid).expect("dom").text_content(s.slot_index));
        assert_eq!(text.as_deref(), Some("abc"));
    }

    #[test]
    fn wheel_scroll_updates_viewport_and_bumps_cursor() {
        let (mut renderer, fid) = open_test_frame(
            r#"<!doctype html><html><body><div style="height:2000px">tall</div></body></html>"#,
        );
        let before = renderer.layout(fid).expect("layout").viewport().scroll_y;
        let outcome = send_input(
            &mut renderer,
            fid,
            WireInputEvent::Wheel { dx: 0.0, dy: 120.0 },
        );
        assert!(outcome.applied);
        let after = renderer.layout(fid).expect("layout").viewport().scroll_y;
        assert!((after - (before + 120.0)).abs() < f32::EPSILON);
    }

    #[test]
    fn inline_onclick_runs_script_and_mutates_dom() {
        let (mut renderer, fid) = open_test_frame(
            r#"<!doctype html><html><body><button onclick="document.getElementById('out').textContent='clicked'" style="width:100px;height:40px">Go</button><p id="out">idle</p></body></html>"#,
        );
        let (x, y) = center_of_tag(&renderer, fid, "button");
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerDown { x, y, button: 0 },
        );
        let up = send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerUp { x, y, button: 0 },
        );
        assert!(up.applied);

        let out_text = renderer
            .dom(fid)
            .expect("dom")
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .map(|s| renderer.dom(fid).expect("dom").text_content(s.slot_index));
        assert_eq!(out_text.as_deref(), Some("clicked"));
    }

    #[test]
    fn text_input_filters_control_characters() {
        let (mut renderer, fid) = open_test_frame(
            r#"<!doctype html><html><body><input type="text" style="width:160px;height:30px"></body></html>"#,
        );
        let (x, y) = center_of_tag(&renderer, fid, "input");
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerDown { x, y, button: 0 },
        );
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerUp { x, y, button: 0 },
        );

        let only_ctl = send_input(
            &mut renderer,
            fid,
            WireInputEvent::TextInput {
                text: "\x00\x1b\r\n".to_owned(),
            },
        );
        assert!(!only_ctl.applied);

        let mixed = send_input(
            &mut renderer,
            fid,
            WireInputEvent::TextInput {
                text: "a\x00b\nc".to_owned(),
            },
        );
        assert!(mixed.applied);
        let val = renderer
            .dom(fid)
            .expect("dom")
            .iter_slots()
            .find(|s| s.tag() == Some("input"))
            .and_then(|s| s.value.clone());
        assert_eq!(val.as_deref(), Some("abc"));
    }

    #[test]
    fn wheel_scroll_clamps_to_document_bounds() {
        let (mut renderer, fid) = open_test_frame(
            r#"<!doctype html><html><body><div style="height:2000px">tall</div></body></html>"#,
        );
        let outcome = send_input(
            &mut renderer,
            fid,
            WireInputEvent::Wheel {
                dx: 5000.0,
                dy: 50_000.0,
            },
        );
        assert!(outcome.applied);
        let layout = renderer.layout(fid).expect("layout");
        let vp = layout.viewport();
        let max_y = layout
            .boxes()
            .iter()
            .map(|b| b.bounds.y + b.bounds.height)
            .fold(0.0_f32, f32::max)
            - vp.height;
        assert!(vp.scroll_y <= max_y.max(0.0) + f32::EPSILON);
        assert_eq!(vp.scroll_x, 0.0);
    }

    #[test]
    fn contenteditable_backspace_walks_nested_elements_in_reverse() {
        let (mut renderer, fid) = open_test_frame(
            r#"<!doctype html><html><body><div contenteditable="true" style="width:200px;height:60px">a<span>bc</span></div></body></html>"#,
        );
        let (x, y) = center_of_tag(&renderer, fid, "div");
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerDown { x, y, button: 0 },
        );
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerUp { x, y, button: 0 },
        );

        let back = send_input(
            &mut renderer,
            fid,
            WireInputEvent::KeyDown {
                key: "Backspace".to_owned(),
            },
        );
        assert!(back.applied);
        let text = renderer
            .dom(fid)
            .expect("dom")
            .iter_slots()
            .find(|s| s.tag() == Some("div"))
            .map(|s| renderer.dom(fid).expect("dom").text_content(s.slot_index));
        assert_eq!(text.as_deref(), Some("ab"));
    }

    #[test]
    fn contenteditable_enter_inserts_br_and_dispatches_input_event() {
        let (mut renderer, fid) = open_test_frame(
            r#"<!doctype html><html><body><div id="ed" contenteditable="true" oninput="var o=document.getElementById('log');o.textContent=o.textContent+'I'" style="width:200px;height:60px">hi</div><p id="log"></p></body></html>"#,
        );
        let (x, y) = center_of_tag(&renderer, fid, "div");
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerDown { x, y, button: 0 },
        );
        send_input(
            &mut renderer,
            fid,
            WireInputEvent::PointerUp { x, y, button: 0 },
        );
        let enter = send_input(
            &mut renderer,
            fid,
            WireInputEvent::KeyDown {
                key: "Enter".to_owned(),
            },
        );
        assert!(enter.applied);

        let dom = renderer.dom(fid).expect("dom");
        let has_br = dom.iter_slots().any(|s| s.tag() == Some("br"));
        assert!(has_br, "Enter in contenteditable should insert a <br>");
        let log = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("log"))
            .map(|s| dom.text_content(s.slot_index));
        assert_eq!(log.as_deref(), Some("I"));

        let back = send_input(
            &mut renderer,
            fid,
            WireInputEvent::KeyDown {
                key: "Backspace".to_owned(),
            },
        );
        assert!(back.applied);
        let dom_after = renderer.dom(fid).expect("dom");
        let log_after = dom_after
            .iter_slots()
            .find(|s| s.attr("id") == Some("log"))
            .map(|s| dom_after.text_content(s.slot_index));
        assert_eq!(log_after.as_deref(), Some("II"));
        let ed_text = dom_after
            .iter_slots()
            .find(|s| s.attr("id") == Some("ed"))
            .map(|s| dom_after.text_content(s.slot_index));
        assert_eq!(ed_text.as_deref(), Some("hi"));
    }
}
