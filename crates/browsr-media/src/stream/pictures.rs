//! Gives the picture for any moment of a stream.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::frames::FrameStore;
use super::setup::{PictureSetup, Setup};
use crate::decode::{PictureDecoder, RgbaPicture, YuvPicture, scaled_picture};
use crate::error::MediaError;

/// Most pictures that wait for an earlier one. H.264 streams reorder at most 16.
const MAX_HELD_PICTURES: usize = 17;
/// Groups without a picture after which playback gives up.
const MAX_BROKEN_GROUPS: u32 = 8;

/// A decoded picture.
struct Shown {
    pts: i64,
    end: i64,
    picture: YuvPicture,
    setup: Arc<PictureSetup>,
}

/// Place in the frames.
#[derive(Clone, Copy)]
struct Cursor {
    key: i64,
    serial: u64,
    /// Next frame of the group.
    index: usize,
}

struct Running {
    decoder: PictureDecoder,
    setup: Arc<PictureSetup>,
    /// End of each picture sent, by its start.
    ends: BTreeMap<i64, i64>,
    /// The decoder gave everything back, so it takes no more frames.
    finished: bool,
}

/// Pictures of a stream.
#[derive(Default)]
pub(super) struct StreamPictures {
    at: Option<Cursor>,
    running: Option<Running>,
    held: BTreeMap<i64, Shown>,
    current: Option<Shown>,
    upcoming: Option<Shown>,
    /// Pictures before this time need frames from before the last jump, or were shown already.
    skip_before: i64,
    broken: u32,
}

/// The picture on screen at the time asked for.
pub(super) struct StreamPicture {
    pub(super) start_us: u64,
    /// Start of the next picture. `None` at the end of the stream.
    pub(super) next_us: Option<u64>,
    /// Size of the video on screen, before scaling.
    pub(super) natural: (u32, u32),
    pub(super) picture: RgbaPicture,
}

impl StreamPictures {
    /// Picture at `time_us`, no larger than `bounds`. `None` when its frames are not here.
    pub(super) fn show(
        &mut self,
        frames: &FrameStore,
        ended: bool,
        time_us: u64,
        bounds: (u32, u32),
    ) -> Result<Option<StreamPicture>, MediaError> {
        let target = i64::try_from(time_us).unwrap_or(i64::MAX);
        // At the end, the last picture stays.
        let key = match frames.group_at(target) {
            Some(key) => key,
            None if ended && frames.ends_by(target) => {
                match frames
                    .ranges()
                    .last()
                    .and_then(|range| frames.group_at(range.1))
                {
                    Some(key) => key,
                    None => return Ok(None),
                }
            }
            None => return Ok(None),
        };
        self.jump_if_shorter(frames, key, target);
        loop {
            if self.upcoming.is_none() {
                self.upcoming = self.decode_next(frames)?;
            }
            let due = self
                .upcoming
                .as_ref()
                .is_some_and(|next| self.current.is_none() || next.pts <= target);
            if !due {
                break;
            }
            self.current = self.upcoming.take();
        }
        let Some(shown) = &self.current else {
            return Ok(None);
        };
        let is_last = self.upcoming.is_none();
        let complete = ended && frames.ends_by(shown.end);
        if is_last && !complete && target >= shown.end.saturating_add(frames.tolerance()) {
            return Ok(None);
        }
        let next = match &self.upcoming {
            Some(next) => Some(next.pts),
            None => (!complete).then_some(shown.end),
        };
        Ok(Some(StreamPicture {
            start_us: u64::try_from(shown.pts).unwrap_or(0),
            next_us: next.and_then(|time| u64::try_from(time).ok()),
            natural: shown.setup.size,
            picture: scaled_picture(
                &shown.picture,
                shown.setup.size,
                bounds,
                shown.setup.quarter_turns,
            )?,
        }))
    }

    /// Restart at the group `key` when that is the only or the shorter way to `target`.
    fn jump_if_shorter(&mut self, frames: &FrameStore, key: i64, target: i64) {
        let backwards = self
            .current
            .as_ref()
            .is_some_and(|shown| shown.pts > target && shown.pts > key);
        let known = self.at.is_some_and(|at| {
            frames
                .group(at.key)
                .is_some_and(|group| group.serial == at.serial)
        });
        let ahead = self.at.is_some_and(|at| key > at.key);
        let covered = self
            .current
            .as_ref()
            .is_some_and(|shown| shown.pts <= target && target < shown.end);
        if covered || (known && !backwards && !ahead) {
            return;
        }
        self.restart_at(frames, key);
        self.skip_before = key;
        self.current = None;
        self.broken = 0;
    }

    fn restart_at(&mut self, frames: &FrameStore, key: i64) {
        self.at = frames.group(key).map(|group| Cursor {
            key,
            serial: group.serial,
            index: 0,
        });
        self.running = None;
        self.held.clear();
        self.upcoming = None;
    }

    /// Decode until the next picture in time order is known. `None` when no frame is left.
    fn decode_next(&mut self, frames: &FrameStore) -> Result<Option<Shown>, MediaError> {
        loop {
            if let Err(err) = self.collect() {
                self.skip_broken(frames, err)?;
            }
            if let Some(shown) = self.take_held(frames) {
                self.skip_before = shown.end;
                return Ok(Some(shown));
            }
            if !self.send_next(frames)? {
                // Nothing follows for now, so the decoder gives back what it holds.
                let Some(running) = self.running.as_mut().filter(|running| !running.finished)
                else {
                    return Ok(None);
                };
                running.decoder.finish();
                running.finished = true;
            }
        }
    }

    fn collect(&mut self) -> Result<(), MediaError> {
        let Some(running) = &mut self.running else {
            return Ok(());
        };
        while let Some(timed) = running.decoder.receive()? {
            self.broken = 0;
            let end = running.ends.remove(&timed.pts).unwrap_or(timed.pts);
            if timed.pts < self.skip_before && end <= self.skip_before {
                continue;
            }
            self.held.insert(
                timed.pts,
                Shown {
                    pts: timed.pts,
                    end,
                    picture: timed.picture,
                    setup: Arc::clone(&running.setup),
                },
            );
        }
        Ok(())
    }

    /// Take the earliest held picture once no earlier one can follow.
    fn take_held(&mut self, frames: &FrameStore) -> Option<Shown> {
        let earliest = *self.held.first_key_value()?.0;
        let finished = self.running.as_ref().is_none_or(|running| running.finished);
        let awaited = self
            .running
            .as_ref()
            .and_then(|running| running.decoder.earliest_awaited());
        let is_next = [awaited, self.earliest_unsent(frames)]
            .into_iter()
            .flatten()
            .all(|other| earliest < other);
        if !is_next && !finished && self.held.len() < MAX_HELD_PICTURES {
            return None;
        }
        self.held.pop_first().map(|(_, shown)| shown)
    }

    fn earliest_unsent(&self, frames: &FrameStore) -> Option<i64> {
        let at = self.at?;
        let rest = frames
            .group(at.key)
            .filter(|group| group.serial == at.serial)
            .and_then(|group| group.frames.get(at.index..))
            .unwrap_or_default();
        let next = frames
            .group_after(at.key)
            .and_then(|(_, group)| group.frames.iter().map(|frame| frame.pts).min());
        rest.iter().map(|frame| frame.pts).chain(next).min()
    }

    /// Send one frame to the decoder. `false` when the frames end here or have a gap.
    fn send_next(&mut self, frames: &FrameStore) -> Result<bool, MediaError> {
        let Some(at) = self.at else {
            return Ok(false);
        };
        let group = frames
            .group(at.key)
            .filter(|group| group.serial == at.serial);
        let Some(frame) = group.and_then(|group| group.frames.get(at.index)) else {
            return self.enter_next_group(frames, at);
        };
        if self.running.as_ref().is_none_or(|running| running.finished) {
            if at.index > 0 {
                // More frames of a group arrived after its end. They need the ones before.
                let upcoming = self.upcoming.take();
                self.restart_at(frames, at.key);
                self.upcoming = upcoming;
                return Ok(true);
            }
            let Some(Setup::Pictures(setup)) = group.map(|group| &group.setup) else {
                return Ok(false);
            };
            self.running = Some(Running {
                decoder: setup.codec.decoder()?,
                setup: Arc::clone(setup),
                ends: BTreeMap::new(),
                finished: false,
            });
        }
        self.at = Some(Cursor {
            index: at.index + 1,
            ..at
        });
        let Some(running) = &mut self.running else {
            return Ok(false);
        };
        // Pictures before the start of the first group need frames that are not here.
        if at.index > 0 && frame.pts < at.key && frame.end() <= self.skip_before {
            return Ok(true);
        }
        running.ends.insert(frame.pts, frame.end());
        if let Err(err) = running.decoder.send(&frame.bytes, frame.pts) {
            self.skip_broken(frames, err)?;
        }
        Ok(true)
    }

    /// Go on with the group after `at`. `false` when none follows without a gap.
    fn enter_next_group(&mut self, frames: &FrameStore, at: Cursor) -> Result<bool, MediaError> {
        let end = frames
            .group(at.key)
            .filter(|group| group.serial == at.serial)
            .map_or(self.skip_before, |group| group.end);
        let Some((key, group)) = frames
            .group_after(at.key)
            .filter(|(key, _)| *key <= end.saturating_add(frames.tolerance()))
        else {
            return Ok(false);
        };
        let Setup::Pictures(setup) = &group.setup else {
            return Ok(false);
        };
        let other = self
            .running
            .as_ref()
            .is_some_and(|running| !running.finished && running.setup != *setup);
        if other && let Some(running) = &mut self.running {
            // The old decoder gives its last pictures first.
            running.decoder.finish();
            running.finished = true;
            return Ok(true);
        }
        self.at = Some(Cursor {
            key,
            serial: group.serial,
            index: 0,
        });
        Ok(true)
    }

    /// Continue after a broken frame at the next group.
    fn skip_broken(&mut self, frames: &FrameStore, err: MediaError) -> Result<(), MediaError> {
        self.broken += 1;
        let next = self.at.and_then(|at| frames.group_after(at.key));
        if self.broken > MAX_BROKEN_GROUPS {
            return Err(err);
        }
        self.running = None;
        match next {
            Some((key, group)) => {
                self.at = Some(Cursor {
                    key,
                    serial: group.serial,
                    index: 0,
                });
                self.skip_before = self.skip_before.max(key);
                Ok(())
            }
            None if self.current.is_some() || !self.held.is_empty() => {
                self.at = None;
                Ok(())
            }
            None => Err(err),
        }
    }
}
