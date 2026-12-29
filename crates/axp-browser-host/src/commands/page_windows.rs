//! Requests of pages about windows in other tabs.

use axp_browser_ipc::{
    WireCrossProcessMessage, WireNavigation, WireOpener, WireWindowContext, WireWindowMessage,
};
use axp_browser_proto::ControlOwner;

use super::navigation::checked_page_request;
use crate::adapter::EngineAdapter;
use crate::commands::envelope::{ActorContext, BrowserCommandService, ExecOptions};
use crate::oopif_bridge_security::payload_within_limit;
use crate::process_pool::vouched_origin;
use crate::server::TabRecord;
use crate::server::window_links::{WindowPlace, WindowRoute};
use crate::window_message::WindowMessage;

/// Page loads that pages asked for in other tabs, by tab. A later one replaces an earlier one.
pub(crate) type WindowNavigations = Vec<(u64, WireNavigation)>;

fn set_navigation(all: &mut WindowNavigations, tab_id: u64, request: WireNavigation) {
    all.retain(|(id, _)| *id != tab_id);
    all.push((tab_id, request));
}

impl<A: EngineAdapter + 'static> BrowserCommandService<'_, A> {
    /// Handle what the page of `tab` and its frames sent about other tabs.
    ///
    /// The caller runs the returned page loads.
    pub(crate) async fn handle_window_messages(
        &self,
        tab: &TabRecord,
        messages: Vec<WindowMessage>,
    ) -> WindowNavigations {
        let mut navigations = WindowNavigations::new();
        for WindowMessage {
            child_frame,
            source_url,
            message,
            file: _,
        } in messages
        {
            let source_url = source_url.as_deref().unwrap_or(&tab.url);
            match message {
                WireCrossProcessMessage::Window(message) => {
                    self.handle_window_request(
                        tab,
                        child_frame,
                        source_url,
                        message,
                        &mut navigations,
                    )
                    .await;
                }
                WireCrossProcessMessage::Navigate {
                    target_frame_id,
                    navigation,
                    ..
                } => {
                    let Some(route) = self.window_route(tab, target_frame_id) else {
                        continue;
                    };
                    let request = checked_page_request(&navigation, source_url, &navigation.url);
                    if route.target.is_page() {
                        set_navigation(&mut navigations, route.target.tab_id, request);
                    } else {
                        let message = WireCrossProcessMessage::Navigate {
                            target_frame_id: route.target.frame_id,
                            navigation: request,
                            source_frame_id: route.sender_id,
                        };
                        self.state.mail_window(&route.target, message).await;
                    }
                }
                message => self.pass_window_message(tab, source_url, message).await,
            }
        }
        navigations
    }

    /// Return whether the page of `tab` can write to the clipboard of the person.
    ///
    /// The person must look at the page and use it. A click of an agent does not count.
    pub(crate) async fn can_copy(&self, tab: &TabRecord) -> bool {
        self.state.active_tab_id(tab.window_id) == Some(tab.tab_id)
            && self
                .state
                .get_tab(tab.tab_id)
                .await
                .is_ok_and(|tab| tab.arbiter.owner() == ControlOwner::Human)
    }

    fn window_route(&self, tab: &TabRecord, window_id: u64) -> Option<WindowRoute> {
        self.state
            .with_window_links(|links| links.route(tab.tab_id, window_id))
    }

    async fn pass_window_message(
        &self,
        tab: &TabRecord,
        source_url: &str,
        message: WireCrossProcessMessage,
    ) {
        match message {
            WireCrossProcessMessage::PostMessage {
                target_frame_id,
                source_origin,
                target_origin,
                payload_json,
                ..
            } if payload_within_limit(&payload_json) => {
                let Some(route) = self.window_route(tab, target_frame_id) else {
                    return;
                };
                let message = WireCrossProcessMessage::PostMessage {
                    target_frame_id: route.target.frame_id,
                    source_frame_id: route.sender_id,
                    source_origin: vouched_origin(Some(&source_origin), source_url),
                    target_origin,
                    payload_json,
                    port_ids: Vec::new(),
                    port_peers: Vec::new(),
                };
                self.state.mail_window(&route.target, message).await;
            }
            WireCrossProcessMessage::Focus { target_frame_id } => {
                let Some(route) = self.window_route(tab, target_frame_id) else {
                    return;
                };
                // Only the page that the person looks at can move them to another tab.
                if self.state.active_tab_id(tab.window_id) == Some(tab.tab_id) {
                    let _ = self.select_tab(tab.window_id, route.target.tab_id).await;
                }
            }
            WireCrossProcessMessage::Close { target_frame_id } => {
                if let Some(route) = self.window_route(tab, target_frame_id) {
                    self.close_page_window(route.target.tab_id).await;
                }
            }
            _ => {}
        }
    }

    async fn handle_window_request(
        &self,
        tab: &TabRecord,
        child_frame: Option<u64>,
        source_url: &str,
        message: WireWindowMessage,
        navigations: &mut WindowNavigations,
    ) {
        match message {
            WireWindowMessage::Open {
                window_id,
                source_frame_id,
                name,
                navigation,
                keep_opener,
                in_background,
            } => {
                let place = WindowPlace {
                    tab_id: tab.tab_id,
                    child_frame,
                    frame_id: source_frame_id,
                };
                let mut request = navigation.map_or_else(
                    || WireNavigation::get("about:blank"),
                    |navigation| checked_page_request(&navigation, source_url, &navigation.url),
                );
                request.replace = true;
                let opened = self
                    .open_page_window(
                        tab,
                        place.clone(),
                        source_url,
                        window_id,
                        name,
                        &request,
                        keep_opener,
                        in_background,
                    )
                    .await;
                if let Some(popup) = opened {
                    set_navigation(navigations, popup, request);
                } else if keep_opener {
                    let closed = WireWindowMessage::State {
                        window_id,
                        url: None,
                        closed: true,
                    };
                    let message = WireCrossProcessMessage::Window(closed);
                    self.state.mail_window(&place, message).await;
                }
            }
            WireWindowMessage::CloseSelf if child_frame.is_none() => {
                self.close_page_window(tab.tab_id).await;
            }
            WireWindowMessage::Disown { window_id: None } if child_frame.is_none() => {
                self.disown_page_window(tab.tab_id).await;
            }
            WireWindowMessage::Disown {
                window_id: Some(id),
            } => {
                if let Some(route) = self.window_route(tab, id).filter(|route| route.to_popup) {
                    self.disown_page_window(route.target.tab_id).await;
                    let disown = WireWindowMessage::Disown { window_id: None };
                    self.state
                        .mail_window(&route.target, WireCrossProcessMessage::Window(disown))
                        .await;
                }
            }
            WireWindowMessage::CloseSelf
            | WireWindowMessage::Disown { .. }
            // The caller of this function took these out already.
            | WireWindowMessage::CopyText { .. }
            | WireWindowMessage::Download { .. }
            | WireWindowMessage::History(_)
            | WireWindowMessage::HistoryChanged
            | WireWindowMessage::State { .. } => {}
        }
    }

    /// Open a tab next to `tab` for its page. Return the new tab, or `None` when it is refused.
    #[allow(clippy::too_many_arguments)]
    async fn open_page_window(
        &self,
        tab: &TabRecord,
        opener: WindowPlace,
        source_url: &str,
        window_id: u64,
        name: String,
        request: &WireNavigation,
        keep_opener: bool,
        in_background: bool,
    ) -> Option<u64> {
        let can_open = self
            .state
            .with_window_links(|links| links.can_open(tab.tab_id, window_id));
        if !can_open || !axp_browser_ipc::is_window_id(window_id) {
            return None;
        }
        let (window, profile) = (tab.window_id, Some(tab.profile_id.as_str()));
        let opened = if in_background {
            self.open_background_tab(window, profile, &request.url)
                .await
        } else {
            self.open_sleeping_tab(window, profile, &request.url).await
        };
        let popup = match opened {
            Ok(popup) => popup,
            Err(err) => {
                eprintln!(
                    "axp-browser: tab {} could not open a window for {}: {err}",
                    tab.tab_id, request.url
                );
                return None;
            }
        };
        let opener_origin = (!opener.is_page())
            .then(|| vouched_origin(request.source_origin.as_deref(), source_url));
        let opener_id = self.state.with_window_links(|links| {
            if keep_opener {
                Some(links.add(popup, window_id, opener, opener_origin))
            } else {
                links.add_unlinked(popup);
                None
            }
        });
        let context = WireWindowContext {
            opener: opener_id.map(|window_id| WireOpener {
                window_id,
                url: Some(source_url.to_owned()),
            }),
            name,
            opened_by_page: true,
            ..WireWindowContext::default()
        };
        self.state
            .adapter()
            .open_window_context(popup, keep_opener.then_some(tab.tab_id), context)
            .await;
        Some(popup)
    }

    async fn disown_page_window(&self, tab_id: u64) {
        self.state.with_window_links(|links| links.disown(tab_id));
        self.state
            .adapter()
            .set_window_opener_url(tab_id, None)
            .await;
    }

    /// Close `tab_id` when a page opened it. The person then sees the page that opened it.
    async fn close_page_window(&self, tab_id: u64) {
        let (closable, opener) = self
            .state
            .with_window_links(|links| (links.opened_by_page(tab_id), links.opener_tab(tab_id)));
        let Ok(tab) = self.state.get_tab(tab_id).await else {
            return;
        };
        if !closable {
            return;
        }
        let was_active = self.state.active_tab_id(tab.window_id) == Some(tab_id);
        let closed = self
            .remove_tab(&ActorContext::System, tab_id, &ExecOptions::default())
            .await;
        if let Err(err) = closed {
            eprintln!("axp-browser: a page could not close tab {tab_id}: {err}");
            return;
        }
        if let Some(opener) = opener.filter(|_| was_active) {
            let _ = self.select_tab(tab.window_id, opener).await;
        }
        self.state.end_page(tab_id);
    }
}
