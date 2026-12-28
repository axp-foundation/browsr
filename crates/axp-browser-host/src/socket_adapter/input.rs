//! Interactive user input RPC helpers for `SocketPairAdapter`.

use axp_browser_ipc::{
    HostToRenderer, RendererToHost, WireInputEvent, WireInputFollowUp, WireMenuTarget,
    WireOopifRect,
};
use axp_browser_proto::DevToolsSnapshot;

use super::adapter::SocketPairAdapter;
use super::wire_codec::{MAX_DEVTOOLS_JSON_BYTES, unexpected_or_error};
use crate::adapter::InputResult;
use crate::error::HostError;
use crate::oopif_bridge::OopifProcessPoolBridge;

/// Iframes of other processes that take part in the input of one page.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct ChildInput {
    /// Iframe that receives keys and text. `None` is the page.
    pub(super) focused: Option<u64>,
    /// Iframe under the pointer.
    under_pointer: Option<u64>,
    /// Buttons that are down, one bit for each. The frame under the first press gets the pointer
    /// until the last release.
    held: u32,
}

impl SocketPairAdapter {
    /// Send `event` to the page at `frame_id`, or to the iframe in another process that it is for.
    pub(super) async fn send_input_rpc(
        &self,
        frame_id: u64,
        event: WireInputEvent,
    ) -> Result<InputResult, HostError> {
        let Some(bridge) = self.oopif_bridge.clone() else {
            return self.send_input_single_process(frame_id, event).await;
        };
        let input = self.child_input(frame_id).await;
        if let Some((x, y)) = pointer_coords(&event) {
            let rects = self.query_oopif_rects(frame_id).await.unwrap_or_default();
            let hit = if input.held == 0 {
                child_at(rects, x, y)
            } else {
                find_child(rects, input.under_pointer)
            };
            let under_pointer = hit.map(|rect| rect.child_frame_id);
            let is_down = matches!(event, WireInputEvent::PointerDown { .. });
            let focused = if is_down {
                under_pointer
            } else {
                input.focused
            };
            self.set_child_input(
                frame_id,
                ChildInput {
                    focused,
                    under_pointer,
                    held: held_after(input.held, &event),
                },
            )
            .await;
            if focused != input.focused {
                self.blur_frame(&bridge, frame_id, input.focused).await;
            }
            if under_pointer != input.under_pointer {
                self.cross_frame_edge(&bridge, frame_id, input.under_pointer, hit.as_ref(), &event)
                    .await;
            }
            if let Some(rect) = hit {
                let translated = translate_pointer(&event, rect.x, rect.y);
                if let Some(mut outcome) = bridge
                    .send_input_to_child(rect.child_frame_id, translated)
                    .await?
                {
                    move_menu(&mut outcome, &rect);
                    self.release_for_menu(frame_id, &outcome).await;
                    return Ok(outcome);
                }
            }
            let outcome = self.send_input_single_process(frame_id, event).await?;
            self.release_for_menu(frame_id, &outcome).await;
            return Ok(outcome);
        }
        if matches!(
            event,
            WireInputEvent::PointerLeave | WireInputEvent::Modifiers(_)
        ) {
            return self
                .send_to_all_targets(&bridge, frame_id, event, input)
                .await;
        }
        if matches!(event, WireInputEvent::DragStep { .. }) {
            return self.drag_step(&bridge, frame_id, event, input).await;
        }
        self.send_to_target(&bridge, frame_id, event, input).await
    }

    /// Send the wheel to the frame under the pointer, and keys to the frame that has the focus.
    async fn send_to_target(
        &self,
        bridge: &OopifProcessPoolBridge,
        frame_id: u64,
        event: WireInputEvent,
        input: ChildInput,
    ) -> Result<InputResult, HostError> {
        let is_wheel = matches!(event, WireInputEvent::Wheel { .. });
        let target = if is_wheel {
            input.under_pointer
        } else {
            input.focused
        };
        if let Some(child) = target
            && let Some(mut outcome) = bridge.send_input_to_child(child, event.clone()).await?
            // The page scrolls when the iframe is at its end.
            && (outcome.applied || !is_wheel)
        {
            if menu_of(&mut outcome).is_some() {
                let rects = self.query_oopif_rects(frame_id).await.unwrap_or_default();
                if let Some(rect) = find_child(rects, Some(child)) {
                    move_menu(&mut outcome, &rect);
                }
            }
            return self.follow_tab(bridge, frame_id, target, outcome).await;
        }
        let outcome = self.send_input_single_process(frame_id, event).await?;
        self.follow_tab(bridge, frame_id, None, outcome).await
    }

    /// Send a step of a drag to the frame where the drag started.
    async fn drag_step(
        &self,
        bridge: &OopifProcessPoolBridge,
        frame_id: u64,
        event: WireInputEvent,
        input: ChildInput,
    ) -> Result<InputResult, HostError> {
        if input.held != 0 && input.under_pointer.is_some() {
            let rects = self.query_oopif_rects(frame_id).await.unwrap_or_default();
            if let Some(rect) = find_child(rects, input.under_pointer)
                && let Some(outcome) = bridge
                    .send_input_to_child(
                        rect.child_frame_id,
                        translate_pointer(&event, rect.x, rect.y),
                    )
                    .await?
            {
                return Ok(outcome);
            }
        }
        self.send_input_single_process(frame_id, event).await
    }

    /// Tell the frame that had the focus that it lost it. `None` is the page.
    pub(super) async fn blur_frame(
        &self,
        bridge: &OopifProcessPoolBridge,
        frame_id: u64,
        child: Option<u64>,
    ) {
        // The new target still receives its event when the old one is gone.
        let _ = match child {
            Some(child) => bridge
                .send_input_to_child(child, WireInputEvent::Blur)
                .await
                .map(|_| ()),
            None => self
                .send_input_single_process(frame_id, WireInputEvent::Blur)
                .await
                .map(|_| ()),
        };
    }

    /// Tell the frames on both sides that the pointer moved from the iframe `old` to `hit`.
    /// `None` is the page.
    async fn cross_frame_edge(
        &self,
        bridge: &OopifProcessPoolBridge,
        frame_id: u64,
        old: Option<u64>,
        hit: Option<&WireOopifRect>,
        event: &WireInputEvent,
    ) {
        // The event itself still goes to its target when one of them is gone.
        if let Some(old) = old {
            let _ = bridge
                .send_input_to_child(old, WireInputEvent::PointerLeave)
                .await;
        }
        // The pointer is over the iframe element of the page now.
        if hit.is_some()
            && let Some((x, y)) = pointer_coords(event)
        {
            let _ = self
                .send_input_single_process(frame_id, WireInputEvent::PointerMove { x, y })
                .await;
        }
    }

    /// Send `event` to the page and to each iframe that takes part in the input.
    async fn send_to_all_targets(
        &self,
        bridge: &OopifProcessPoolBridge,
        frame_id: u64,
        event: WireInputEvent,
        input: ChildInput,
    ) -> Result<InputResult, HostError> {
        let is_leave = matches!(event, WireInputEvent::PointerLeave);
        let focused = input
            .focused
            .filter(|child| !is_leave && Some(*child) != input.under_pointer);
        for child in [input.under_pointer, focused].into_iter().flatten() {
            // A frame that is gone needs no event.
            let _ = bridge.send_input_to_child(child, event.clone()).await;
        }
        if is_leave {
            let input = ChildInput {
                under_pointer: None,
                ..input
            };
            self.set_child_input(frame_id, input).await;
        }
        self.send_input_single_process(frame_id, event).await
    }

    /// Forget the right button when `outcome` opens a menu, because the menu gets its release.
    async fn release_for_menu(&self, frame_id: u64, outcome: &InputResult) {
        if matches!(outcome.follow_up, Some(WireInputFollowUp::Menu(_))) {
            let mut input = self.child_input(frame_id).await;
            input.held &= !button_bit(RIGHT_BUTTON);
            self.set_child_input(frame_id, input).await;
        }
    }

    pub(super) async fn child_input(&self, frame_id: u64) -> ChildInput {
        let state = self.state.lock().await;
        state
            .frames
            .get(&frame_id)
            .map(|meta| meta.child_input)
            .unwrap_or_default()
    }

    /// Return the iframe of another process that receives the keys of the page.
    pub(super) async fn focused_child(&self, frame_id: u64) -> Option<u64> {
        self.child_input(frame_id).await.focused
    }

    pub(super) async fn set_child_input(&self, frame_id: u64, input: ChildInput) {
        if let Some(meta) = self.state.lock().await.frames.get_mut(&frame_id) {
            meta.child_input = input;
        }
    }

    pub(super) async fn query_devtools_rpc(
        &self,
        frame_id: u64,
    ) -> Result<DevToolsSnapshot, HostError> {
        match self
            .call(HostToRenderer::QueryDevTools { frame_id })
            .await?
        {
            RendererToHost::DevToolsSnapshot { json, .. } => {
                if json.len() > MAX_DEVTOOLS_JSON_BYTES {
                    return Err(HostError::Protocol(format!(
                        "devtools snapshot exceeds {MAX_DEVTOOLS_JSON_BYTES} bytes: {}",
                        json.len()
                    )));
                }
                serde_json::from_str(&json)
                    .map_err(|err| HostError::Protocol(format!("invalid devtools snapshot: {err}")))
            }
            other => Err(unexpected_or_error(other, "DevToolsSnapshot")),
        }
    }

    /// Push author-unmodifiable cosmetic ad-blocking CSS selectors to the renderer.
    pub async fn set_cosmetic_rules(
        &self,
        frame_id: u64,
        selectors: Vec<String>,
    ) -> Result<u32, HostError> {
        match self
            .call(HostToRenderer::SetCosmeticRules {
                frame_id,
                selectors,
            })
            .await?
        {
            RendererToHost::CosmeticRulesAck { rule_count, .. } => Ok(rule_count),
            other => Err(unexpected_or_error(other, "CosmeticRulesAck")),
        }
    }
}

const RIGHT_BUTTON: u8 = 2;

fn button_bit(button: u8) -> u32 {
    1_u32.checked_shl(u32::from(button)).unwrap_or(0)
}

/// Return the buttons that are down after `event`.
fn held_after(held: u32, event: &WireInputEvent) -> u32 {
    match *event {
        WireInputEvent::PointerDown { button, .. } => held | button_bit(button),
        WireInputEvent::PointerUp { button, .. } => held & !button_bit(button),
        _ => held,
    }
}

/// Return the iframe of another process at `(x, y)` in the viewport of the page.
fn child_at(rects: Vec<WireOopifRect>, x: u32, y: u32) -> Option<WireOopifRect> {
    let inside = |at: u32, start: i32, size: u32| {
        let offset = i64::from(at) - i64::from(start);
        (0..i64::from(size)).contains(&offset)
    };
    rects
        .into_iter()
        .rev()
        .find(|r| inside(x, r.x, r.width) && inside(y, r.y, r.height))
}

fn find_child(rects: Vec<WireOopifRect>, child: Option<u64>) -> Option<WireOopifRect> {
    let child = child?;
    rects.into_iter().find(|rect| rect.child_frame_id == child)
}

fn menu_of(outcome: &mut InputResult) -> Option<&mut WireMenuTarget> {
    match outcome.follow_up.as_mut()? {
        WireInputFollowUp::Menu(menu) => Some(menu),
        WireInputFollowUp::Back
        | WireInputFollowUp::Forward
        | WireInputFollowUp::Selected(_)
        | WireInputFollowUp::PasteSelected
        | WireInputFollowUp::TabInto { .. }
        | WireInputFollowUp::TabOut { .. } => None,
    }
}

/// Move the menu of the iframe at `rect` to its place in the page.
fn move_menu(outcome: &mut InputResult, rect: &WireOopifRect) {
    if let Some(menu) = menu_of(outcome) {
        menu.x = menu.x.saturating_add(rect.x);
        menu.y = menu.y.saturating_add(rect.y);
    }
}

fn pointer_coords(event: &WireInputEvent) -> Option<(u32, u32)> {
    match *event {
        WireInputEvent::PointerDown { x, y, .. }
        | WireInputEvent::PointerUp { x, y, .. }
        | WireInputEvent::PointerMove { x, y } => Some((x, y)),
        WireInputEvent::KeyDown { .. }
        | WireInputEvent::KeyUp { .. }
        | WireInputEvent::TextInput { .. }
        | WireInputEvent::Paste { .. }
        | WireInputEvent::Wheel { .. }
        | WireInputEvent::PointerLeave
        | WireInputEvent::DragStep { .. }
        | WireInputEvent::Modifiers(_)
        | WireInputEvent::PageFocus { .. }
        | WireInputEvent::Edit(_)
        | WireInputEvent::Tab { .. }
        | WireInputEvent::Blur => None,
    }
}

/// Move the position of a pointer event into a frame that starts at `(left, top)`.
fn translate_pointer(event: &WireInputEvent, left: i32, top: i32) -> WireInputEvent {
    let shift = |at: u32, start: i32| {
        u32::try_from((i64::from(at) - i64::from(start)).max(0)).unwrap_or(u32::MAX)
    };
    let mut event = event.clone();
    if let WireInputEvent::PointerDown { x, y, .. }
    | WireInputEvent::PointerUp { x, y, .. }
    | WireInputEvent::PointerMove { x, y } = &mut event
    {
        (*x, *y) = (shift(*x, left), shift(*y, top));
    } else if let WireInputEvent::DragStep { x, y } = &mut event {
        (*x, *y) = (x.saturating_sub(left), y.saturating_sub(top));
    }
    event
}
