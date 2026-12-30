//! Bidirectional `From` conversions between `browsr-proto` `serde`-only media,
//! realtime WebSocket, and IndexedDB wire DTOs and `browsr-ipc` `rkyv` types.

use browsr_proto as p;

use crate::{
    WireAppendRules, WireIdbDbSeed, WireIdbOp, WireMediaInfo, WireMediaPicture, WireMediaSound,
    WireMediaSource, WireRealtimeCommand, WireRealtimeEvent, WireSoundBlock, WireSoundStart,
    WireStreamInit, WireStreamOrder, WireStreamState, WireStreamWork,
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
            natural_width: v.natural_width,
            natural_height: v.natural_height,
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
            natural_width: v.natural_width,
            natural_height: v.natural_height,
            rgba: v.rgba,
        }
    }
}

impl From<p::WireMediaSource> for WireMediaSource {
    fn from(v: p::WireMediaSource) -> Self {
        match v {
            p::WireMediaSource::Url(s) => Self::Url(s),
            p::WireMediaSource::Bytes(b) => Self::Bytes(b),
            p::WireMediaSource::Stream => Self::Stream,
        }
    }
}

impl From<WireMediaSource> for p::WireMediaSource {
    fn from(v: WireMediaSource) -> Self {
        match v {
            WireMediaSource::Url(s) => Self::Url(s),
            WireMediaSource::Bytes(b) => Self::Bytes(b),
            WireMediaSource::Stream => Self::Stream,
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
            p::WireRealtimeEvent::MediaNoPicture { player_id } => {
                Self::MediaNoPicture { player_id }
            }
            p::WireRealtimeEvent::MediaStream { player_id, state } => Self::MediaStream {
                player_id,
                state: state.into(),
            },
            p::WireRealtimeEvent::MediaSound {
                player_id,
                run,
                time_us,
            } => Self::MediaSound {
                player_id,
                run,
                time_us,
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
            WireRealtimeEvent::MediaNoPicture { player_id } => Self::MediaNoPicture { player_id },
            WireRealtimeEvent::MediaStream { player_id, state } => Self::MediaStream {
                player_id,
                state: state.into(),
            },
            WireRealtimeEvent::MediaSound {
                player_id,
                run,
                time_us,
            } => Self::MediaSound {
                player_id,
                run,
                time_us,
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
            p::WireRealtimeCommand::MediaStream { player_id, order } => Self::MediaStream {
                player_id,
                order: order.into(),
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
            p::WireRealtimeCommand::MediaSound { player_id, sound } => Self::MediaSound {
                player_id,
                sound: sound.map(Into::into),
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
            WireRealtimeCommand::MediaStream { player_id, order } => Self::MediaStream {
                player_id,
                order: order.into(),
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
            WireRealtimeCommand::MediaSound { player_id, sound } => Self::MediaSound {
                player_id,
                sound: sound.map(Into::into),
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

impl From<p::WireSoundStart> for WireSoundStart {
    fn from(v: p::WireSoundStart) -> Self {
        Self {
            time_us: v.time_us,
            speed_milli: v.speed_milli,
            keep_pitch: v.keep_pitch,
        }
    }
}

impl From<WireSoundStart> for p::WireSoundStart {
    fn from(v: WireSoundStart) -> Self {
        Self {
            time_us: v.time_us,
            speed_milli: v.speed_milli,
            keep_pitch: v.keep_pitch,
        }
    }
}

impl From<p::WireSoundBlock> for WireSoundBlock {
    fn from(v: p::WireSoundBlock) -> Self {
        Self {
            samples: v.samples,
            ended: v.ended,
        }
    }
}

impl From<WireSoundBlock> for p::WireSoundBlock {
    fn from(v: WireSoundBlock) -> Self {
        Self {
            samples: v.samples,
            ended: v.ended,
        }
    }
}

impl From<p::WireMediaSound> for WireMediaSound {
    fn from(v: p::WireMediaSound) -> Self {
        Self {
            run: v.run,
            start: v.start.map(Into::into),
            clock_waits: v.clock_waits,
            volume_milli: v.volume_milli,
        }
    }
}

impl From<WireMediaSound> for p::WireMediaSound {
    fn from(v: WireMediaSound) -> Self {
        Self {
            run: v.run,
            start: v.start.map(Into::into),
            clock_waits: v.clock_waits,
            volume_milli: v.volume_milli,
        }
    }
}

impl From<p::WireAppendRules> for WireAppendRules {
    fn from(v: p::WireAppendRules) -> Self {
        Self {
            offset_us: v.offset_us,
            from_us: v.from_us,
            until_us: v.until_us,
            sequence: v.sequence,
            group_start_us: v.group_start_us,
        }
    }
}

impl From<WireAppendRules> for p::WireAppendRules {
    fn from(v: WireAppendRules) -> Self {
        Self {
            offset_us: v.offset_us,
            from_us: v.from_us,
            until_us: v.until_us,
            sequence: v.sequence,
            group_start_us: v.group_start_us,
        }
    }
}

impl From<p::WireStreamWork> for WireStreamWork {
    fn from(v: p::WireStreamWork) -> Self {
        match v {
            p::WireStreamWork::Add { mime } => Self::Add { mime },
            p::WireStreamWork::Change { mime } => Self::Change { mime },
            p::WireStreamWork::Drop => Self::Drop,
            p::WireStreamWork::Append {
                bytes,
                rules,
                play_us,
            } => Self::Append {
                bytes,
                rules: rules.map(Into::into),
                play_us,
            },
            p::WireStreamWork::Abort => Self::Abort,
            p::WireStreamWork::Remove { from_us, until_us } => Self::Remove { from_us, until_us },
            p::WireStreamWork::Shrink { play_us, room } => Self::Shrink { play_us, room },
            p::WireStreamWork::End { ended } => Self::End { ended },
        }
    }
}

impl From<WireStreamWork> for p::WireStreamWork {
    fn from(v: WireStreamWork) -> Self {
        match v {
            WireStreamWork::Add { mime } => Self::Add { mime },
            WireStreamWork::Change { mime } => Self::Change { mime },
            WireStreamWork::Drop => Self::Drop,
            WireStreamWork::Append {
                bytes,
                rules,
                play_us,
            } => Self::Append {
                bytes,
                rules: rules.map(Into::into),
                play_us,
            },
            WireStreamWork::Abort => Self::Abort,
            WireStreamWork::Remove { from_us, until_us } => Self::Remove { from_us, until_us },
            WireStreamWork::Shrink { play_us, room } => Self::Shrink { play_us, room },
            WireStreamWork::End { ended } => Self::End { ended },
        }
    }
}

impl From<p::WireStreamOrder> for WireStreamOrder {
    fn from(v: p::WireStreamOrder) -> Self {
        Self {
            buffer: v.buffer,
            work: v.work.into(),
        }
    }
}

impl From<WireStreamOrder> for p::WireStreamOrder {
    fn from(v: WireStreamOrder) -> Self {
        Self {
            buffer: v.buffer,
            work: v.work.into(),
        }
    }
}

impl From<p::WireStreamInit> for WireStreamInit {
    fn from(v: p::WireStreamInit) -> Self {
        Self {
            duration_us: v.duration_us,
            picture_size: v.picture_size,
            has_audio: v.has_audio,
        }
    }
}

impl From<WireStreamInit> for p::WireStreamInit {
    fn from(v: WireStreamInit) -> Self {
        Self {
            duration_us: v.duration_us,
            picture_size: v.picture_size,
            has_audio: v.has_audio,
        }
    }
}

impl From<p::WireStreamState> for WireStreamState {
    fn from(v: p::WireStreamState) -> Self {
        Self {
            buffer: v.buffer,
            error: v.error,
            init: v.init.map(Into::into),
            ranges: v.ranges,
            bytes: v.bytes,
            offset_us: v.offset_us,
        }
    }
}

impl From<WireStreamState> for p::WireStreamState {
    fn from(v: WireStreamState) -> Self {
        Self {
            buffer: v.buffer,
            error: v.error,
            init: v.init.map(Into::into),
            ranges: v.ranges,
            bytes: v.bytes,
            offset_us: v.offset_us,
        }
    }
}
