//! Event, IndexedDB seed, and streaming fetch forwarding methods on [`JsRealmActor`].

use super::actor::{JsRealmActor, RealmCommand};

impl JsRealmActor {
    /// Create an actor for scripts that run later. Returns `None` when `seeds` is empty.
    ///
    /// Those scripts still need the stored databases once they start.
    pub(crate) fn with_idb_seed(
        document_epoch: u64,
        seeds: Vec<axp_browser_ipc::WireIdbDbSeed>,
    ) -> Option<Self> {
        (!seeds.is_empty()).then(|| {
            let mut actor = Self::new(document_epoch);
            actor.set_idb_seed(seeds);
            actor
        })
    }

    /// Stage an IndexedDB wire seed snapshot to hydrate before the next script turn.
    pub(crate) fn set_idb_seed(&mut self, seeds: Vec<axp_browser_ipc::WireIdbDbSeed>) {
        if !seeds.is_empty() {
            let _ = self.send_or_run(RealmCommand::SetIdbSeed { seeds });
        }
    }

    /// Cancel timers, frame callbacks and observers of a document that left this agent.
    ///
    /// `None` selects the primary document.
    pub(crate) fn cancel_doc_work(&mut self, doc_id: Option<u32>) {
        if self.has_realm() {
            let _ = self.send_or_run(RealmCommand::CancelDocWork { doc_id });
        }
    }

    /// Enqueue inbound WebSocket/realtime events for delivery on the next frame tick.
    pub(crate) fn queue_realtime_events(
        &mut self,
        events: Vec<axp_browser_ipc::WireRealtimeEvent>,
    ) {
        if !events.is_empty() && self.has_realm() {
            let _ = self.send_or_run(RealmCommand::QueueRealtimeEvents { events });
        }
    }

    /// Tell the script realm which videos of the page nobody sees now, by slot.
    pub(crate) fn set_videos_out_of_view(&mut self, slots: std::collections::BTreeSet<u32>) {
        if self.has_realm() {
            let _ = self.send_or_run(RealmCommand::SetVideosOutOfView { slots });
        }
    }

    /// Resolve a pending `fetch()` promise immediately with a streaming `Response.body`.
    pub(crate) fn begin_streaming_fetch(
        &mut self,
        request_id: u64,
        status: u16,
        url: String,
        headers: Vec<(String, String)>,
    ) {
        if self.has_realm() {
            let _ = self.send_or_run(RealmCommand::BeginStreamingFetch {
                request_id,
                status,
                url,
                headers,
            });
        }
    }

    /// Push a raw chunk into an active streaming `fetch()` `Response.body`.
    pub(crate) fn push_streaming_fetch_chunk(
        &mut self,
        request_id: u64,
        bytes: Vec<u8>,
        eof: bool,
    ) {
        if self.has_realm() {
            let _ = self.send_or_run(RealmCommand::PushStreamingFetchChunk {
                request_id,
                bytes,
                eof,
            });
        }
    }
}
