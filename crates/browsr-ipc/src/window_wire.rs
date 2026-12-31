//! Wire types for windows that pages open: `window.open`, `opener`, and `close`.

use crate::{WireCrossProcessMessage, WireHistoryContext, WireHistoryStep, WireNavigation};

/// Bits that mark the identifier of a window in another tab.
///
/// Frame identifiers count up from zero, and placeholder frames count down from the top. Neither
/// reaches this range.
const WINDOW_ID_MASK: u64 = 0b11 << 62;
const WINDOW_ID_MARK: u64 = 0b01 << 62;

/// Turn `value` into the identifier of a window in another tab.
///
/// The host and the renderer both make identifiers. `by_host` keeps the two sets apart.
#[must_use]
pub const fn window_id(value: u64, by_host: bool) -> u64 {
    let side = if by_host { 1 << 61 } else { 0 };
    WINDOW_ID_MARK | side | (value & ((1 << 61) - 1))
}

/// Return whether `frame_id` names a window in another tab.
#[must_use]
pub const fn is_window_id(frame_id: u64) -> bool {
    frame_id & WINDOW_ID_MASK == WINDOW_ID_MARK
}

/// Request or report about a window in another tab.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum WireWindowMessage {
    /// Open a new tab for a page.
    Open {
        /// Identifier that the page uses for the new window.
        window_id: u64,
        /// Frame of the page that asked.
        source_frame_id: u64,
        /// `window.name` of the new window.
        name: String,
        /// Document to load. `None` means `about:blank`.
        navigation: Option<WireNavigation>,
        /// `false` when the two windows must not see each other.
        keep_opener: bool,
        /// The user stays on the page that asked.
        in_background: bool,
    },
    /// Close the tab of the page that sends this.
    CloseSelf,
    /// Step in the session history of the page that sends this.
    History(WireHistoryStep),
    /// The page has history steps that the host can fetch.
    HistoryChanged,
    /// The page copied `text` after an action of the user.
    CopyText {
        /// Text for the clipboard, up to [`crate::MAX_COPIED_TEXT_BYTES`] bytes.
        text: String,
    },
    /// Save a file. The host reads a `blob:` or `data:` address from the page.
    Download {
        /// Address of the file, and the document that asks.
        navigation: WireNavigation,
        /// Name that the page proposes.
        name: Option<String>,
    },
    /// Set `window.opener` to `null`.
    Disown {
        /// Window that loses its opener. `None` means the page that sends this.
        window_id: Option<u64>,
    },
    /// Report the document of a window. Only the host sends this.
    State {
        /// Identifier that the receiver uses for the window.
        window_id: u64,
        /// Address of the document. `None` when the receiver has another origin.
        url: Option<String>,
        /// `true` once the window is closed or can no longer be reached.
        closed: bool,
    },
}

impl WireCrossProcessMessage {
    /// Return whether this message concerns a window in another tab.
    #[must_use]
    pub const fn concerns_other_tab(&self) -> bool {
        match self {
            Self::Window(_) => true,
            Self::PostMessage {
                target_frame_id, ..
            }
            | Self::Navigate {
                target_frame_id, ..
            }
            | Self::Focus { target_frame_id }
            | Self::Blur { target_frame_id }
            | Self::Close { target_frame_id } => is_window_id(*target_frame_id),
            Self::PortMessage { .. }
            | Self::FrameLoaded { .. }
            | Self::TreeChanged { .. }
            | Self::Resize { .. } => false,
        }
    }

    /// Return whether the sender of this message is a window in another tab.
    #[must_use]
    pub const fn comes_from_other_tab(&self) -> bool {
        match self {
            Self::Window(_) => true,
            Self::PostMessage {
                source_frame_id, ..
            }
            | Self::Navigate {
                source_frame_id, ..
            } => is_window_id(*source_frame_id),
            _ => false,
        }
    }
}

/// Window that opened a tab, as the page of that tab sees it.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireOpener {
    /// Identifier that the page uses for its opener.
    pub window_id: u64,
    /// Address of the opener. `None` when it has another origin.
    pub url: Option<String>,
}

/// What the user sees of a page.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize,
)]
pub enum WirePageAttention {
    /// The tab is in the background, or no window shows it.
    Hidden,
    /// A window shows the page. Keys go somewhere else.
    Visible,
    /// Keys go to the iframe with this frame identifier, which runs in another process.
    FocusInFrame(u64),
    /// Keys go to the page.
    #[default]
    Focused,
}

/// How a tab came to be, for the first script of its document.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(
    Debug, Clone, Default, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize,
)]
pub struct WireWindowContext {
    /// `window.opener` of the page.
    pub opener: Option<WireOpener>,
    /// `window.name` of a tab that a page opened.
    pub name: String,
    /// `true` when a page opened this tab, so its own script can close it.
    pub opened_by_page: bool,
    /// Place of the document in the session history.
    pub history: WireHistoryContext,
    /// What the user sees of the page when its first script runs.
    pub attention: WirePageAttention,
}

/// Most bytes of a page file in one message.
pub const MAX_PAGE_FILE_PART_BYTES: usize = 4 * 1024 * 1024;

/// Part of a file that a page made.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WirePageFilePart {
    /// Size of the whole file in bytes.
    pub total: u64,
    /// Media type of the file, or an empty string.
    pub content_type: String,
    /// Bytes from the offset on, up to [`MAX_PAGE_FILE_PART_BYTES`]. Empty at the end of the file.
    pub bytes: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_ids_never_collide_with_frames_or_each_other() {
        for value in [0, 1, u64::MAX] {
            assert!(is_window_id(window_id(value, false)));
            assert!(is_window_id(window_id(value, true)));
            assert_ne!(window_id(value, false), window_id(value, true));
        }
        for frame_id in [0, 1, u64::from(u32::MAX), u64::MAX, u64::MAX - 500] {
            assert!(!is_window_id(frame_id));
        }
    }
}
