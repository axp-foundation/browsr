//! Orders for media that a page appends in pieces, and the answers.

/// Lowest number that means "no limit" for [`WireAppendRules::until_us`].
pub const NO_APPEND_LIMIT_US: i64 = i64::MAX;

/// Most ranges of one [`WireStreamState`].
pub const MAX_STREAM_RANGES: usize = 1024;

/// How appended frames get their place on the timeline.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireAppendRules {
    /// Time added to every time stamp, in microseconds.
    pub offset_us: i64,
    /// Frames before this time are dropped.
    pub from_us: i64,
    /// Frames after this time are dropped.
    pub until_us: i64,
    /// `true` when each append follows the one before, whatever its time stamps say.
    pub sequence: bool,
    /// Time at which the next frame of a sequence starts.
    pub group_start_us: Option<i64>,
}

/// One order for a buffer of a media stream.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum WireStreamWork {
    /// Create the buffer for this media type.
    Add {
        /// Type, such as `video/mp4; codecs="avc1.640028"`.
        mime: String,
    },
    /// Take data of another media type from now on. The frames stay.
    Change {
        /// The new type.
        mime: String,
    },
    /// Remove the buffer with its frames.
    Drop,
    /// Parse and keep these bytes.
    Append {
        /// Next bytes of the stream.
        bytes: Vec<u8>,
        /// Place of the frames. `None` for the next piece of the same append.
        rules: Option<WireAppendRules>,
        /// Position of the playback in microseconds. Frames before it can go when space runs out.
        play_us: u64,
    },
    /// Forget a segment that arrived in part.
    Abort,
    /// Remove the frames of a time range.
    Remove {
        /// Start in microseconds.
        from_us: i64,
        /// End in microseconds.
        until_us: i64,
    },
    /// Give space back by dropping frames that played already.
    Shrink {
        /// Position of the playback in microseconds.
        play_us: u64,
        /// Bytes that need space.
        room: u64,
    },
    /// Say whether more data can follow.
    End {
        /// `true` when the stream is complete.
        ended: bool,
    },
}

/// An order with its buffer.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireStreamOrder {
    /// Number of the buffer that the page picks.
    pub buffer: u32,
    /// What to do.
    pub work: WireStreamWork,
}

/// Facts of the track data that an append brought.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireStreamInit {
    /// Length that the track data names, in microseconds.
    pub duration_us: Option<u64>,
    /// Size of the pictures on screen, when the buffer has pictures.
    pub picture_size: Option<(u32, u32)>,
    /// `true` when the buffer has sound.
    pub has_audio: bool,
}

/// State of a buffer after an order.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireStreamState {
    /// Number of the buffer.
    pub buffer: u32,
    /// Reason why the order did not work.
    pub error: Option<String>,
    /// The last track data that the order brought.
    pub init: Option<WireStreamInit>,
    /// Parts of the timeline with data, in microseconds, in order.
    pub ranges: Vec<(u64, u64)>,
    /// Bytes of the frames that must stay, because they did not play yet.
    pub bytes: u64,
    /// Time added to time stamps from now on. A sequence sets it itself.
    pub offset_us: i64,
}

impl WireStreamState {
    /// Check that the ranges are in order and within the limit.
    #[must_use]
    pub fn is_consistent(&self) -> bool {
        self.ranges.len() <= MAX_STREAM_RANGES
            && self.ranges.iter().all(|(start, end)| start <= end)
            && self.ranges.is_sorted_by(|a, b| a.1 <= b.0)
    }
}
