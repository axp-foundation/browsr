//! Pure `serde`-only media, realtime WebSocket, and IndexedDB wire DTOs
//! shared with `browsr-engine-webapi` without pulling `rkyv` into `browsr-proto`.

use serde::{Deserialize, Serialize};

use crate::webapi_wire::MAX_MEDIA_PICTURE_BYTES;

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
