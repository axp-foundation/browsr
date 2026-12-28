//! Commands of a page that wait for the live loop.
//!
//! Loading a page runs turns of its scripts before the live loop knows the tab. Only the live
//! loop opens sockets and media players, so commands of those turns wait here.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use axp_browser_ipc::WireRealtimeCommand;

use crate::media_player::MediaRequest;

/// Most waiting commands of one page.
const MAX_HELD_COMMANDS: usize = 1024;

/// Commands that a turn returned to a caller that cannot run them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageCommands {
    /// WebSocket commands.
    pub realtime: Vec<WireRealtimeCommand>,
    /// Media player commands.
    pub media: Vec<MediaRequest>,
}

impl PageCommands {
    fn is_empty(&self) -> bool {
        self.realtime.is_empty() && self.media.is_empty()
    }
}

/// Waiting commands by frame, with the document that sent them.
#[derive(Clone, Default)]
pub(crate) struct HeldCommands(Arc<Mutex<HashMap<u64, (u64, PageCommands)>>>);

impl HeldCommands {
    /// Keep `commands` for the next turn of `frame_id`. A new document drops the older ones.
    pub(crate) fn hold(&self, frame_id: u64, document_epoch: u64, mut commands: PageCommands) {
        if commands.is_empty() {
            return;
        }
        let mut frames = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (epoch, held) = frames.entry(frame_id).or_default();
        if *epoch != document_epoch {
            *epoch = document_epoch;
            *held = PageCommands::default();
        }
        held.realtime.append(&mut commands.realtime);
        held.realtime.truncate(MAX_HELD_COMMANDS);
        held.media.append(&mut commands.media);
        held.media.truncate(MAX_HELD_COMMANDS);
    }

    /// Put the waiting commands of `frame_id` before those of its next turn.
    pub(crate) fn release_into(
        &self,
        frame_id: u64,
        document_epoch: u64,
        realtime: &mut Vec<WireRealtimeCommand>,
        media: &mut Vec<MediaRequest>,
    ) {
        let held = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&frame_id);
        if let Some((epoch, held)) = held
            && epoch == document_epoch
        {
            realtime.splice(..0, held.realtime);
            media.splice(..0, held.media);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(id: u64) -> WireRealtimeCommand {
        WireRealtimeCommand::WsSendText {
            ws_id: id,
            text: String::new(),
        }
    }

    fn held(ids: &[u64]) -> PageCommands {
        PageCommands {
            realtime: ids.iter().map(|&id| send(id)).collect(),
            media: Vec::new(),
        }
    }

    #[test]
    fn waiting_commands_come_first_and_only_once() {
        let store = HeldCommands::default();
        store.hold(1, 5, held(&[1]));
        store.hold(1, 5, held(&[2]));
        let mut next = vec![send(3)];
        store.release_into(1, 5, &mut next, &mut Vec::new());
        assert_eq!(next, [send(1), send(2), send(3)]);
        store.release_into(1, 5, &mut next, &mut Vec::new());
        assert_eq!(next.len(), 3);
    }

    #[test]
    fn a_new_document_drops_the_commands_of_the_old_one() {
        let store = HeldCommands::default();
        store.hold(1, 5, held(&[1]));
        store.hold(1, 6, held(&[2]));
        let mut next = Vec::new();
        store.release_into(1, 6, &mut next, &mut Vec::new());
        assert_eq!(next, [send(2)]);
        store.hold(1, 6, held(&[3]));
        store.release_into(1, 7, &mut next, &mut Vec::new());
        assert_eq!(next, [send(2)]);
    }
}
