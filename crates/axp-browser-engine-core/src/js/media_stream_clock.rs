//! Playback of a `MediaSource`: what the element does depends on the data that the page appended.

use crate::js::media_state::{
    HAVE_CURRENT_DATA, HAVE_ENOUGH_DATA, HAVE_FUTURE_DATA, HAVE_METADATA, MediaElementState,
    MediaFeed, StreamView,
};

/// Data after the position that playback needs to start, in microseconds.
const ENOUGH_US: u64 = 200_000;
/// Longest distance to the next data that a position skips.
const GAP_US: u64 = 100_000;
/// The same at the start of the timeline, where many streams begin a little after 0.
const START_GAP_US: u64 = 1_000_000;

impl StreamView {
    /// Range with data for `time_us`.
    pub(crate) fn range_at(&self, time_us: u64) -> Option<(u64, u64)> {
        let gap = if time_us < START_GAP_US {
            START_GAP_US
        } else {
            GAP_US
        };
        let range = self.ranges.iter().find(|range| time_us < range.1).copied();
        range
            .filter(|range| range.0 <= time_us.saturating_add(gap))
            .or_else(|| self.ranges.last().copied().filter(|_| self.ended))
    }

    /// `true` when `range` reaches the end of the stream.
    fn is_last(&self, range: (u64, u64)) -> bool {
        self.ended && self.ranges.last() == Some(&range)
    }
}

impl MediaElementState {
    /// The element jumped, so it needs data for its new position.
    pub(crate) fn wait_for_stream(&mut self) {
        let was_playing = !self.paused && self.ready_state >= HAVE_FUTURE_DATA;
        self.ready_state = HAVE_METADATA;
        self.stalled = false;
        if was_playing {
            self.queue("waiting");
        }
    }

    /// Take the answer that the stream has no picture for the last request.
    pub(crate) fn receive_nothing(&mut self) {
        if let Some(player) = &mut self.player {
            player.asked_us = None;
            // After a seek, the answer says nothing about the new position.
            player.starved = !std::mem::take(&mut player.skip_answer);
            player.next_round = false;
        }
    }

    /// Bring `readyState` to the data of the stream. Return `true` when playback goes on now.
    pub(crate) fn follow_stream(&mut self) -> bool {
        let time_us = self.current_us();
        let range = self.stream.range_at(time_us);
        let has_picture = self.player.as_ref().is_some_and(|player| {
            player.info.is_some()
                && (!player.pictures || player.ready.is_some() || player.shown_until.is_some())
        });
        let (Some(range), true) = (range, has_picture) else {
            return false;
        };
        if self.ready_state < HAVE_CURRENT_DATA {
            self.ready_state = HAVE_CURRENT_DATA;
            let first = self
                .player
                .as_mut()
                .is_some_and(|player| !std::mem::replace(&mut player.had_data, true));
            if first {
                self.queue("loadeddata");
            }
        }
        if std::mem::take(&mut self.seeking) {
            self.queue("timeupdate");
            self.queue("seeked");
        }
        let enough = range.1 >= time_us.saturating_add(ENOUGH_US) || self.stream.is_last(range);
        if self.ready_state >= HAVE_FUTURE_DATA || !enough {
            return false;
        }
        self.ready_state = HAVE_ENOUGH_DATA;
        self.stalled = false;
        self.queue("canplay");
        self.queue("canplaythrough");
        if !self.paused {
            self.queue("playing");
        }
        !self.paused
    }

    /// Second at which the data after the position ends. `None` when it lasts to the end.
    pub(crate) fn stream_end_s(&self) -> Option<f64> {
        if self.feed != MediaFeed::Stream {
            return None;
        }
        match self.stream.range_at(self.current_us()) {
            Some(range) if self.stream.is_last(range) => None,
            Some(range) => Some(range.1 as f64 / 1e6),
            None => Some(self.current_time),
        }
    }
}
