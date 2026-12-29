//! Bidirectional `From` conversions between `browsr-proto` `serde`-only media,
//! realtime WebSocket, and IndexedDB wire DTOs and `browsr-ipc` `rkyv` types.

use browsr_proto as p;

use crate::{
    WireIdbDbSeed, WireIdbOp, WireMediaInfo, WireMediaPicture, WireMediaSource,
    WireRealtimeCommand, WireRealtimeEvent,
};

impl From<p::WireMediaInfo> for WireMediaInfo {
    fn from(v: p::WireMediaInfo) -> Self {
        Self {
            duration_us: v.duration_us,
            width: v.width,
            height: v.height,
            has_audio: v.has_audio,
        }
    }
}

impl From<WireMediaInfo> for p::WireMediaInfo {
    fn from(v: WireMediaInfo) -> Self {
        Self {
            duration_us: v.duration_us,
            width: v.width,
            height: v.height,
            has_audio: v.has_audio,
        }
    }
}

impl From<p::WireMediaPicture> for WireMediaPicture {
    fn from(v: p::WireMediaPicture) -> Self {
        Self {
            start_us: v.start_us,
            next_us: v.next_us,
            width: v.width,
            height: v.height,
            rgba: v.rgba,
        }
    }
}

impl From<WireMediaPicture> for p::WireMediaPicture {
    fn from(v: WireMediaPicture) -> Self {
        Self {
            start_us: v.start_us,
            next_us: v.next_us,
            width: v.width,
            height: v.height,
            rgba: v.rgba,
        }
    }
}

impl From<p::WireMediaSource> for WireMediaSource {
    fn from(v: p::WireMediaSource) -> Self {
        match v {
            p::WireMediaSource::Url(s) => Self::Url(s),
            p::WireMediaSource::Bytes(b) => Self::Bytes(b),
        }
    }
}

impl From<WireMediaSource> for p::WireMediaSource {
    fn from(v: WireMediaSource) -> Self {
        match v {
            WireMediaSource::Url(s) => Self::Url(s),
            WireMediaSource::Bytes(b) => Self::Bytes(b),
        }
    }
}

impl From<p::WireRealtimeEvent> for WireRealtimeEvent {
    fn from(v: p::WireRealtimeEvent) -> Self {
        match v {
            p::WireRealtimeEvent::WsOpened { ws_id, protocol } => {
                Self::WsOpened { ws_id, protocol }
            }
            p::WireRealtimeEvent::WsMessageText { ws_id, text } => {
                Self::WsMessageText { ws_id, text }
            }
            p::WireRealtimeEvent::WsMessageBinary { ws_id, data } => {
                Self::WsMessageBinary { ws_id, data }
            }
            p::WireRealtimeEvent::WsClosed {
                ws_id,
                code,
                reason,
                was_clean,
            } => Self::WsClosed {
                ws_id,
                code,
                reason,
                was_clean,
            },
            p::WireRealtimeEvent::WsError { ws_id, message } => Self::WsError { ws_id, message },
            p::WireRealtimeEvent::MediaOpened { player_id, info } => Self::MediaOpened {
                player_id,
                info: info.into(),
            },
            p::WireRealtimeEvent::MediaPicture { player_id, picture } => Self::MediaPicture {
                player_id,
                picture: picture.into(),
            },
            p::WireRealtimeEvent::MediaFailed {
                player_id,
                network,
                message,
            } => Self::MediaFailed {
                player_id,
                network,
                message,
            },
        }
    }
}

impl From<WireRealtimeEvent> for p::WireRealtimeEvent {
    fn from(v: WireRealtimeEvent) -> Self {
        match v {
            WireRealtimeEvent::WsOpened { ws_id, protocol } => Self::WsOpened { ws_id, protocol },
            WireRealtimeEvent::WsMessageText { ws_id, text } => Self::WsMessageText { ws_id, text },
            WireRealtimeEvent::WsMessageBinary { ws_id, data } => {
                Self::WsMessageBinary { ws_id, data }
            }
            WireRealtimeEvent::WsClosed {
                ws_id,
                code,
                reason,
                was_clean,
            } => Self::WsClosed {
                ws_id,
                code,
                reason,
                was_clean,
            },
            WireRealtimeEvent::WsError { ws_id, message } => Self::WsError { ws_id, message },
            WireRealtimeEvent::MediaOpened { player_id, info } => Self::MediaOpened {
                player_id,
                info: info.into(),
            },
            WireRealtimeEvent::MediaPicture { player_id, picture } => Self::MediaPicture {
                player_id,
                picture: picture.into(),
            },
            WireRealtimeEvent::MediaFailed {
                player_id,
                network,
                message,
            } => Self::MediaFailed {
                player_id,
                network,
                message,
            },
        }
    }
}

impl From<p::WireRealtimeCommand> for WireRealtimeCommand {
    fn from(v: p::WireRealtimeCommand) -> Self {
        match v {
            p::WireRealtimeCommand::WsOpen {
                ws_id,
                url,
                protocols,
            } => Self::WsOpen {
                ws_id,
                url,
                protocols,
            },
            p::WireRealtimeCommand::WsSendText { ws_id, text } => Self::WsSendText { ws_id, text },
            p::WireRealtimeCommand::WsSendBinary { ws_id, data } => {
                Self::WsSendBinary { ws_id, data }
            }
            p::WireRealtimeCommand::WsClose {
                ws_id,
                code,
                reason,
            } => Self::WsClose {
                ws_id,
                code,
                reason,
            },
            p::WireRealtimeCommand::MediaOpen { player_id, source } => Self::MediaOpen {
                player_id,
                source: source.into(),
            },
            p::WireRealtimeCommand::MediaShow {
                player_id,
                time_us,
                max_width,
                max_height,
            } => Self::MediaShow {
                player_id,
                time_us,
                max_width,
                max_height,
            },
            p::WireRealtimeCommand::MediaClose { player_id } => Self::MediaClose { player_id },
        }
    }
}

impl From<WireRealtimeCommand> for p::WireRealtimeCommand {
    fn from(v: WireRealtimeCommand) -> Self {
        match v {
            WireRealtimeCommand::WsOpen {
                ws_id,
                url,
                protocols,
            } => Self::WsOpen {
                ws_id,
                url,
                protocols,
            },
            WireRealtimeCommand::WsSendText { ws_id, text } => Self::WsSendText { ws_id, text },
            WireRealtimeCommand::WsSendBinary { ws_id, data } => Self::WsSendBinary { ws_id, data },
            WireRealtimeCommand::WsClose {
                ws_id,
                code,
                reason,
            } => Self::WsClose {
                ws_id,
                code,
                reason,
            },
            WireRealtimeCommand::MediaOpen { player_id, source } => Self::MediaOpen {
                player_id,
                source: source.into(),
            },
            WireRealtimeCommand::MediaShow {
                player_id,
                time_us,
                max_width,
                max_height,
            } => Self::MediaShow {
                player_id,
                time_us,
                max_width,
                max_height,
            },
            WireRealtimeCommand::MediaClose { player_id } => Self::MediaClose { player_id },
        }
    }
}

impl From<p::WireIdbDbSeed> for WireIdbDbSeed {
    fn from(v: p::WireIdbDbSeed) -> Self {
        Self {
            name: v.name,
            version: v.version,
            stores: v.stores,
            records: v.records,
        }
    }
}

impl From<WireIdbDbSeed> for p::WireIdbDbSeed {
    fn from(v: WireIdbDbSeed) -> Self {
        Self {
            name: v.name,
            version: v.version,
            stores: v.stores,
            records: v.records,
        }
    }
}

impl From<p::WireIdbOp> for WireIdbOp {
    fn from(v: p::WireIdbOp) -> Self {
        match v {
            p::WireIdbOp::OpenDb { name, version } => Self::OpenDb { name, version },
            p::WireIdbOp::DeleteDb { name } => Self::DeleteDb { name },
            p::WireIdbOp::CreateStore {
                db,
                store,
                schema_json,
            } => Self::CreateStore {
                db,
                store,
                schema_json,
            },
            p::WireIdbOp::Put {
                db,
                store,
                key,
                value,
            } => Self::Put {
                db,
                store,
                key,
                value,
            },
            p::WireIdbOp::Delete { db, store, key } => Self::Delete { db, store, key },
            p::WireIdbOp::ClearStore { db, store } => Self::ClearStore { db, store },
        }
    }
}

impl From<WireIdbOp> for p::WireIdbOp {
    fn from(v: WireIdbOp) -> Self {
        match v {
            WireIdbOp::OpenDb { name, version } => Self::OpenDb { name, version },
            WireIdbOp::DeleteDb { name } => Self::DeleteDb { name },
            WireIdbOp::CreateStore {
                db,
                store,
                schema_json,
            } => Self::CreateStore {
                db,
                store,
                schema_json,
            },
            WireIdbOp::Put {
                db,
                store,
                key,
                value,
            } => Self::Put {
                db,
                store,
                key,
                value,
            },
            WireIdbOp::Delete { db, store, key } => Self::Delete { db, store, key },
            WireIdbOp::ClearStore { db, store } => Self::ClearStore { db, store },
        }
    }
}
