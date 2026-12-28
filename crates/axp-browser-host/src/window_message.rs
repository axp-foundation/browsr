//! Messages between a page and windows in other tabs.

use axp_browser_ipc::{
    MAX_COPIED_TEXT_BYTES, WireCrossProcessMessage, WireNavigation, WireWindowMessage,
};

use crate::downloads::PendingDownload;

/// Message that a page or one of its frames sent about a window in another tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowMessage {
    /// Frame in another process that sent it. `None` means the process of the page.
    pub child_frame: Option<u64>,
    /// Address of the document in `child_frame`. `None` means the document of the tab.
    pub source_url: Option<String>,
    /// The message. Its claims about the sender are not checked yet.
    pub message: WireCrossProcessMessage,
    /// File that this process fetched for a `Download` message.
    pub file: Option<PendingDownload>,
}

impl WindowMessage {
    /// Return `message` as sent by the document of the tab.
    pub(crate) fn of_page(message: WireCrossProcessMessage) -> Self {
        Self {
            child_frame: None,
            source_url: None,
            message,
            file: None,
        }
    }
}

/// Take the messages about other tabs out of `messages`.
pub(crate) fn split_window_messages(
    messages: Vec<WireCrossProcessMessage>,
) -> (Vec<WireCrossProcessMessage>, Vec<WireCrossProcessMessage>) {
    messages
        .into_iter()
        .partition(WireCrossProcessMessage::concerns_other_tab)
}

/// Take the last copied text out of `messages`.
pub(crate) fn take_copied_text(messages: &mut Vec<WindowMessage>) -> Option<String> {
    let mut copied = None;
    messages.retain_mut(|message| {
        let WireCrossProcessMessage::Window(WireWindowMessage::CopyText { text }) =
            &mut message.message
        else {
            return true;
        };
        if text.len() <= MAX_COPIED_TEXT_BYTES {
            copied = Some(std::mem::take(text));
        }
        false
    });
    copied
}

/// File that a page asks the browser to save. Its claims about the sender are not checked yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PageDownload {
    pub(crate) child_frame: Option<u64>,
    pub(crate) source_url: Option<String>,
    pub(crate) navigation: WireNavigation,
    pub(crate) name: Option<String>,
    pub(crate) file: Option<PendingDownload>,
}

/// Take the files to save out of `messages`.
pub(crate) fn take_downloads(messages: &mut Vec<WindowMessage>) -> Vec<PageDownload> {
    let is_download = |message: &mut WindowMessage| {
        matches!(
            message.message,
            WireCrossProcessMessage::Window(WireWindowMessage::Download { .. })
        )
    };
    messages
        .extract_if(.., is_download)
        .filter_map(|message| match message.message {
            WireCrossProcessMessage::Window(WireWindowMessage::Download { navigation, name }) => {
                Some(PageDownload {
                    child_frame: message.child_frame,
                    source_url: message.source_url,
                    navigation,
                    name,
                    file: message.file,
                })
            }
            _ => None,
        })
        .collect()
}
