//! Moves of the Tab key between frames of different processes.

use axp_browser_ipc::{WireInputEvent, WireInputFollowUp};

use super::adapter::SocketPairAdapter;
use super::input::InputFrame;
use crate::adapter::InputResult;
use crate::error::HostError;
use crate::oopif_bridge::OopifProcessPoolBridge;

/// Frames that one key press can go through.
const MAX_STEPS: usize = 64;

impl SocketPairAdapter {
    /// Move the focus on until a frame takes it, when `outcome` says that the Tab key leaves the
    /// frame `from`. `None` is the page.
    pub(super) async fn follow_tab(
        &self,
        bridge: &OopifProcessPoolBridge,
        frame: InputFrame,
        from: Option<u64>,
        mut outcome: InputResult,
    ) -> Result<InputResult, HostError> {
        let frame_id = frame.id;
        let mut at = from;
        for _ in 0..MAX_STEPS {
            match (at, &outcome.follow_up) {
                (
                    None,
                    Some(WireInputFollowUp::TabInto {
                        frame_id: id,
                        backward,
                    }),
                ) => {
                    let (child, backward) = (*id, *backward);
                    let event = WireInputEvent::Tab {
                        from: None,
                        backward,
                    };
                    let sent = if bridge.is_child_of(child, frame.global_id).await {
                        self.send_modifiers(bridge, frame_id, child).await;
                        bridge.send_input_to_child(child, event).await?
                    } else {
                        None
                    };
                    let taken = sent.filter(|sent| sent.applied || sent.follow_up.is_some());
                    if let Some(taken) = taken {
                        (at, outcome) = (Some(child), taken);
                    } else {
                        // The frame is gone, so the key goes on behind it.
                        outcome = self.tab_in_page(frame_id, child, backward).await?;
                    }
                }
                (Some(child), Some(WireInputFollowUp::TabOut { backward })) => {
                    let backward = *backward;
                    outcome = self.tab_in_page(frame_id, child, backward).await?;
                    at = None;
                }
                _ => break,
            }
        }
        let is_done = match outcome.follow_up {
            Some(WireInputFollowUp::TabInto { .. }) => true,
            // The document around this one goes on.
            Some(WireInputFollowUp::TabOut { .. }) => !frame.is_inner,
            _ => false,
        };
        if is_done {
            outcome.follow_up = None;
        }
        if at != from {
            let mut input = self.child_input(frame_id).await;
            input.focused = at;
            self.set_child_input(frame_id, input).await;
            self.blur_frame(bridge, frame_id, from).await;
        }
        Ok(outcome)
    }

    /// Continue the Tab key in the page, from its iframe `child`.
    async fn tab_in_page(
        &self,
        frame_id: u64,
        child: u64,
        backward: bool,
    ) -> Result<InputResult, HostError> {
        let event = WireInputEvent::Tab {
            from: Some(child),
            backward,
        };
        self.send_input_single_process(frame_id, event).await
    }
}
