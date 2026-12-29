//! Navigation of cross-site iframes that run in another process than their page.
//!
//! The renderer of an iframe only reports the URL. The host fetches the document and places it in
//! the same `<iframe>`, in the process that the new site needs.

use std::collections::HashSet;

use axp_browser_ipc::{
    WireCrossProcessMessage, WireNavigation, WireSubresourceHint, WireSubresourceKind,
};

use crate::process_pool::schemeful_site;
use crate::socket_adapter::{FetchedSubresource, SocketPairAdapter};

use super::oopif_bridge_security::MAX_QUEUED_MESSAGES_PER_PROCESS;
use crate::window_message::{WindowMessage, split_window_messages};

use super::oopif_bridge::{OopifFrameBinding, OopifProcessPoolBridge};

/// Request to replace the document of a child frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ChildNavigation {
    /// Host ID of the frame to navigate.
    pub(super) child_frame_id: u64,
    /// Host ID of the frame that asked for the navigation.
    pub(super) source_frame_id: u64,
    /// URL and form data of the new document.
    pub(super) request: WireNavigation,
}

/// The child frame of a navigation and the document that contains its `<iframe>`.
struct NavigationTarget {
    binding: OopifFrameBinding,
    child: (SocketPairAdapter, u64),
    parent: (SocketPairAdapter, u64),
    parent_url: String,
    /// URL of the document that asked for the navigation.
    source_url: String,
    tab_id: u64,
}

impl OopifProcessPoolBridge {
    /// Keep the messages about other tabs for the next tick of the page. Return the others.
    pub(super) async fn keep_window_messages(
        &self,
        sender_frame_id: u64,
        messages: Vec<WireCrossProcessMessage>,
    ) -> Vec<WireCrossProcessMessage> {
        let (windows, others) = split_window_messages(messages);
        if !windows.is_empty() {
            let mut state = self.state.lock().await;
            let room = MAX_QUEUED_MESSAGES_PER_PROCESS.saturating_sub(state.window_messages.len());
            state
                .window_messages
                .extend(windows.into_iter().take(room).map(|m| (sender_frame_id, m)));
        }
        others
    }

    /// Return the kept messages of the page `root_frame_id` and of its child frames.
    pub(crate) async fn take_window_messages(&self, root_frame_id: u64) -> Vec<WindowMessage> {
        let mut state = self.state.lock().await;
        let kept = std::mem::take(&mut state.window_messages);
        let mut due = Vec::new();
        for (sender, message) in kept {
            let child = state.bindings.get(&sender);
            if child.map_or(sender, |binding| binding.top_frame_id) == root_frame_id {
                due.push(WindowMessage {
                    child_frame: child.map(|_| sender),
                    source_url: child.map(|binding| binding.final_url.clone()),
                    ..WindowMessage::of_page(message)
                });
            } else {
                state.window_messages.push((sender, message));
            }
        }
        due
    }

    /// Return the renderer and the frame there that hold the child frame `frame_id`.
    pub(crate) async fn child_adapter(&self, frame_id: u64) -> Option<(SocketPairAdapter, u64)> {
        self.state.lock().await.adapter_for_frame(frame_id)
    }

    /// Run `navigations` and the ones that other frames requested for children of
    /// `root_frame_id`. Return whether a document changed.
    pub(super) async fn run_child_navigations(
        &self,
        root_frame_id: u64,
        mut navigations: Vec<ChildNavigation>,
    ) -> bool {
        {
            let mut state = self.state.lock().await;
            let (due, later) = std::mem::take(&mut state.child_navigations)
                .into_iter()
                .partition(|n| {
                    state
                        .bindings
                        .get(&n.child_frame_id)
                        .is_none_or(|b| b.top_frame_id == root_frame_id)
                });
            state.child_navigations = later;
            navigations.extend::<Vec<_>>(due);
        }
        let mut changed = false;
        let mut seen = HashSet::new();
        // Only the last request for a frame counts.
        for navigation in navigations.into_iter().rev() {
            if seen.insert(navigation.child_frame_id) {
                changed |= self.navigate_child(navigation).await;
            }
        }
        changed
    }

    /// Fetch and commit the new document of a child frame. Return whether the document changed.
    pub(super) async fn navigate_child(&self, navigation: ChildNavigation) -> bool {
        let Some(target) = self.navigation_target(&navigation).await else {
            return false;
        };
        let Some((item, final_url)) = fetch_navigation(&target, navigation.request).await else {
            return false;
        };
        let current = self.binding_of(navigation.child_frame_id).await;
        if current.as_ref() != Some(&target.binding) {
            // The page removed or replaced the iframe during the fetch.
            return false;
        }

        if self
            .binding_of(target.binding.parent_frame_id)
            .await
            .is_some()
        {
            let (parent, parent_remote_id) = &target.parent;
            Box::pin(self.place_child_document(
                target.binding.parent_frame_id,
                *parent_remote_id,
                parent,
                &target.parent_url,
                &item,
                &final_url,
                Some(target.binding.iframe_slot),
            ))
            .await;
        } else {
            self.place_in_page(&target, &item, &final_url).await;
        }
        true
    }

    async fn navigation_target(&self, navigation: &ChildNavigation) -> Option<NavigationTarget> {
        let scheme = navigation.request.url.split(':').next().unwrap_or("");
        if !matches!(scheme, "http" | "https") {
            return None;
        }
        let state = self.state.lock().await;
        let binding = state.bindings.get(&navigation.child_frame_id)?.clone();
        let child = state.adapter_and_target_for_binding(&binding)?;
        let url_of = |frame_id: u64| {
            state
                .bindings
                .get(&frame_id)
                .map(|b| b.final_url.clone())
                .or_else(|| state.parent_urls.get(&frame_id).cloned())
        };
        Some(NavigationTarget {
            child,
            parent: state.adapter_for_frame(binding.parent_frame_id)?,
            parent_url: url_of(binding.parent_frame_id)?,
            source_url: url_of(navigation.source_frame_id)?,
            tab_id: state.frame_tree.get(binding.top_frame_id)?.tab_id,
            binding,
        })
    }

    pub(super) async fn binding_of(&self, frame_id: u64) -> Option<OopifFrameBinding> {
        self.state.lock().await.bindings.get(&frame_id).cloned()
    }

    /// Commit the new document of an iframe that the top-level page contains.
    async fn place_in_page(
        &self,
        target: &NavigationTarget,
        item: &FetchedSubresource,
        final_url: &str,
    ) {
        let (page, page_id) = &target.parent;
        let iframe_slot = target.binding.iframe_slot;
        let html = std::str::from_utf8(&item.body).unwrap_or("");
        let placed = Box::pin(self.route_and_commit_child_with_placeholder(
            target.tab_id,
            *page_id,
            iframe_slot,
            item.iframe_size,
            &target.parent_url,
            &item.raw_url,
            final_url,
            html,
            item,
        ))
        .await;
        match placed {
            Ok(Some(_)) => {}
            Ok(None) => {
                self.release_child_at(*page_id, iframe_slot).await;
                let messages = page
                    .push_same_site_document_direct(
                        *page_id,
                        &target.parent_url,
                        item,
                        Some(iframe_slot),
                    )
                    .await;
                self.route_cross_process_messages(*page_id, messages).await;
            }
            Err(_) => {
                self.release_child_at(*page_id, iframe_slot).await;
                page.push_iframe_error_document(*page_id, item, iframe_slot)
                    .await;
            }
        }
    }
}

/// Fetch the document of `request` and address it to the `<iframe>` of `target`.
///
/// Return `None` when the response keeps the current document.
async fn fetch_navigation(
    target: &NavigationTarget,
    request: WireNavigation,
) -> Option<(FetchedSubresource, String)> {
    let url = request.url.as_str();
    let (parent, parent_id) = &target.parent;
    let parent_site = schemeful_site(&target.parent_url);
    // A page outside the site of the parent must not send the `SameSite` cookies of that site.
    let foreign_request =
        schemeful_site(url) == parent_site && schemeful_site(&target.source_url) != parent_site;
    let (requester, requester_id) = if foreign_request {
        &target.child
    } else {
        &target.parent
    };
    let mut hint = WireSubresourceHint::get(WireSubresourceKind::Document, url);
    hint.referrer = request.referrer.map(|referrer| *referrer);
    if let Some(post) = request.post {
        hint.method = Some("POST".to_owned());
        hint.headers = vec![("content-type".to_owned(), post.content_type)];
        hint.body = Some(post.body);
    }
    let (_, mut item) = requester.fetch_document_hint(*requester_id, hint).await?;
    if matches!(item.status, 204 | 205) {
        return None;
    }
    let final_url = item
        .final_url
        .take()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| url.to_owned());
    if !(200..300).contains(&item.status) {
        // A failed load replaces the document too.
        item.status = 200;
        item.body = Vec::new();
    }
    let rects = parent.query_oopif_rects(*parent_id).await;
    item.iframe_size = rects.unwrap_or_default().into_iter().find_map(|r| {
        (r.child_frame_id == target.binding.child_frame_id).then_some((r.width, r.height))
    });
    item.iframe_slot = Some(target.binding.iframe_slot);
    item.raw_url.clone_from(&target.binding.raw_url);
    item.final_url = Some(final_url.clone());
    Some((item, final_url))
}
