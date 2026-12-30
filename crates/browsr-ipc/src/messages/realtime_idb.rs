//! Bounded `rkyv` + `bytecheck` wire types for WebSocket realtime messaging and
//! IndexedDB persistence across the host/renderer IPC boundary.

use crate::media_stream_wire::{WireStreamOrder, WireStreamState};
use crate::media_wire::{WireMediaInfo, WireMediaPicture, WireSoundStart};

/// Maximum number of outbound WebSocket/realtime commands emitted in a single `TickFrameResult`.
pub const MAX_REALTIME_COMMANDS_PER_TICK: usize = 64;

/// Maximum number of IndexedDB mutation operations carried in a single renderer reply.
pub const MAX_IDB_OPS_PER_REPLY: usize = 128;

/// Maximum number of IndexedDB databases seeded in a single navigation command.
pub const MAX_IDB_SEED_DBS: usize = 32;

/// Host-to-renderer realtime event delivered for a frame-owned WebSocket connection.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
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
        /// Position on the timeline that a person hears now, in microseconds. `None` when the
        /// player has no sound to follow: it ended, cannot play, or no sound device is there.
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

/// Place a media player reads its file from.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum WireMediaSource {
    /// Absolute `http://` or `https://` address.
    Url(String),
    /// Whole file, for `blob:` and `data:` addresses.
    Bytes(Vec<u8>),
    /// Data that the page appends with [`WireRealtimeCommand::MediaStream`].
    Stream,
}

/// How the sound of a media player plays.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireMediaSound {
    /// Number of the start. Reports about this sound repeat it.
    pub run: u32,
    /// Begin at this position and speed. `None` changes only the volume.
    pub start: Option<WireSoundStart>,
    /// `true` when the page's clock waits for the first sound. Otherwise the clock runs already,
    /// and the sound joins it.
    pub clock_waits: bool,
    /// Volume in thousandths of the full one.
    pub volume_milli: u32,
}

/// Renderer-to-host command requesting a WebSocket lifecycle or send action.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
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
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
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
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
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
