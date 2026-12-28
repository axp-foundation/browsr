//! Messages between a page and windows in other tabs.

use axp_browser_ipc::WireCrossProcessMessage;

/// Message that a page or one of its frames sent about a window in another tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowMessage {
    /// Frame in another process that sent it. `None` means the process of the page.
    pub child_frame: Option<u64>,
    /// Address of the document in `child_frame`. `None` means the document of the tab.
    pub source_url: Option<String>,
    /// The message. Its claims about the sender are not checked yet.
    pub message: WireCrossProcessMessage,
}

/// Take the messages about other tabs out of `messages`.
pub(crate) fn split_window_messages(
    messages: Vec<WireCrossProcessMessage>,
) -> (Vec<WireCrossProcessMessage>, Vec<WireCrossProcessMessage>) {
    messages
        .into_iter()
        .partition(WireCrossProcessMessage::concerns_other_tab)
}
