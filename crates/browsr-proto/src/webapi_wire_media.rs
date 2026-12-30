//! Pure `serde`-only media, realtime WebSocket, and IndexedDB wire DTOs
//! shared with `browsr-engine-webapi` without pulling `rkyv` into `browsr-proto`.

use serde::{Deserialize, Serialize};

use crate::webapi_wire::MAX_MEDIA_PICTURE_BYTES;

/// Maximum decoded pixel payload size in bytes for a single media frame.
pub const MAX_SOUND_BLOCK_FRAMES: u32 = 24_000;

/// Lowest number that means "no limit" for [`WireAppendRules::until_us`].
pub const NO_APPEND_LIMIT_US: i64 = i64::MAX;

/// Most ranges of one [`WireStreamState`].
pub const MAX_STREAM_RANGES: usize = 1024;

/// Position and speed of sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSoundStart {
    /// Position on the timeline in microseconds.
    pub time_us: u64,
    /// Playback speed in thousandths.
    pub speed_milli: u32,
    /// `true` when another speed keeps the pitch.
    pub keep_pitch: bool,
}

/// Sound that follows the previous block without a gap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSoundBlock {
    /// Interleaved stereo samples at 48 kHz.
    pub samples: Vec<i16>,
    /// `true` when no sound follows.
    pub ended: bool,
}

impl WireSoundBlock {
    /// Check that the block holds whole frames within the limit.
    #[must_use]
    pub fn is_consistent(&self) -> bool {
        self.samples.len().is_multiple_of(2)
            && self.samples.len() / 2 <= MAX_SOUND_BLOCK_FRAMES as usize
    }
}

/// How the sound of a media player plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireMediaSound {
    /// Number of the start. Reports about this sound repeat it.
    pub run: u32,
    /// Begin at this position and speed. `None` changes only the volume.
    pub start: Option<WireSoundStart>,
    /// `true` when the page's clock waits for the first sound.
    pub clock_waits: bool,
    /// Volume in thousandths of the full one.
    pub volume_milli: u32,
}

/// How appended frames get their place on the timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
        /// Position of the playback in microseconds.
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireStreamOrder {
    /// Number of the buffer that the page picks.
    pub buffer: u32,
    /// What to do.
    pub work: WireStreamWork,
}

/// Facts of the track data that an append brought.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireStreamInit {
    /// Length that the track data names, in microseconds.
    pub duration_us: Option<u64>,
    /// Size of the pictures on screen, when the buffer has pictures.
    pub picture_size: Option<(u32, u32)>,
    /// `true` when the buffer has sound.
    pub has_audio: bool,
}

/// State of a buffer after an order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

/// Facts about an opened media file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireMediaInfo {
    /// Length in microseconds.
    pub duration_us: u64,
    /// Width on screen in pixels.
    pub width: u32,
    /// Height on screen in pixels.
    pub height: u32,
    /// `true` when the file also holds sound.
    pub has_audio: bool,
}

/// One decoded picture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireMediaPicture {
    /// Time at which the picture appears, in microseconds.
    pub start_us: u64,
    /// Time at which the next picture appears. `None` for the last one.
    pub next_us: Option<u64>,
    /// Width of `rgba` in pixels.
    pub width: u32,
    /// Height of `rgba` in pixels.
    pub height: u32,
    /// Intrinsic width of the picture before scaling, in pixels.
    pub natural_width: u32,
    /// Intrinsic height of the picture before scaling, in pixels.
    pub natural_height: u32,
    /// Pixels as RGBA, four bytes each, without padding.
    pub rgba: Vec<u8>,
}

impl WireMediaPicture {
    /// Check that the pixel data fits the size and the size fits the limit.
    #[must_use]
    pub fn is_consistent(&self) -> bool {
        let pixels = u64::from(self.width) * u64::from(self.height);
        pixels > 0
            && pixels.saturating_mul(4) <= MAX_MEDIA_PICTURE_BYTES as u64
            && self.rgba.len() as u64 == pixels * 4
    }
}

/// Place a media player reads its file from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WireMediaSource {
    /// Absolute `http://` or `https://` address.
    Url(String),
    /// Whole file, for `blob:` and `data:` addresses.
    Bytes(Vec<u8>),
    /// Data that the page appends with [`WireRealtimeCommand::MediaStream`].
    Stream,
}

/// Host-to-renderer realtime event delivered for a frame-owned WebSocket or media player.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WireRealtimeEvent {
    /// Connection completed the WebSocket opening handshake.
    WsOpened {
        /// Frame-scoped WebSocket identifier.
        ws_id: u64,
        /// Negotiated subprotocol, or empty string when none was selected.
        protocol: String,
    },
    /// Inbound UTF-8 text message frame received from the peer.
    WsMessageText {
        /// Frame-scoped WebSocket identifier.
        ws_id: u64,
        /// Decoded UTF-8 message payload.
        text: String,
    },
    /// Inbound binary message frame received from the peer.
    WsMessageBinary {
        /// Frame-scoped WebSocket identifier.
        ws_id: u64,
        /// Raw binary message payload bytes.
        data: Vec<u8>,
    },
    /// Connection closed by the peer or host transport.
    WsClosed {
        /// Frame-scoped WebSocket identifier.
        ws_id: u64,
        /// WebSocket close status code.
        code: u16,
        /// UTF-8 close reason phrase.
        reason: String,
        /// `true` when the closing handshake completed cleanly.
        was_clean: bool,
    },
    /// Transport or protocol error occurred on the WebSocket connection.
    WsError {
        /// Frame-scoped WebSocket identifier.
        ws_id: u64,
        /// Human-readable error detail.
        message: String,
    },
    /// The file of a media player opened.
    MediaOpened {
        /// Player identifier.
        player_id: u64,
        /// Facts about the file.
        info: WireMediaInfo,
    },
    /// Answer to [`WireRealtimeCommand::MediaShow`].
    MediaPicture {
        /// Player identifier.
        player_id: u64,
        /// Picture on screen at the requested time.
        picture: WireMediaPicture,
    },
    /// The page did not append the picture that it asked for yet.
    MediaNoPicture {
        /// Player identifier.
        player_id: u64,
    },
    /// Answer to [`WireRealtimeCommand::MediaStream`].
    MediaStream {
        /// Player identifier.
        player_id: u64,
        /// State of the buffer after the order.
        state: WireStreamState,
    },
    /// Where the sound of a player is.
    MediaSound {
        /// Player identifier.
        player_id: u64,
        /// [`WireMediaSound::run`] of the sound.
        run: u32,
        /// Position on the timeline that a person hears now, in microseconds.
        time_us: Option<u64>,
    },
    /// The player ended because its file cannot load or decode.
    MediaFailed {
        /// Player identifier.
        player_id: u64,
        /// `true` when the file did not load. `false` when it does not decode.
        network: bool,
        /// Reason for logs.
        message: String,
    },
}

/// Renderer-to-host command requesting a WebSocket lifecycle, send, or media action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WireRealtimeCommand {
    /// Open a new WebSocket connection for the current frame.
    WsOpen {
        /// Renderer-assigned frame-scoped WebSocket identifier.
        ws_id: u64,
        /// Target `ws://` or `wss://` URL string.
        url: String,
        /// Requested subprotocols in preference order.
        protocols: Vec<String>,
    },
    /// Send a UTF-8 text message frame on an open WebSocket connection.
    WsSendText {
        /// Frame-scoped WebSocket identifier.
        ws_id: u64,
        /// UTF-8 message payload to transmit.
        text: String,
    },
    /// Send a binary message frame on an open WebSocket connection.
    WsSendBinary {
        /// Frame-scoped WebSocket identifier.
        ws_id: u64,
        /// Raw binary message payload bytes to transmit.
        data: Vec<u8>,
    },
    /// Initiate a WebSocket closing handshake.
    WsClose {
        /// Frame-scoped WebSocket identifier.
        ws_id: u64,
        /// Optional close status code.
        code: Option<u16>,
        /// UTF-8 close reason phrase.
        reason: String,
    },
    /// Start a media player.
    MediaOpen {
        /// Player identifier that the renderer picks.
        player_id: u64,
        /// File to play.
        source: WireMediaSource,
    },
    /// Change the stream of a player that plays [`WireMediaSource::Stream`].
    MediaStream {
        /// Player identifier.
        player_id: u64,
        /// What to do with which buffer.
        order: WireStreamOrder,
    },
    /// Decode the picture on screen at `time_us`.
    MediaShow {
        /// Player identifier.
        player_id: u64,
        /// Position on the timeline in microseconds.
        time_us: u64,
        /// Largest useful picture width in pixels.
        max_width: u32,
        /// Largest useful picture height in pixels.
        max_height: u32,
    },
    /// Play, change, or stop the sound of a media player.
    MediaSound {
        /// Player identifier.
        player_id: u64,
        /// `None` stops the sound.
        sound: Option<WireMediaSound>,
    },
    /// End a media player.
    MediaClose {
        /// Player identifier.
        player_id: u64,
    },
}

/// Snapshot of a single IndexedDB database seeded into a renderer on navigation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireIdbDbSeed {
    /// Database name scoped to the document origin.
    pub name: String,
    /// Current schema version number.
    pub version: u64,
    /// Object store definitions as `(store_name, schema_json_bytes)`.
    pub stores: Vec<(String, Vec<u8>)>,
    /// Persisted records as `(store_name, encoded_key, serialized_value_bytes)`.
    pub records: Vec<(String, String, Vec<u8>)>,
}

/// Mutation operation against an origin-scoped IndexedDB database emitted by a renderer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WireIdbOp {
    /// Ensure a database exists at least at `version`.
    OpenDb {
        /// Database name.
        name: String,
        /// Target schema version number.
        version: u64,
    },
    /// Delete an entire database and all of its object stores.
    DeleteDb {
        /// Database name.
        name: String,
    },
    /// Create or register an object store schema inside a database.
    CreateStore {
        /// Database name.
        db: String,
        /// Object store name.
        store: String,
        /// Serialized JSON schema bytes describing key path and options.
        schema_json: Vec<u8>,
    },
    /// Insert or overwrite a record in an object store.
    Put {
        /// Database name.
        db: String,
        /// Object store name.
        store: String,
        /// Encoded record key string.
        key: String,
        /// Serialized record value bytes.
        value: Vec<u8>,
    },
    /// Delete a single record by key from an object store.
    Delete {
        /// Database name.
        db: String,
        /// Object store name.
        store: String,
        /// Encoded record key string.
        key: String,
    },
    /// Remove all records from an object store without dropping its schema.
    ClearStore {
        /// Database name.
        db: String,
        /// Object store name.
        store: String,
    },
}
