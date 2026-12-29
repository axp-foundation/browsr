//! Leaf state structs embedded in [`super::EngineFrameTree`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use browsr_proto::{
    MAX_PAGE_FILE_PART_BYTES, WireHistoryContext, WirePageAttention, WirePageFilePart,
};

/// Most bytes that wait for the host in one page.
const MAX_HELD_BYTES: usize = 512 * 1024 * 1024;

/// Base offset for synthetic `doc_id`s assigned to nested `<iframe>` documents
/// so they never collide with top-level `SlabDom` slot indices.
pub(crate) const NESTED_DOC_ID_BASE: u32 = 0x8000_0000;

/// Return the ASCII serialization of `url`'s tuple origin, or `"null"`.
pub(crate) fn origin_from_url_str(url: Option<&str>) -> String {
    let Some(raw) = url else {
        return "null".to_owned();
    };
    url::Url::parse(raw).map_or_else(
        |_| "null".to_owned(),
        |u| {
            let o = u.origin();
            if o.is_tuple() {
                o.ascii_serialization()
            } else {
                "null".to_owned()
            }
        },
    )
}

/// Links from a page to windows in other tabs.
#[derive(Debug, Clone, Default)]
pub(crate) struct RelatedWindows {
    /// Window that opened this page.
    pub(crate) opener: Option<u64>,
    /// A page opened this tab, so its own script can close it.
    pub(crate) opened_by_page: bool,
    /// Windows that this page opened, and whether they still have this page as opener.
    pub(crate) opened: HashMap<u64, bool>,
    /// Place of this page in the session history of its tab.
    pub(crate) history: Arc<WireHistoryContext>,
}

/// Attention that the user gives to a page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PageFocus {
    pub(crate) attention: WirePageAttention,
    /// Frame of this process with the focus. `None` is the main document.
    pub(crate) frame: Option<u64>,
}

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
    pub(crate) fn read(&self, url: &str, offset: u64) -> Option<WirePageFilePart> {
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

    /// Return `true` when `url` is currently held for saving.
    pub(crate) fn has(&self, url: &str) -> bool {
        let files = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        files.iter().any(|file| file.url == url)
    }
}
