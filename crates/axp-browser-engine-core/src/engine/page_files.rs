//! Files that a page made and the person saves: `blob:` and `data:` addresses.

use std::sync::{Arc, Mutex, PoisonError};

use axp_browser_ipc::{MAX_PAGE_FILE_PART_BYTES, RendererToHost, WirePageFilePart};

use super::CoreRenderer;
use super::frame_state_scripts::dispatch_user_event_to_frame;
use crate::error::CoreEngineError;
use crate::js::activation::UserEvent;
use crate::js::element::ElementHandle;

/// Most bytes that wait for the host in one page.
const MAX_HELD_BYTES: usize = 512 * 1024 * 1024;

#[derive(Debug)]
struct HeldFile {
    url: String,
    content_type: String,
    bytes: Arc<Vec<u8>>,
    /// Number of saves that still read the file.
    readers: u32,
}

/// Files that stay until the host has them, also when the page revokes their address.
///
/// Copies share the files, because scripts of some iframes work on a copy of the frame tree.
#[derive(Debug, Clone, Default)]
pub(crate) struct PageFiles(Arc<Mutex<Vec<HeldFile>>>);

impl PageFiles {
    /// Keep the file at `url` for one more save. Return `false` when there is no room.
    pub(crate) fn hold(&self, url: &str, bytes: Vec<u8>, content_type: String) -> bool {
        let mut files = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(file) = files.iter_mut().find(|file| file.url == url) {
            file.readers = file.readers.saturating_add(1);
            return true;
        }
        let held: usize = files.iter().map(|file| file.bytes.len()).sum();
        if held.saturating_add(bytes.len()) > MAX_HELD_BYTES {
            return false;
        }
        files.push(HeldFile {
            url: url.to_owned(),
            content_type,
            bytes: Arc::new(bytes),
            readers: 1,
        });
        true
    }

    /// Read the file at `url` from `offset` on. A read at its end lets the file go.
    fn read(&self, url: &str, offset: u64) -> Option<WirePageFilePart> {
        let mut files = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let index = files.iter().position(|file| file.url == url)?;
        let file = files.get_mut(index)?;
        let size = file.bytes.len();
        let start = usize::try_from(offset).unwrap_or(size).min(size);
        let end = start.saturating_add(MAX_PAGE_FILE_PART_BYTES).min(size);
        let part = WirePageFilePart {
            total: u64::try_from(size).unwrap_or(u64::MAX),
            content_type: file.content_type.clone(),
            bytes: file.bytes.get(start..end).unwrap_or_default().to_vec(),
        };
        if start == size {
            file.readers = file.readers.saturating_sub(1);
            if file.readers == 0 {
                files.swap_remove(index);
            }
        }
        Some(part)
    }

    fn has(&self, url: &str) -> bool {
        let files = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        files.iter().any(|file| file.url == url)
    }
}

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
        Ok(RendererToHost::PageFile { part })
    }
}
