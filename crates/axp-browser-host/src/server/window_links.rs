//! Links between a page and the tabs that it opened.
//!
//! A page names a window in another tab by an identifier that means nothing to other pages. This
//! registry turns the identifier into a tab, so a page reaches only its opener and its own windows.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axp_browser_ipc::{WireCrossProcessMessage, WireWindowMessage, window_id};
use tokio::sync::mpsc;

use super::state::BrowserServerState;
use crate::adapter::EngineAdapter;
use crate::process_pool::origin_from_url;

/// Most tabs that one page can keep links to.
const MAX_WINDOWS_PER_TAB: usize = 64;

/// Document that is one end of a link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WindowPlace {
    pub(crate) tab_id: u64,
    /// Frame in another process than the page, by its host identifier.
    pub(crate) child_frame: Option<u64>,
    /// Frame inside the process, by the identifier that the page uses.
    pub(crate) frame_id: u64,
}

impl WindowPlace {
    pub(crate) const fn page(tab_id: u64) -> Self {
        Self {
            tab_id,
            child_frame: None,
            frame_id: 0,
        }
    }

    pub(crate) fn is_page(&self) -> bool {
        *self == Self::page(self.tab_id)
    }
}

#[derive(Debug, Clone)]
struct WindowLink {
    opener: WindowPlace,
    /// Origin of the opener when it is an iframe. The page of a tab has the origin of its address.
    opener_origin: Option<String>,
    /// Name of the popup in the page that opened it.
    popup_id: u64,
    /// Name of the opener in the popup.
    opener_id: u64,
    /// The popup can reach its opener.
    has_opener: bool,
}

/// Other end of a link, and the name that it uses for the sender.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WindowRoute {
    pub(crate) target: WindowPlace,
    pub(crate) sender_id: u64,
    pub(crate) to_popup: bool,
}

struct Peer {
    route: WindowRoute,
    origin: Option<String>,
}

/// Message for a page, in the order that senders sent them.
struct Mail {
    frame_id: u64,
    child_frame: Option<u64>,
    message: WireCrossProcessMessage,
}

/// Links by the tab that a page opened.
#[derive(Debug, Default)]
pub(crate) struct WindowLinks {
    by_popup: HashMap<u64, WindowLink>,
    opened_by_page: HashSet<u64>,
    mail: HashMap<u64, mpsc::UnboundedSender<Mail>>,
    last_id: u64,
}

impl std::fmt::Debug for Mail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mail")
            .field("frame_id", &self.frame_id)
            .finish_non_exhaustive()
    }
}

impl WindowLinks {
    /// Return whether `tab_id` can open another window under the name `popup_id`.
    pub(crate) fn can_open(&self, tab_id: u64, popup_id: u64) -> bool {
        let mut own = self
            .by_popup
            .values()
            .filter(|link| link.opener.tab_id == tab_id);
        own.clone().count() < MAX_WINDOWS_PER_TAB && !own.any(|link| link.popup_id == popup_id)
    }

    /// Record that a page opened `tab_id` and kept no link to it.
    pub(crate) fn add_unlinked(&mut self, tab_id: u64) {
        self.opened_by_page.insert(tab_id);
    }

    /// Link `popup` to the document that opened it. Return the name of the opener in the popup.
    pub(crate) fn add(
        &mut self,
        popup: u64,
        popup_id: u64,
        opener: WindowPlace,
        opener_origin: Option<String>,
    ) -> u64 {
        self.last_id += 1;
        let opener_id = window_id(self.last_id, true);
        self.opened_by_page.insert(popup);
        self.by_popup.insert(
            popup,
            WindowLink {
                opener,
                opener_origin,
                popup_id,
                opener_id,
                has_opener: true,
            },
        );
        opener_id
    }

    pub(crate) fn opened_by_page(&self, tab_id: u64) -> bool {
        self.opened_by_page.contains(&tab_id)
    }

    /// Return the tab of the page that opened `tab_id`.
    pub(crate) fn opener_tab(&self, tab_id: u64) -> Option<u64> {
        self.by_popup.get(&tab_id).map(|link| link.opener.tab_id)
    }

    /// Find the window that a page of `tab_id` calls `id`.
    pub(crate) fn route(&self, tab_id: u64, id: u64) -> Option<WindowRoute> {
        self.peers(tab_id)
            .into_iter()
            .find(|(own_id, _)| *own_id == id)
            .map(|(_, peer)| peer.route)
    }

    /// Return the windows that `tab_id` has links to, by the name that `tab_id` uses.
    fn peers(&self, tab_id: u64) -> Vec<(u64, Peer)> {
        let opener = self
            .by_popup
            .get(&tab_id)
            .filter(|link| link.has_opener)
            .map(|link| {
                let route = WindowRoute {
                    target: link.opener.clone(),
                    sender_id: link.popup_id,
                    to_popup: false,
                };
                let origin = link.opener_origin.clone();
                (link.opener_id, Peer { route, origin })
            });
        let popups = self
            .by_popup
            .iter()
            .filter(|(_, link)| link.opener.tab_id == tab_id)
            .map(|(&popup, link)| {
                let route = WindowRoute {
                    target: WindowPlace::page(popup),
                    sender_id: link.opener_id,
                    to_popup: true,
                };
                (
                    link.popup_id,
                    Peer {
                        route,
                        origin: None,
                    },
                )
            });
        opener.into_iter().chain(popups).collect()
    }

    /// Return every page that knows `tab_id`, also an opener that `tab_id` gave up.
    fn observers(&self, tab_id: u64) -> Vec<Peer> {
        let mut peers: Vec<Peer> = self.peers(tab_id).into_iter().map(|(_, p)| p).collect();
        if let Some(link) = self.by_popup.get(&tab_id).filter(|link| !link.has_opener) {
            peers.push(Peer {
                route: WindowRoute {
                    target: link.opener.clone(),
                    sender_id: link.popup_id,
                    to_popup: false,
                },
                origin: link.opener_origin.clone(),
            });
        }
        peers
    }

    /// Stop `popup` from reaching its opener. The opener still reaches the popup.
    pub(crate) fn disown(&mut self, popup: u64) {
        if let Some(link) = self.by_popup.get_mut(&popup) {
            link.has_opener = false;
        }
    }

    /// Remove every link of `tab_id` and return the pages that knew it.
    fn sever(&mut self, tab_id: u64) -> Vec<Peer> {
        let observers = self.observers(tab_id);
        self.by_popup.remove(&tab_id);
        self.by_popup.retain(|_, link| link.opener.tab_id != tab_id);
        observers
    }
}

impl<A: EngineAdapter + 'static> BrowserServerState<A> {
    /// Run `f` with the window links.
    pub(crate) fn with_window_links<R: Default>(&self, f: impl FnOnce(&mut WindowLinks) -> R) -> R {
        self.window_links
            .lock()
            .map(|mut links| f(&mut links))
            .unwrap_or_default()
    }

    /// Queue `message` for the document at `place`. A busy page does not hold up the caller.
    pub(crate) async fn mail_window(&self, place: &WindowPlace, message: WireCrossProcessMessage) {
        let Ok(tab) = self.get_tab(place.tab_id).await else {
            return;
        };
        if !tab.has_page() {
            return;
        }
        let mail = Mail {
            frame_id: tab.root_frame_id,
            child_frame: place.child_frame,
            message,
        };
        let waker = self.tab_waker();
        let adapter = Arc::clone(&self.adapter);
        let tab_id = place.tab_id;
        self.with_window_links(|links| {
            let mail = match links.mail.get(&tab_id) {
                None => mail,
                Some(queue) => match queue.send(mail) {
                    Ok(()) => return,
                    Err(refused) => refused.0,
                },
            };
            let (queue, mut inbox) = mpsc::unbounded_channel::<Mail>();
            let _ = queue.send(mail);
            links.mail.insert(tab_id, queue);
            tokio::spawn(async move {
                while let Some(mail) = inbox.recv().await {
                    let sent = adapter
                        .deliver_window_message(mail.frame_id, mail.child_frame, mail.message)
                        .await;
                    // The page can be gone by now, and then nobody waits for the message.
                    if sent.is_ok()
                        && let Some(waker) = &waker
                    {
                        waker.wake(tab_id);
                    }
                }
            });
        });
    }

    async fn mail_window_state(&self, peer: &Peer, url: Option<&str>, closed: bool) {
        let state = WireWindowMessage::State {
            window_id: peer.route.sender_id,
            url: url.map(str::to_owned),
            closed,
        };
        self.mail_window(&peer.route.target, WireCrossProcessMessage::Window(state))
            .await;
    }

    /// Tell the linked pages that `tab_id` now shows `url`, or that its new page cut the links.
    pub(crate) async fn report_window_document(&self, tab_id: u64, url: &str) {
        if self.adapter().take_window_severed(tab_id).await {
            self.sever_window(tab_id).await;
            return;
        }
        let observers = self.with_window_links(|links| links.observers(tab_id));
        let origin = origin_from_url(url);
        for peer in observers {
            let target_tab = peer.route.target.tab_id;
            if peer.route.to_popup {
                self.adapter()
                    .set_window_opener_url(target_tab, Some(url.to_owned()))
                    .await;
            }
            let peer_origin = match &peer.origin {
                Some(origin) => origin.clone(),
                None => match self.get_tab(target_tab).await {
                    Ok(tab) => origin_from_url(&tab.url),
                    Err(_) => continue,
                },
            };
            let shown = (origin != "null" && origin == peer_origin).then_some(url);
            self.mail_window_state(&peer, shown, false).await;
        }
    }

    /// Cut every link of `tab_id`. The linked pages see a closed window.
    pub(crate) async fn sever_window(&self, tab_id: u64) {
        let observers = self.with_window_links(|links| links.sever(tab_id));
        for peer in observers {
            if peer.route.to_popup {
                self.adapter()
                    .set_window_opener_url(peer.route.target.tab_id, None)
                    .await;
            }
            self.mail_window_state(&peer, None, true).await;
        }
    }

    /// Forget the closed tab `tab_id` and tell the linked pages.
    pub(crate) async fn forget_window(&self, tab_id: u64) {
        self.sever_window(tab_id).await;
        self.with_window_links(|links| {
            links.opened_by_page.remove(&tab_id);
            links.mail.remove(&tab_id);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_reaches_only_its_opener_and_its_own_windows() {
        let mut links = WindowLinks::default();
        let popup_id = window_id(5, false);
        let opener_id = links.add(2, popup_id, WindowPlace::page(1), None);

        let to_popup = links
            .route(1, popup_id)
            .expect("the opener knows its popup");
        assert_eq!((to_popup.target.tab_id, to_popup.sender_id), (2, opener_id));
        let to_opener = links
            .route(2, opener_id)
            .expect("the popup knows its opener");
        assert_eq!(
            (to_opener.target.tab_id, to_opener.sender_id),
            (1, popup_id)
        );
        assert_eq!(links.route(3, popup_id), None);
        assert_eq!(links.route(2, popup_id), None);
        assert!(!links.can_open(1, popup_id) && links.can_open(2, popup_id));

        links.disown(2);
        assert_eq!(links.route(2, opener_id), None);
        assert!(links.route(1, popup_id).is_some());
        assert_eq!(links.sever(2).len(), 1);
        assert_eq!(links.route(1, popup_id), None);
        assert!(links.opened_by_page(2));
    }

    #[test]
    fn a_page_can_open_a_limited_number_of_windows() {
        let mut links = WindowLinks::default();
        for popup in 0..MAX_WINDOWS_PER_TAB as u64 {
            assert!(links.can_open(1000, window_id(popup, false)));
            links.add(
                popup,
                window_id(popup, false),
                WindowPlace::page(1000),
                None,
            );
        }
        assert!(!links.can_open(1000, window_id(999, false)));
    }
}
