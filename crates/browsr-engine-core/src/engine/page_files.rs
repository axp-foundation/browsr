//! Files that a page made and the person saves: `blob:` and `data:` addresses.

use browsr_ipc::RendererToHost;

use super::CoreRenderer;
use super::frame_state_scripts::dispatch_user_event_to_frame;
use crate::error::CoreEngineError;
use crate::js::activation::UserEvent;
use crate::js::element::ElementHandle;

impl CoreRenderer {
    /// Return the part of the file at `url` that starts at `offset`.
    pub(super) fn read_page_file(
        &mut self,
        frame_id: u64,
        url: String,
        offset: u64,
    ) -> Result<RendererToHost, CoreEngineError> {
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let files = frame.frame_tree.page_files.clone();
        // The person can save an image that no script offered.
        if offset == 0 && !files.has(&url) {
            let root = frame.dom.document_slot();
            let target = ElementHandle {
                slot: root,
                generation: frame.dom.get(root).map_or(0, |node| node.generation),
                doc_id: None,
            };
            let storage = self
                .local_storage_by_origin
                .entry(frame.storage_key())
                .or_default();
            let event = UserEvent::HoldFile { url: url.clone() };
            dispatch_user_event_to_frame(frame, target, event, &self.fetch_cache, storage);
        }
        let part = files.read(&url, offset);
        Ok(RendererToHost::PageFile {
            part: part.map(Into::into),
        })
    }
}
