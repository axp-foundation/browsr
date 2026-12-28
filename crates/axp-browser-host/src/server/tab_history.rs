//! Bounded per-tab session history and active-tab tracking for the host server.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axp_browser_ipc::{WireHistoryContext, WireHistoryEntry, WireHistoryStep, WireNavigation};
use axp_browser_proto::LoadErrorKind;
use tokio::sync::{Mutex, Notify};

use crate::commands::SentForm;

/// Maximum number of history entries retained per tab.
pub const MAX_TAB_HISTORY: usize = 64;

/// Summary of a tab's current session history cursor and bounds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HistoryState {
    /// Zero-based index of the active entry.
    pub index: usize,
    /// Total number of entries stored for the tab.
    pub len: usize,
    /// Whether stepping backward is possible (`index > 0`).
    pub can_go_back: bool,
    /// Whether stepping forward is possible (`index + 1 < len`).
    pub can_go_forward: bool,
}

/// Longest entry address that a page can set.
const MAX_ENTRY_URL_BYTES: usize = 64 * 1024;
/// Largest `history.state` that an entry keeps.
const MAX_ENTRY_STATE_BYTES: usize = 512 * 1024;
/// Most bytes of entries that go to a document when it loads again.
const MAX_CONTEXT_BYTES: usize = 1024 * 1024;
/// Most form bytes that one tab keeps. The oldest forms go first.
const MAX_FORM_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone)]
struct HistoryEntry {
    /// Document that made the entry. Entries of one document need no page load between them.
    document: u64,
    /// Name of the entry in its document.
    key: u32,
    url: String,
    /// `history.state` as the page sent it.
    state: Option<String>,
    /// Scroll position in whole CSS pixels.
    scroll: (u32, u32),
    /// The page restores its scroll position itself.
    manual_scroll: bool,
    /// Form that the document answers. A reload sends it again.
    form: Option<Arc<WireNavigation>>,
}

impl HistoryEntry {
    fn form_bytes(&self) -> usize {
        let post = self.form.as_ref().and_then(|form| form.post.as_ref());
        post.map_or(0, |post| post.body.len())
    }

    /// Return the form of this entry for an entry at `url` that the page makes itself.
    ///
    /// Only a move to another place in the page keeps the form. A page that sets its address
    /// asks for a plain load of that address.
    fn form_at(&self, url: &str) -> Option<Arc<WireNavigation>> {
        let page = |url: &str| url.split('#').next().map(str::to_owned);
        let has_moved = self.url != url && page(&self.url) == page(url);
        self.form.clone().filter(|_| has_moved)
    }

    fn bytes(&self) -> usize {
        self.url.len() + self.state.as_ref().map_or(0, String::len)
    }
}

/// Entry that a Back or Forward command leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HistoryTarget {
    pub(crate) index: usize,
    pub(crate) url: String,
    /// Name of the entry for the current document. `None` when another document made the entry.
    pub(crate) own_key: Option<u32>,
    /// Form that a load of the entry sends again.
    pub(crate) form: Option<SentForm>,
}

/// Page load that failed. The tab shows it until another load, or a step back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LoadFailure {
    pub(crate) kind: LoadErrorKind,
    /// Address that did not load.
    pub(crate) url: String,
    /// Change that the load makes to the session history.
    pub(crate) load: HistoryLoad,
    /// Form that the load sent.
    pub(crate) form: Option<Arc<WireNavigation>>,
}

/// Page load that changes the session history of a tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HistoryLoad {
    /// A new entry after the current one.
    Push,
    /// Another document in the current entry.
    Replace,
    /// The entry at this index again.
    Entry(usize),
}

/// What the history steps of a page change for its tab.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct AppliedSteps {
    /// New address of the tab.
    pub(crate) url: Option<String>,
    /// The page added an entry.
    pub(crate) pushed: bool,
    /// Entry of another document that the page asked for, relative to the current one.
    pub(crate) go: Option<i32>,
}

/// Return whether the document at `page` can show the address `next` without a page load.
fn is_own_address(page: &str, next: &str) -> bool {
    if next.len() > MAX_ENTRY_URL_BYTES {
        return false;
    }
    let (Ok(mut page), Ok(mut next)) = (url::Url::parse(page), url::Url::parse(next)) else {
        return false;
    };
    let same_site = matches!(page.scheme(), "http" | "https")
        && page.origin() == next.origin()
        && page.username() == next.username()
        && page.password() == next.password();
    page.set_fragment(None);
    next.set_fragment(None);
    same_site || page == next
}

#[derive(Debug, Clone, Default)]
struct TabHistory {
    entries: Vec<HistoryEntry>,
    index: usize,
    failure: Option<LoadFailure>,
    script_redirects: usize,
    last_document: u64,
    /// Held while the host fetches steps from the page and follows them.
    step_gate: Arc<Mutex<()>>,
}

impl TabHistory {
    /// Return the entry of a new document at `url`.
    fn new_entry(&mut self, url: String) -> HistoryEntry {
        self.last_document += 1;
        HistoryEntry {
            document: self.last_document,
            key: 0,
            url,
            state: None,
            scroll: (0, 0),
            manual_scroll: false,
            form: None,
        }
    }

    fn current(&self) -> Option<&HistoryEntry> {
        self.entries.get(self.index)
    }

    /// Return the place of the entry that `document` calls `key`.
    fn position_of(&self, document: u64, key: u32) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.document == document && entry.key == key)
    }

    /// Add `entry` after the current one and move to it.
    fn push(&mut self, entry: HistoryEntry) {
        self.entries.truncate(self.index.saturating_add(1));
        self.entries.push(entry);
        if self.entries.len() > MAX_TAB_HISTORY {
            self.entries.remove(0);
        }
        self.index = self.entries.len().saturating_sub(1);
    }

    /// Return the place of the document that `load` starts.
    fn context(&self, load: HistoryLoad) -> WireHistoryContext {
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        let len = self.entries.len();
        let at = |index: usize| WireHistoryContext {
            before: count(index),
            after: count(len.saturating_sub(index.saturating_add(1))),
            ..WireHistoryContext::default()
        };
        let index = match load {
            HistoryLoad::Push => {
                return WireHistoryContext {
                    before: count(self.index.saturating_add(1).min(len)),
                    ..WireHistoryContext::default()
                };
            }
            HistoryLoad::Replace => return at(self.index),
            HistoryLoad::Entry(index) => index,
        };
        let Some(target) = self.entries.get(index) else {
            return at(index);
        };
        let mut room = MAX_CONTEXT_BYTES.saturating_sub(target.bytes());
        let mut fits = |entry: &&HistoryEntry| {
            let left = room.checked_sub(entry.bytes());
            room = left.unwrap_or(0);
            entry.document == target.document && left.is_some()
        };
        let first = index
            - self.entries[..index]
                .iter()
                .rev()
                .take_while(&mut fits)
                .count();
        let end = index
            + 1
            + self.entries[index + 1..]
                .iter()
                .take_while(&mut fits)
                .count();
        WireHistoryContext {
            before: count(first),
            after: count(len - end),
            entries: self.entries[first..end]
                .iter()
                .map(|entry| WireHistoryEntry {
                    key: entry.key,
                    url: entry.url.clone(),
                    state: entry.state.clone(),
                    scroll: entry.scroll,
                    manual_scroll: entry.manual_scroll,
                })
                .collect(),
            index: count(index - first),
        }
    }

    /// Record that the document of `load` came from `url`.
    fn commit(&mut self, load: HistoryLoad, url: String) {
        self.failure = None;
        match load {
            HistoryLoad::Push => {
                let entry = self.new_entry(url);
                self.push(entry);
            }
            HistoryLoad::Replace => {
                let entry = self.new_entry(url);
                let index = self.index;
                match self.entries.get_mut(index) {
                    Some(slot) => *slot = entry,
                    None => self.push(entry),
                }
            }
            HistoryLoad::Entry(index) => {
                let next_document = self.last_document + 1;
                let Some(entry) = self.entries.get_mut(index) else {
                    return;
                };
                self.index = index;
                if !is_own_address(&entry.url, &url) {
                    entry.document = next_document;
                    (entry.scroll, entry.manual_scroll) = ((0, 0), false);
                    self.last_document = next_document;
                }
                entry.url = url;
                entry.form = None;
            }
        }
    }

    /// Keep `form`, which the current document answers.
    fn remember_form(&mut self, form: Arc<WireNavigation>) {
        if let Some(entry) = self.entries.get_mut(self.index) {
            entry.form = Some(form);
        }
        let mut excess = self
            .entries
            .iter()
            .map(HistoryEntry::form_bytes)
            .sum::<usize>()
            .saturating_sub(MAX_FORM_BYTES);
        for entry in &mut self.entries {
            if excess == 0 {
                break;
            }
            excess = excess.saturating_sub(entry.form_bytes());
            entry.form = None;
        }
    }

    /// Follow `steps` of the page at `page_url`. Skip a step that the page has no right to.
    fn apply(&mut self, page_url: &str, steps: Vec<WireHistoryStep>) -> AppliedSteps {
        let mut applied = AppliedSteps::default();
        let Some(document) = self.current().map(|entry| entry.document) else {
            return applied;
        };
        let kept = |state: Option<String>| state.filter(|s| s.len() <= MAX_ENTRY_STATE_BYTES);
        for step in steps {
            match step {
                WireHistoryStep::Push { url, key, state } if is_own_address(page_url, &url) => {
                    applied.url = Some(url.clone());
                    applied.pushed = true;
                    let form = self.current().and_then(|entry| entry.form_at(&url));
                    let manual_scroll = self.current().is_some_and(|entry| entry.manual_scroll);
                    self.push(HistoryEntry {
                        document,
                        key,
                        url,
                        state: kept(state),
                        scroll: (0, 0),
                        manual_scroll,
                        form,
                    });
                }
                WireHistoryStep::Replace { url, key, state } if is_own_address(page_url, &url) => {
                    let index = self.index;
                    if let Some(entry) = self.entries.get_mut(index) {
                        applied.url = Some(url.clone());
                        *entry = HistoryEntry {
                            document,
                            key,
                            form: entry.form_at(&url),
                            url,
                            state: kept(state),
                            scroll: entry.scroll,
                            manual_scroll: entry.manual_scroll,
                        };
                    }
                }
                WireHistoryStep::Select { key, .. } => {
                    if let Some(index) = self.position_of(document, key) {
                        self.index = index;
                        applied.url = Some(self.entries[index].url.clone());
                    }
                }
                WireHistoryStep::Go { delta } => applied.go = Some(delta),
                WireHistoryStep::ScrollMode { key, manual } => {
                    if let Some(index) = self.position_of(document, key) {
                        self.entries[index].manual_scroll = manual;
                    }
                }
                WireHistoryStep::Scrolled { key, to } => {
                    if let Some(index) = self.position_of(document, key) {
                        self.entries[index].scroll = to;
                    }
                }
                WireHistoryStep::Push { .. } | WireHistoryStep::Replace { .. } => {}
            }
        }
        applied
    }

    /// Return the place that the tab shows. A failed load has the place it was going to.
    fn shown_index(&self) -> usize {
        match self.failure.as_ref().map(|failure| failure.load) {
            Some(HistoryLoad::Push) => self.index.saturating_add(1),
            Some(HistoryLoad::Entry(index)) => index,
            Some(HistoryLoad::Replace) | None => self.index,
        }
    }

    /// Return the entry `delta` steps from the one that the tab shows.
    fn target(&self, delta: i32) -> Option<HistoryTarget> {
        let index = self
            .shown_index()
            .checked_add_signed(isize::try_from(delta).ok()?)?;
        if delta > 0 && matches!(&self.failure, Some(f) if f.load == HistoryLoad::Push) {
            return None;
        }
        self.target_at(index, delta)
    }

    fn target_at(&self, index: usize, delta: i32) -> Option<HistoryTarget> {
        let entry = self.entries.get(index)?;
        let is_own = self
            .current()
            .is_some_and(|current| current.document == entry.document);
        Some(HistoryTarget {
            index,
            url: entry.url.clone(),
            own_key: is_own.then_some(entry.key),
            form: entry.form.clone().map(|request| SentForm {
                id: entry.document,
                delta,
                request,
            }),
        })
    }

    fn state(&self) -> HistoryState {
        let index = self.shown_index();
        // A new address that fails takes the place of the entries ahead, like one that loads.
        let len = match &self.failure {
            Some(failure) if failure.load == HistoryLoad::Push => index.saturating_add(1),
            _ => self.entries.len(),
        };
        HistoryState {
            index,
            len,
            can_go_back: index > 0,
            can_go_forward: index.saturating_add(1) < len,
        }
    }
}

/// Handle that makes the live loop run a tab.
#[derive(Debug, Clone, Default)]
pub(crate) struct TabWaker {
    touched: Arc<std::sync::Mutex<HashSet<u64>>>,
    live_wake: Arc<Notify>,
}

impl TabWaker {
    /// Make the live loop run `tab_id` now.
    pub(crate) fn wake(&self, tab_id: u64) {
        self.touched
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(tab_id);
        self.live_wake.notify_one();
    }
}

/// Host-owned store mapping open tab IDs to bounded session history stacks.
#[derive(Default, Debug)]
pub(crate) struct TabHistoryStore {
    stacks: HashMap<u64, TabHistory>,
    active_tab_id: Option<u64>,
    /// Tabs whose page received input or an action since the live loop last looked.
    waker: TabWaker,
    /// One gate per sleeping tab, held while its page loads.
    load_gates: HashMap<u64, Arc<Mutex<()>>>,
}

impl TabHistoryStore {
    /// Return the shared wakeup handle notified whenever tabs are opened, navigated, or interacted with.
    pub(crate) fn live_wake(&self) -> Arc<Notify> {
        Arc::clone(&self.waker.live_wake)
    }

    /// Return a handle that wakes tabs without this store.
    pub(crate) fn waker(&self) -> TabWaker {
        self.waker.clone()
    }

    /// Make the live loop run `tab_id` now. An idle page can have new timers or requests.
    pub(crate) fn touch_tab(&mut self, tab_id: u64) {
        self.waker.wake(tab_id);
    }

    /// Return the tabs that [`Self::touch_tab`] named since the last call.
    pub(crate) fn take_touched_tabs(&mut self) -> HashSet<u64> {
        std::mem::take(
            &mut *self
                .waker
                .touched
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    /// Return the gate that serializes page loads of the sleeping tab `tab_id`.
    pub(crate) fn load_gate(&mut self, tab_id: u64) -> Arc<Mutex<()>> {
        Arc::clone(self.load_gates.entry(tab_id).or_default())
    }

    /// Initialize a newly opened tab's history at `url` and mark it active.
    pub(crate) fn init_tab(&mut self, tab_id: u64, url: String) {
        let mut stack = TabHistory::default();
        stack.commit(HistoryLoad::Push, url);
        self.stacks.insert(tab_id, stack);
        self.active_tab_id = Some(tab_id);
        self.waker.live_wake.notify_one();
    }

    /// Return the gate that keeps the history steps of `tab_id` in order.
    pub(crate) fn step_gate(&self, tab_id: u64) -> Option<Arc<Mutex<()>>> {
        self.stacks
            .get(&tab_id)
            .map(|stack| Arc::clone(&stack.step_gate))
    }

    /// Return the place of the document that `load` starts in `tab_id`.
    pub(crate) fn context(&self, tab_id: u64, load: HistoryLoad) -> WireHistoryContext {
        self.stacks
            .get(&tab_id)
            .map_or_else(WireHistoryContext::default, |stack| stack.context(load))
    }

    /// Record that the document of `load` in `tab_id` came from `url`.
    pub(crate) fn commit(&mut self, tab_id: u64, load: HistoryLoad, url: String) -> HistoryState {
        let stack = self.stacks.entry(tab_id).or_default();
        stack.commit(load, url);
        stack.state()
    }

    /// Keep `form`, which the current document of `tab_id` answers.
    pub(crate) fn remember_form(&mut self, tab_id: u64, form: Arc<WireNavigation>) {
        if let Some(stack) = self.stacks.get_mut(&tab_id) {
            stack.remember_form(form);
        }
    }

    /// Follow the history steps of the page at `page_url` in `tab_id`.
    pub(crate) fn apply_steps(
        &mut self,
        tab_id: u64,
        page_url: &str,
        steps: Vec<WireHistoryStep>,
    ) -> AppliedSteps {
        self.stacks
            .get_mut(&tab_id)
            .map_or_else(AppliedSteps::default, |stack| stack.apply(page_url, steps))
    }

    /// Return the place of the document that `tab_id` has loaded.
    pub(crate) fn index(&self, tab_id: u64) -> usize {
        self.stacks.get(&tab_id).map_or(0, |stack| stack.index)
    }

    /// Return the entry of the document that `tab_id` has loaded.
    pub(crate) fn document_entry(&self, tab_id: u64) -> Option<HistoryTarget> {
        let stack = self.stacks.get(&tab_id)?;
        stack.target_at(stack.index, 0)
    }

    /// Return the load of `tab_id` that failed last, with the form that a new try sends.
    pub(crate) fn failure(&self, tab_id: u64) -> Option<(&LoadFailure, Option<SentForm>)> {
        let stack = self.stacks.get(&tab_id)?;
        let failure = stack.failure.as_ref()?;
        let form = failure.form.clone().map(|request| SentForm {
            id: stack.last_document.saturating_add(1),
            delta: 0,
            request,
        });
        Some((failure, form))
    }

    /// Remember a load of `tab_id` that failed. Return `false` for a closed tab.
    pub(crate) fn set_failure(&mut self, tab_id: u64, failure: LoadFailure) -> bool {
        self.stacks
            .get_mut(&tab_id)
            .map(|stack| stack.failure = Some(failure))
            .is_some()
    }

    /// Forget the failed load of `tab_id`. Return whether there was one.
    pub(crate) fn clear_failure(&mut self, tab_id: u64) -> bool {
        self.stacks
            .get_mut(&tab_id)
            .is_some_and(|stack| stack.failure.take().is_some())
    }

    /// Return the entry `delta` steps from the one that `tab_id` shows.
    pub(crate) fn target(&self, tab_id: u64, delta: i32) -> Option<HistoryTarget> {
        self.stacks.get(&tab_id)?.target(delta)
    }

    /// Attempt to consume one script-redirect slot for `tab_id` up to `limit`.
    ///
    /// Returns `true` when allowed (and increments the counter), or `false` when the cap is reached.
    pub(crate) fn try_consume_script_redirect(&mut self, tab_id: u64, limit: usize) -> bool {
        let Some(stack) = self.stacks.get_mut(&tab_id) else {
            return false;
        };
        if stack.script_redirects >= limit {
            return false;
        }
        stack.script_redirects = stack.script_redirects.saturating_add(1);
        true
    }

    /// Reset the consecutive script-redirect counter for `tab_id` after real user input.
    pub(crate) fn reset_script_redirects(&mut self, tab_id: u64) {
        if let Some(stack) = self.stacks.get_mut(&tab_id) {
            stack.script_redirects = 0;
        }
        self.waker.live_wake.notify_one();
    }

    /// Return the current [`HistoryState`] for `tab_id`.
    pub(crate) fn state(&self, tab_id: u64) -> HistoryState {
        self.stacks
            .get(&tab_id)
            .map_or_else(HistoryState::default, TabHistory::state)
    }

    /// Return the currently active tab ID, if any tab is open.
    pub(crate) const fn active_tab_id(&self) -> Option<u64> {
        self.active_tab_id
    }

    /// Set the active tab ID.
    pub(crate) const fn set_active_tab(&mut self, tab_id: u64) {
        self.active_tab_id = Some(tab_id);
    }

    /// Drop a closed tab's history and reassign `active_tab_id` if needed.
    pub(crate) fn remove_tab(&mut self, tab_id: u64) {
        self.stacks.remove(&tab_id);
        self.load_gates.remove(&tab_id);
        if self.active_tab_id == Some(tab_id) {
            self.active_tab_id = self.stacks.keys().copied().min();
        }
    }
}

impl<A: crate::adapter::EngineAdapter + 'static> crate::server::BrowserServerState<A> {
    /// Return `tab_id` with its current history position, for the browser controls.
    pub(crate) fn active_tab_view(&self, tab_id: Option<u64>) -> crate::server::ActiveTab {
        let history = tab_id
            .and_then(|id| Some(self.tab_history.lock().ok()?.state(id)))
            .unwrap_or_default();
        crate::server::ActiveTab {
            id: tab_id,
            can_go_back: history.can_go_back,
            can_go_forward: history.can_go_forward,
        }
    }
}

#[cfg(test)]
#[path = "tab_history_tests.rs"]
mod tests;
