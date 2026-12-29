//! Windows in other tabs that a page opened, and the window that opened the page.
//!
//! Each window is a remote node of the frame tree without a parent, so the same proxy that shows a
//! frame of another process shows it. The host carries every message to the other tab.

use std::collections::HashMap;
use std::sync::Arc;

use axp_browser_ipc::{
    RendererToHost, WireCrossProcessMessage, WireHistoryContext, WireWindowContext,
    WireWindowMessage, is_window_id,
};

use super::agent_pool::CrossAgentMessage;
use super::frame_state::FrameState;
use super::frame_tree::EngineFrameTree;
use super::renderer::CoreRenderer;
use crate::error::CoreEngineError;
use crate::js::SerializedValue;
use crate::js::dom_bridge_doc::origin_from_url_str;

/// Most windows of other tabs that one document keeps track of.
const MAX_WINDOWS: usize = 256;

/// Links from a page to windows in other tabs.
#[derive(Debug, Clone, Default)]
pub(crate) struct RelatedWindows {
    /// Window that opened this page.
    opener: Option<u64>,
    /// A page opened this tab, so its own script can close it.
    opened_by_page: bool,
    /// Windows that this page opened, and whether they still have this page as opener.
    opened: HashMap<u64, bool>,
    /// Place of this page in the session history of its tab.
    history: Arc<WireHistoryContext>,
}

impl EngineFrameTree {
    /// Record how the tab of this page came to be.
    pub(super) fn set_window_context(&mut self, context: WireWindowContext) {
        self.windows.opened_by_page = context.opened_by_page;
        self.windows.history = Arc::new(context.history);
        if !context.name.is_empty() {
            self.set_name(self.root_frame_id, &context.name);
        }
        self.windows.opener = context.opener.map(|opener| {
            self.update_window(opener.window_id, opener.url.as_deref(), false);
            opener.window_id
        });
    }

    /// Add the window that a document of `origin` opened. It shows `about:blank` at first.
    pub(crate) fn add_opened_window(&mut self, window_id: u64, name: &str, origin: &str) {
        if self.windows.opened.contains_key(&window_id) || self.windows.opened.len() >= MAX_WINDOWS
        {
            return;
        }
        let mut node = Self::remote_placeholder_node(window_id, None, Vec::new(), (1280, 720));
        name.clone_into(&mut node.name);
        "about:blank".clone_into(&mut node.url);
        origin.clone_into(&mut node.origin);
        self.nodes.insert(window_id, node);
        self.windows.opened.insert(window_id, true);
    }

    /// Record the document of a window. `url` is `None` when it has another origin.
    fn update_window(&mut self, window_id: u64, url: Option<&str>, closed: bool) {
        if !is_window_id(window_id)
            || (!self.nodes.contains_key(&window_id) && self.nodes.len() >= usize::from(u16::MAX))
        {
            return;
        }
        let node = self.nodes.entry(window_id).or_insert_with(|| {
            Self::remote_placeholder_node(window_id, None, Vec::new(), (1280, 720))
        });
        node.closed = closed;
        url.unwrap_or_default().clone_into(&mut node.url);
        node.origin = origin_from_url_str(url);
        node.epoch = node.epoch.wrapping_add(1);
    }

    /// Return the open window that this page opened under `name`.
    pub(crate) fn opened_window_by_name(&self, name: &str) -> Option<u64> {
        self.windows.opened.keys().copied().find(|id| {
            self.nodes
                .get(id)
                .is_some_and(|node| node.name == name && !node.closed)
        })
    }

    /// Return the place of this page in the session history of its tab.
    pub(crate) fn history_context(&self) -> Arc<WireHistoryContext> {
        Arc::clone(&self.windows.history)
    }

    /// Return the window that opened this page.
    pub(crate) fn opener(&self) -> Option<u64> {
        self.windows.opener
    }

    /// Return whether `window_id` has this page as its opener.
    pub(crate) fn is_opener_of(&self, window_id: u64) -> bool {
        self.windows.opened.get(&window_id) == Some(&true)
    }

    /// Return whether a page opened the tab of this page.
    pub(crate) fn opened_by_page(&self) -> bool {
        self.windows.opened_by_page
    }

    /// Clear the opener of `window_id`, or of this page when it is `None`.
    pub(crate) fn disown_window(&mut self, window_id: Option<u64>) {
        match window_id {
            None => self.windows.opener = None,
            Some(id) => {
                if let Some(has_opener) = self.windows.opened.get_mut(&id) {
                    *has_opener = false;
                }
            }
        }
    }

    /// Apply a request of a script to this tree.
    ///
    /// Scripts of some iframes work on a copy of the tree, so the page repeats the change here.
    pub(super) fn apply_window_request(&mut self, message: &WireWindowMessage) {
        match message {
            WireWindowMessage::Open {
                window_id,
                source_frame_id,
                name,
                keep_opener: true,
                ..
            } => {
                let origin = self
                    .node(*source_frame_id)
                    .map_or_else(|| "null".to_owned(), |node| node.origin.clone());
                self.add_opened_window(*window_id, name, &origin);
            }
            WireWindowMessage::Disown { window_id } => self.disown_window(*window_id),
            WireWindowMessage::Open { .. }
            | WireWindowMessage::CloseSelf
            | WireWindowMessage::History(_)
            | WireWindowMessage::HistoryChanged
            | WireWindowMessage::CopyText { .. }
            | WireWindowMessage::Download { .. }
            | WireWindowMessage::State { .. } => {}
        }
    }
}

/// Turn a message of the window `source` into one that the frames of this page exchange.
///
/// The host checked `origin`, so the tree answers with it while the message runs.
fn message_from_window(
    frame: &FrameState,
    message: WireCrossProcessMessage,
) -> Option<(u64, String, CrossAgentMessage)> {
    match message {
        WireCrossProcessMessage::PostMessage {
            target_frame_id,
            source_frame_id,
            source_origin,
            target_origin,
            payload_json,
            ..
        } => {
            frame.frame_tree.node(target_frame_id)?;
            let message = CrossAgentMessage::PostMessage {
                target_frame_id,
                target_epoch: 0,
                source_frame_id,
                source_origin: source_origin.clone(),
                target_origin,
                payload: SerializedValue::from_wire_json(&payload_json)?,
                port_ids: Vec::new(),
                port_peers: Vec::new(),
            };
            Some((source_frame_id, source_origin, message))
        }
        WireCrossProcessMessage::Navigate {
            target_frame_id,
            navigation,
            source_frame_id,
        } => {
            frame.frame_tree.node(target_frame_id)?;
            let origin = navigation
                .source_origin
                .clone()
                .unwrap_or_else(|| "null".to_owned());
            let message = CrossAgentMessage::Navigate {
                target_frame_id,
                navigation,
                source_frame_id,
            };
            Some((source_frame_id, origin, message))
        }
        _ => None,
    }
}

impl CoreRenderer {
    /// Deliver a message of another tab to `frame_id`.
    pub(super) fn deliver_window_message(
        &mut self,
        frame_id: u64,
        message: WireCrossProcessMessage,
    ) -> Result<RendererToHost, CoreEngineError> {
        let limits = self.active_js_limits();
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        if let WireCrossProcessMessage::Window(WireWindowMessage::State {
            window_id,
            url,
            closed,
        }) = &message
        {
            frame
                .frame_tree
                .update_window(*window_id, url.as_deref(), *closed);
        } else if let Some((source, origin, message)) = message_from_window(frame, message)
            && is_window_id(source)
        {
            if frame.frame_tree.node(source).is_none() {
                frame.frame_tree.update_window(source, None, false);
            }
            let shown = frame.frame_tree.set_origin(source, origin);
            self.drain_remote_outbound(frame_id, &mut vec![message], limits);
            if let Some((frame, origin)) = self.frames.get_mut(&frame_id).zip(shown) {
                frame.frame_tree.set_origin(source, origin);
            }
        }
        self.try_fire_load_event(frame_id);
        Ok(RendererToHost::ControlGenAck {
            control_generation: self.live_control_generation,
        })
    }
}

impl EngineFrameTree {
    /// Set the origin of `frame_id` and return the one before.
    fn set_origin(&mut self, frame_id: u64, origin: String) -> Option<String> {
        let node = self.nodes.get_mut(&frame_id)?;
        Some(std::mem::replace(&mut node.origin, origin))
    }
}

#[cfg(test)]
mod tests {
    use axp_browser_ipc::{WireOpener, window_id};

    use super::*;

    #[test]
    fn opened_windows_are_found_by_name_until_they_close() {
        let mut tree = EngineFrameTree::new(0, "https://a.example/");
        let id = window_id(7, false);
        tree.add_opened_window(id, "report", "https://a.example");
        assert_eq!(tree.opened_window_by_name("report"), Some(id));
        assert!(tree.is_remote_frame(id) && tree.is_opener_of(id));
        assert!(tree.children_of(0).is_empty());

        tree.update_window(id, None, false);
        assert_eq!(tree.node(id).map(|n| n.origin.as_str()), Some("null"));
        tree.disown_window(Some(id));
        assert!(!tree.is_opener_of(id));
        tree.update_window(id, None, true);
        assert_eq!(tree.opened_window_by_name("report"), None);
    }

    #[test]
    fn the_context_of_a_tab_sets_its_opener_and_name() {
        let mut tree = EngineFrameTree::new(0, "https://a.example/");
        let opener = window_id(1, true);
        tree.set_window_context(WireWindowContext {
            opener: Some(WireOpener {
                window_id: opener,
                url: Some("https://a.example/start".to_owned()),
            }),
            name: "popup".to_owned(),
            opened_by_page: true,
            ..WireWindowContext::default()
        });
        assert_eq!(tree.opener(), Some(opener));
        assert_eq!(tree.name(0), "popup");
        assert!(tree.opened_by_page());
        assert_eq!(
            tree.node(opener).map(|n| n.origin.as_str()),
            Some("https://a.example")
        );
        tree.disown_window(None);
        assert_eq!(tree.opener(), None);
    }
}
