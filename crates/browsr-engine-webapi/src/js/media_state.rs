//! State of `<video>` and `<audio>` elements, and the media types this browser plays.

use std::collections::{BTreeSet, HashMap, VecDeque};

use browsr_proto::{WireMediaInfo, WireMediaPicture, WireRealtimeCommand};
use ecmar::Vm;

use crate::js::element::ElementHandle;
use crate::js::media_sound::PlayerSound;

pub(crate) const NETWORK_EMPTY: u32 = 0;
pub(crate) const NETWORK_IDLE: u32 = 1;
pub(crate) const NETWORK_LOADING: u32 = 2;
pub(crate) const NETWORK_NO_SOURCE: u32 = 3;
pub(crate) const HAVE_NOTHING: u32 = 0;
pub(crate) const HAVE_METADATA: u32 = 1;
pub(crate) const HAVE_CURRENT_DATA: u32 = 2;
pub(crate) const HAVE_FUTURE_DATA: u32 = 3;
pub(crate) const HAVE_ENOUGH_DATA: u32 = 4;

/// Identity of a media element. A slot alone repeats across documents and over time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct MediaKey {
    pub(crate) doc_id: Option<u32>,
    /// DOM slot index of the video element.
    pub slot: u32,
    pub(crate) generation: u32,
}

impl MediaKey {
    pub(crate) fn of(handle: &ElementHandle) -> Self {
        Self {
            doc_id: handle.doc_id,
            slot: handle.slot,
            generation: handle.generation,
        }
    }

    pub(crate) fn handle(self) -> ElementHandle {
        ElementHandle {
            slot: self.slot,
            generation: self.generation,
            doc_id: self.doc_id,
        }
    }
}

/// Where the media data of an element comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum MediaFeed {
    /// Nothing selected yet.
    #[default]
    None,
    /// A file that a player decodes.
    File,
    /// A `MediaSource` that the page fills.
    Stream,
    /// An object in `srcObject`. It shows no pictures.
    Object,
}

/// Data that the `MediaSource` of an element has.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct StreamView {
    /// Parts of the timeline with data for all tracks, in microseconds.
    pub(crate) ranges: Vec<(u64, u64)>,
    /// No more data follows.
    pub(crate) ended: bool,
    pub(crate) live_seekable: Option<(f64, f64)>,
}

/// Decoder of one element in the host.
#[derive(Debug, Clone, Default)]
pub(crate) struct MediaPlayer {
    pub(crate) id: u64,
    pub(crate) info: Option<WireMediaInfo>,
    /// Time in microseconds of the request that has no answer yet.
    pub(crate) asked_us: Option<u64>,
    /// The next answer belongs to a time from before a seek.
    pub(crate) skip_answer: bool,
    /// Picture that waits for its time.
    pub(crate) ready: Option<WireMediaPicture>,
    /// Start of the picture after the one on screen. `None` in the inner value at the end.
    pub(crate) shown_until: Option<Option<u64>>,
    /// The asked or ready picture is the first one of the next round of a loop.
    pub(crate) next_round: bool,
    /// The element shows pictures of the file. Without them the clock needs only the file.
    pub(crate) pictures: bool,
    /// The stream had no picture for the last request. New data clears this.
    pub(crate) starved: bool,
    /// The stream had data for a position at least once.
    pub(crate) had_data: bool,
    /// Playback went on without pictures because nobody saw the box.
    pub(crate) unseen: bool,
    pub(crate) sound: PlayerSound,
}

/// Pictures of one file that went to the screen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ShownFrames {
    pub(crate) shown: u32,
    /// Pictures that a late decoder skipped.
    pub(crate) dropped: u32,
    /// Picture that the frame callbacks do not know yet: start in microseconds, width, height.
    pub(crate) news: Option<(u64, u32, u32)>,
}

/// Per-element state for `<video>` and `<audio>` nodes.
#[derive(Debug, Clone)]
pub(crate) struct MediaElementState {
    pub(crate) feed: MediaFeed,
    /// `src` attribute at the last selection.
    pub(crate) selected_src: Option<String>,
    /// `<source>` children already tried.
    pub(crate) tried_sources: usize,
    pub(crate) current_src: String,
    pub(crate) paused: bool,
    pub(crate) ended: bool,
    pub(crate) seeking: bool,
    /// Playback stopped because the next picture is late.
    pub(crate) stalled: bool,
    /// Playback ran at least once, so the poster is gone.
    pub(crate) started: bool,
    /// The `autoplay` attribute can still start playback.
    pub(crate) can_autoplay: bool,
    /// `play()` or a seek asked for data although `preload` is `none`.
    pub(crate) wants_data: bool,
    pub(crate) was_connected: bool,
    pub(crate) muted: bool,
    pub(crate) volume: f64,
    pub(crate) default_playback_rate: f64,
    pub(crate) playback_rate: f64,
    pub(crate) keep_pitch: bool,
    pub(crate) current_time: f64,
    pub(crate) duration: f64,
    pub(crate) ready_state: u32,
    pub(crate) network_state: u32,
    pub(crate) video_width: u32,
    pub(crate) video_height: u32,
    pub(crate) has_audio: bool,
    pub(crate) metadata_loaded: bool,
    /// `MediaError` code and message.
    pub(crate) error: Option<(u32, String)>,
    pub(crate) player: Option<MediaPlayer>,
    pub(crate) stream: StreamView,
    pub(crate) frames: ShownFrames,
    /// Page time of the last clock step in milliseconds.
    pub(crate) last_step_ms: Option<f64>,
    pub(crate) last_timeupdate_ms: f64,
    /// Events that the next media turn dispatches.
    pub(crate) events: VecDeque<&'static str>,
}

impl Default for MediaElementState {
    fn default() -> Self {
        Self {
            feed: MediaFeed::None,
            selected_src: None,
            tried_sources: 0,
            current_src: String::new(),
            paused: true,
            ended: false,
            seeking: false,
            stalled: false,
            started: false,
            can_autoplay: true,
            wants_data: false,
            was_connected: false,
            muted: false,
            volume: 1.0,
            default_playback_rate: 1.0,
            playback_rate: 1.0,
            keep_pitch: true,
            current_time: 0.0,
            duration: f64::NAN,
            ready_state: HAVE_NOTHING,
            network_state: NETWORK_EMPTY,
            video_width: 0,
            video_height: 0,
            has_audio: false,
            metadata_loaded: false,
            error: None,
            player: None,
            stream: StreamView::default(),
            frames: ShownFrames::default(),
            last_step_ms: None,
            last_timeupdate_ms: 0.0,
            events: VecDeque::new(),
        }
    }
}

impl MediaElementState {
    /// Queue `event` for the next media turn.
    pub(crate) fn queue(&mut self, event: &'static str) {
        const MAX_QUEUED_EVENTS: usize = 256;
        if self.events.len() < MAX_QUEUED_EVENTS {
            self.events.push_back(event);
        }
    }

    pub(crate) fn current_us(&self) -> u64 {
        (self.current_time.max(0.0) * 1e6).round() as u64
    }
}

/// One picture request, before the layout names its size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaShowRequest {
    /// Player identifier.
    pub player_id: u64,
    /// Presentation timestamp in microseconds.
    pub time_us: u64,
    /// Owning document identifier (`None` = top frame).
    pub doc_id: Option<u32>,
    /// DOM slot index of the video element.
    pub slot: u32,
    /// Size of the video on screen without scaling.
    pub natural: (u32, u32),
}

/// New content of a video box. `None` brings the poster back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoBoxUpdate {
    /// Owning document identifier (`None` = top frame).
    pub doc_id: Option<u32>,
    /// DOM slot index of the video element.
    pub slot: u32,
    /// Decoded frame `(width, height, rgba)`, or `None` to restore the poster.
    pub picture: Option<(u32, u32, Vec<u8>)>,
}

/// What the media elements of a page did in one turn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaTurnOutput {
    /// Pending frame show requests emitted during the turn.
    pub shows: Vec<MediaShowRequest>,
    /// Video box image updates emitted during the turn.
    pub boxes: Vec<VideoBoxUpdate>,
}

/// Realm-scoped storage for media element states and `MediaSource` object URLs.
#[derive(Default)]
pub(crate) struct MediaStore {
    pub(crate) elements: HashMap<MediaKey, MediaElementState>,
    pub(crate) output: MediaTurnOutput,
    /// Slots of the page's videos that nobody sees now.
    pub(crate) out_of_view: BTreeSet<u32>,
    /// Commands for the host that no turn has sent yet.
    pub(crate) commands: VecDeque<WireRealtimeCommand>,
    /// `<source>` elements that wait for their `error` event.
    pub(crate) failed_sources: Vec<ElementHandle>,
    /// Milliseconds until a playing element needs a turn.
    pub(crate) next_due_ms: Option<u64>,
    pub(crate) next_url_id: u64,
}

/// Insert a fresh [`MediaStore`] into `vm`.
pub(crate) fn install_media_store(vm: &mut Vm) {
    crate::js::ecmar_rt::init_vm_data(vm, MediaStore::default());
}
