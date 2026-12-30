//! Encoded frames of one track, sorted by time, with the parts that a page replaced or removed.

use std::collections::BTreeMap;

use super::setup::Setup;

/// Longest gap between two frames that still counts as no gap.
const MAX_TOLERANCE_US: i64 = 1_000_000;
const MIN_TOLERANCE_US: i64 = 40_000;
/// Time before the first frame in which playback from the start shows that frame.
const START_SLACK_US: i64 = 1_000_000;

/// One encoded frame. Times are microseconds on the page's timeline.
#[derive(Debug, Clone)]
pub(super) struct Frame {
    pub(super) pts: i64,
    pub(super) dts: i64,
    pub(super) duration: i64,
    /// Decodes without other frames.
    pub(super) sync: bool,
    /// Padding at the end of a sound packet, in microseconds.
    pub(super) padding: i64,
    pub(super) bytes: Vec<u8>,
}

impl Frame {
    pub(super) fn end(&self) -> i64 {
        self.pts.saturating_add(self.duration)
    }
}

/// A frame that decodes alone, and the frames after it that need it, in decode order.
#[derive(Debug)]
pub(super) struct Group {
    /// Number of the group. A group that replaces another at the same time has a new one.
    pub(super) serial: u64,
    pub(super) setup: Setup,
    pub(super) frames: Vec<Frame>,
    pub(super) end: i64,
}

impl Group {
    fn measure(&mut self) {
        self.end = self.frames.iter().map(Frame::end).max().unwrap_or(0);
    }
}

/// Place where the next frame of an append goes.
#[derive(Debug, Clone, Copy)]
struct Open {
    key: i64,
    serial: u64,
    len: usize,
}

/// All frames of a track.
#[derive(Debug, Default)]
pub(super) struct FrameStore {
    groups: BTreeMap<i64, Group>,
    next_serial: u64,
    open: Option<Open>,
    bytes: usize,
    longest: i64,
}

impl FrameStore {
    pub(super) fn tolerance(&self) -> i64 {
        self.longest
            .saturating_mul(2)
            .clamp(MIN_TOLERANCE_US, MAX_TOLERANCE_US)
    }

    /// End the present run of frames. The next one must decode alone.
    pub(super) fn close_run(&mut self) {
        self.open = None;
    }

    /// Add `frame` after the previous one. Return `false` for a frame that lacks the frames it
    /// needs.
    pub(super) fn add(&mut self, frame: Frame, setup: &Setup) -> bool {
        let place = self.open.filter(|open| {
            self.groups
                .get(&open.key)
                .is_some_and(|group| group.serial == open.serial && group.frames.len() == open.len)
        });
        if !frame.sync && place.is_none() {
            self.open = None;
            return false;
        }
        self.bytes += frame.bytes.len();
        self.longest = self.longest.max(frame.duration.min(MAX_TOLERANCE_US));
        if let Some(open) = place.filter(|_| !frame.sync) {
            if let Some(group) = self.groups.get_mut(&open.key) {
                group.end = group.end.max(frame.end());
                group.frames.push(frame);
            }
            self.open = Some(Open {
                len: open.len + 1,
                ..open
            });
            return true;
        }
        self.next_serial += 1;
        let key = frame.pts;
        self.open = Some(Open {
            key,
            serial: self.next_serial,
            len: 1,
        });
        let replaced = self.groups.insert(
            key,
            Group {
                serial: self.next_serial,
                setup: setup.clone(),
                end: frame.end(),
                frames: vec![frame],
            },
        );
        self.forget(replaced.map(|group| group.frames).unwrap_or_default());
        true
    }

    fn forget(&mut self, frames: Vec<Frame>) {
        let bytes: usize = frames.iter().map(|frame| frame.bytes.len()).sum();
        self.bytes = self.bytes.saturating_sub(bytes);
    }

    /// Remove the frames that start in `from..to`, and those that need them.
    pub(super) fn remove(&mut self, from: i64, to: i64) {
        if from >= to {
            return;
        }
        let mut touched = Vec::new();
        for (key, group) in self.groups.range(..to).rev() {
            if group.end <= from {
                break;
            }
            touched.push(*key);
        }
        for key in touched {
            let Some(group) = self.groups.get_mut(&key) else {
                continue;
            };
            let cut = group
                .frames
                .iter()
                .position(|frame| (from..to).contains(&frame.pts));
            let Some(cut) = cut else {
                continue;
            };
            let removed = group.frames.split_off(cut);
            group.measure();
            if cut == 0 {
                self.groups.remove(&key);
            }
            self.forget(removed);
        }
    }

    /// Start of the first group at `time` or later.
    pub(super) fn group_start_from(&self, time: i64) -> Option<i64> {
        self.groups.range(time..).next().map(|(key, _)| *key)
    }

    /// Remove whole groups that end before `time`, the earliest first, until at most `limit`
    /// bytes are left.
    pub(super) fn shrink(&mut self, limit: usize, time: i64) {
        while self.bytes > limit {
            let Some(entry) = self
                .groups
                .first_entry()
                .filter(|entry| entry.get().end < time)
            else {
                return;
            };
            let frames = entry.remove().frames;
            self.forget(frames);
        }
    }

    /// Bytes of the groups that [`Self::shrink`] keeps for `time`.
    pub(super) fn bytes_from(&self, time: i64) -> usize {
        self.groups
            .values()
            .rev()
            .take_while(|group| group.end >= time)
            .flat_map(|group| &group.frames)
            .map(|frame| frame.bytes.len())
            .sum()
    }

    /// Parts of the timeline with frames, in order.
    pub(super) fn ranges(&self) -> Vec<(i64, i64)> {
        let tolerance = self.tolerance();
        let mut ranges: Vec<(i64, i64)> = Vec::new();
        for (key, group) in &self.groups {
            // Pictures shown before the first frame of their group belong to the group before.
            match ranges.last_mut() {
                Some(last) if *key <= last.1.saturating_add(tolerance) => {
                    last.1 = last.1.max(group.end);
                }
                _ => ranges.push((*key, group.end)),
            }
        }
        ranges
    }

    /// Start of the group that shows `time`, when its frames are here.
    pub(super) fn group_at(&self, time: i64) -> Option<i64> {
        match self.groups.range(..=time).next_back() {
            Some((key, group)) if time < group.end.saturating_add(self.tolerance()) => Some(*key),
            // The next group can begin a little after `time`.
            Some(_) => self
                .group_start_from(time)
                .filter(|key| *key <= time.saturating_add(self.tolerance())),
            // A stream can begin a little after 0.
            None => self
                .groups
                .first_key_value()
                .map(|(key, _)| *key)
                .filter(|key| {
                    let slack = if time < START_SLACK_US {
                        START_SLACK_US
                    } else {
                        self.tolerance()
                    };
                    *key <= time.saturating_add(slack)
                }),
        }
    }

    pub(super) fn group(&self, key: i64) -> Option<&Group> {
        self.groups.get(&key)
    }

    /// The first group after `key`.
    pub(super) fn group_after(&self, key: i64) -> Option<(i64, &Group)> {
        self.groups
            .range(key.checked_add(1)?..)
            .next()
            .map(|(key, group)| (*key, group))
    }

    /// `true` when nothing follows `time`.
    pub(super) fn ends_by(&self, time: i64) -> bool {
        self.groups
            .last_key_value()
            .is_none_or(|(_, group)| group.end <= time)
    }
}
