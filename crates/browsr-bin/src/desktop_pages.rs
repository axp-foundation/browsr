//! One worker per tab for input, page images and titles.
//!
//! A page answers only between its scripts. The window loop never waits for it, so a busy page
//! cannot block the window, its tabs or other pages.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};

use browsr_host::{ActorContext, BrowserServerState, EngineAdapter, cursor_kind};
use browsr_ipc::{WireInputEvent, WireInputFollowUp, WireNavigation};
use browsr_present::ViewerInputEvent;
use browsr_proto::{CursorKind, HostEvent};
use tokio::sync::{Mutex, Notify, mpsc};
use tokio::task::AbortHandle;

use crate::desktop::DESKTOP_WINDOW_ID;
use crate::desktop_frame::{PageImage, capture_page_image, page_menu, viewer_to_wire_input};
use crate::desktop_settings::PageTitle;
use crate::desktop_transport::{ViewerInputReader, WindowWriter};

/// Input events that wait for one page. A page that takes none loses later ones.
const PAGE_INPUT_CAPACITY: usize = 256;

/// Input events that a page takes before it shows a new image.
const INPUT_BATCH: usize = 64;

const MIDDLE_BUTTON: u8 = 1;

/// Characters of copied text in one event. Each one takes at most six bytes there.
const COPY_PART_CHARS: usize = 8 * 1024;

/// Result of page work for the window loop.
pub(crate) enum PageReport {
    /// The page took input.
    InputDone { tab_id: u64 },
    /// Input asked for a page load.
    Navigate {
        tab_id: u64,
        request: WireNavigation,
    },
    /// The person pressed a history button of the mouse in the page.
    Step { tab_id: u64, forward: bool },
    /// The page reported its title.
    Title { tab_id: u64, title: PageTitle },
    /// Work for the window ended with an address to open in a new tab.
    OpenTab { url: String },
    /// The window takes no more images.
    WindowGone(String),
}

struct Window<A: EngineAdapter + 'static> {
    state: Arc<BrowserServerState<A>>,
    writer: Mutex<(WindowWriter, u64)>,
    /// Cursor that the window shows over the page.
    cursor: Mutex<Option<CursorKind>>,
    image: StdMutex<(u32, u32)>,
    devtools_open: AtomicBool,
    reports: mpsc::UnboundedSender<PageReport>,
}

/// Work flags of one page. Repeated requests join into one.
#[derive(Default)]
struct Requests {
    show: AtomicBool,
    title: AtomicBool,
    wake: Notify,
}

struct PageWorker {
    input: mpsc::Sender<ViewerInputEvent>,
    requests: Arc<Requests>,
}

/// Page workers of the window.
pub(crate) struct PageWorkers<A: EngineAdapter + 'static> {
    window: Arc<Window<A>>,
    workers: HashMap<u64, PageWorker>,
    reports: mpsc::UnboundedReceiver<PageReport>,
}

impl<A: EngineAdapter + 'static> PageWorkers<A> {
    pub(crate) fn new(
        state: Arc<BrowserServerState<A>>,
        writer: WindowWriter,
        image: (u32, u32),
    ) -> Self {
        let (report_tx, reports) = mpsc::unbounded_channel();
        Self {
            window: Arc::new(Window {
                state,
                writer: Mutex::new((writer, 0)),
                cursor: Mutex::new(None),
                image: StdMutex::new(image),
                devtools_open: AtomicBool::new(false),
                reports: report_tx,
            }),
            workers: HashMap::new(),
            reports,
        }
    }

    /// Set the size of the next images in pixels.
    pub(crate) fn set_image_size(&self, size: (u32, u32)) {
        *self
            .window
            .image
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = size;
    }

    /// Add developer data to the next images, or leave it out.
    pub(crate) fn set_devtools_open(&self, open: bool) {
        self.window.devtools_open.store(open, Ordering::Relaxed);
    }

    /// Return the sender for work that reports to the window loop.
    pub(crate) fn report_sender(&self) -> mpsc::UnboundedSender<PageReport> {
        self.window.reports.clone()
    }

    /// Wait for the next result. Cancelling the wait loses nothing.
    pub(crate) async fn next_report(&mut self) -> PageReport {
        match self.reports.recv().await {
            Some(report) => report,
            None => std::future::pending().await,
        }
    }

    /// Send `text` to the clipboard of the window.
    pub(crate) async fn copy_text(&self, text: &str) -> Result<(), String> {
        self.window.copy_text(text, false).await
    }

    /// Send `event` to the window.
    pub(crate) async fn send_event(&self, event: &HostEvent) -> Result<(), String> {
        let mut writer = self.window.writer.lock().await;
        writer
            .0
            .send_event(event)
            .await
            .map_err(|err| format!("send event failed: {err}"))
    }

    /// Queue `event` for the page of `tab_id`.
    pub(crate) fn input(&mut self, tab_id: u64, event: ViewerInputEvent) {
        if let Err(err) = self.worker(tab_id).input.try_send(event) {
            eprintln!("browsr desktop: page of tab {tab_id} dropped input: {err}");
        }
    }

    /// Show the page of `tab_id` in the window while that tab is active.
    pub(crate) fn show(&mut self, tab_id: u64) {
        let requests = &self.worker(tab_id).requests;
        requests.show.store(true, Ordering::Release);
        requests.wake.notify_one();
    }

    /// Ask the page of `tab_id` for its title.
    pub(crate) fn read_title(&mut self, tab_id: u64) {
        let requests = &self.worker(tab_id).requests;
        requests.title.store(true, Ordering::Release);
        requests.wake.notify_one();
    }

    /// Forget closed tabs. Each worker ends after the work that it has.
    pub(crate) fn retain_open(&mut self) {
        let state = &self.window.state;
        let open: Vec<u64> = state
            .list_snapshots()
            .iter()
            .map(|tab| tab.tab_id)
            .collect();
        self.workers.retain(|tab_id, _| open.contains(tab_id));
    }

    fn worker(&mut self, tab_id: u64) -> &PageWorker {
        let window = &self.window;
        self.workers.entry(tab_id).or_insert_with(|| {
            let (input, input_rx) = mpsc::channel(PAGE_INPUT_CAPACITY);
            let requests = Arc::new(Requests::default());
            tokio::spawn(run_page_worker(
                Arc::clone(window),
                tab_id,
                input_rx,
                Arc::clone(&requests),
            ));
            PageWorker { input, requests }
        })
    }
}

async fn run_page_worker<A: EngineAdapter + 'static>(
    window: Arc<Window<A>>,
    tab_id: u64,
    mut input: mpsc::Receiver<ViewerInputEvent>,
    requests: Arc<Requests>,
) {
    let mut events = Vec::new();
    loop {
        tokio::select! {
            count = input.recv_many(&mut events, INPUT_BATCH) => {
                if count == 0 {
                    return;
                }
            }
            () = requests.wake.notified() => {}
        }
        let mut show = false;
        if !events.is_empty() {
            show = window.send_input(tab_id, join_events(&mut events)).await;
        }
        show |= requests.show.swap(false, Ordering::AcqRel);
        if show && let Err(err) = window.show(tab_id).await {
            let _ = window.reports.send(PageReport::WindowGone(err));
            return;
        }
        if requests.title.swap(false, Ordering::AcqRel) {
            window.read_title(tab_id).await;
        }
    }
}

/// Take `events`. Join wheel steps that follow each other, and keep the last of such moves.
fn join_events(events: &mut Vec<ViewerInputEvent>) -> Vec<ViewerInputEvent> {
    let mut joined: Vec<ViewerInputEvent> = Vec::with_capacity(events.len());
    for event in events.drain(..) {
        if let ViewerInputEvent::Wheel { dx, dy } = event
            && let Some(ViewerInputEvent::Wheel { dx: x, dy: y }) = joined.last_mut()
        {
            *x += dx;
            *y += dy;
            continue;
        }
        if matches!(event, ViewerInputEvent::PointerMove { .. })
            && let Some(last @ ViewerInputEvent::PointerMove { .. }) = joined.last_mut()
        {
            *last = event;
            continue;
        }
        if matches!(event, ViewerInputEvent::DragStep { .. })
            && let Some(last @ ViewerInputEvent::DragStep { .. }) = joined.last_mut()
        {
            *last = event;
            continue;
        }
        joined.push(event);
    }
    joined
}

impl<A: EngineAdapter + 'static> Window<A> {
    /// Send `events` to the page. Return `true` when the page needs a new image.
    async fn send_input(&self, tab_id: u64, events: Vec<ViewerInputEvent>) -> bool {
        let mut changed = false;
        for event in events {
            // The person has not seen the page of a sleeping tab.
            if !self.has_page(tab_id).await {
                return false;
            }
            let Some(event) = viewer_to_wire_input(event) else {
                continue;
            };
            let is_middle_click = matches!(
                event,
                WireInputEvent::PointerUp {
                    button: MIDDLE_BUTTON,
                    ..
                }
            );
            let sent = self
                .state
                .commands()
                .send_input_no_nav(&ActorContext::Human, tab_id, event)
                .await;
            match sent {
                Ok(outcome) => {
                    changed |= outcome.applied && outcome.navigation.is_none();
                    if let Some(text) = outcome.copied_text
                        && let Err(err) = self.copy_text(&text, false).await
                    {
                        eprintln!("browsr desktop: send copied text failed: {err}");
                    }
                    if let Some(cursor) = outcome.pointer {
                        self.show_cursor(tab_id, cursor_kind(cursor)).await;
                    }
                    // A page gets the selection of another program only by a middle click.
                    let is_allowed = |follow_up: &WireInputFollowUp| {
                        is_middle_click || *follow_up != WireInputFollowUp::PasteSelected
                    };
                    if let Some(follow_up) = outcome.follow_up.filter(is_allowed) {
                        self.follow_up(tab_id, follow_up).await;
                    }
                    if let Some(request) = outcome.navigation {
                        let _ = self.reports.send(PageReport::Navigate { tab_id, request });
                    }
                }
                Err(err) => eprintln!("browsr desktop: send_input_no_nav failed: {err}"),
            }
        }
        let _ = self.reports.send(PageReport::InputDone { tab_id });
        changed
    }

    /// Tell the window the cursor of the page when it changes.
    async fn show_cursor(&self, tab_id: u64, cursor: CursorKind) {
        if !self.is_active(tab_id) {
            return;
        }
        let mut shown = self.cursor.lock().await;
        if *shown == Some(cursor) {
            return;
        }
        let event = HostEvent::CursorChanged { tab_id, cursor };
        match self.writer.lock().await.0.send_event(&event).await {
            Ok(()) => *shown = Some(cursor),
            Err(err) => eprintln!("browsr desktop: send cursor failed: {err}"),
        }
    }

    /// Do what the browser does after an input that the page let through.
    async fn follow_up(&self, tab_id: u64, follow_up: WireInputFollowUp) {
        let forward = match follow_up {
            WireInputFollowUp::Menu(target) => {
                let menu = page_menu(*target);
                let event = HostEvent::PageMenuRequested { tab_id, menu };
                let sent = self.writer.lock().await.0.send_event(&event).await;
                if let Err(err) = sent {
                    eprintln!("browsr desktop: send page menu failed: {err}");
                }
                return;
            }
            WireInputFollowUp::Selected(text) => {
                if let Err(err) = self.copy_text(&text, true).await {
                    eprintln!("browsr desktop: send selected text failed: {err}");
                }
                return;
            }
            WireInputFollowUp::PasteSelected => {
                let event = HostEvent::SelectionPasteRequested { tab_id };
                let sent = self.writer.lock().await.0.send_event(&event).await;
                if let Err(err) = sent {
                    eprintln!("browsr desktop: ask for the selection failed: {err}");
                }
                return;
            }
            // The host moved the focus already.
            WireInputFollowUp::TabInto { .. } | WireInputFollowUp::TabOut { .. } => return,
            WireInputFollowUp::Back => false,
            WireInputFollowUp::Forward => true,
        };
        let _ = self.reports.send(PageReport::Step { tab_id, forward });
    }

    /// Send `text` to the clipboard of the window, or to its primary selection, in parts that fit
    /// into one event.
    async fn copy_text(&self, text: &str, is_selection: bool) -> Result<(), String> {
        let mut writer = self.writer.lock().await;
        let mut rest = text;
        loop {
            let split = rest
                .char_indices()
                .nth(COPY_PART_CHARS)
                .map_or(rest.len(), |(index, _)| index);
            let (part, tail) = rest.split_at(split);
            rest = tail;
            let event = HostEvent::TextCopied {
                text: part.to_owned(),
                is_last: rest.is_empty(),
                is_selection,
            };
            let sent = writer.0.send_event(&event).await;
            sent.map_err(|err| err.to_string())?;
            if rest.is_empty() {
                return Ok(());
            }
        }
    }

    async fn has_page(&self, tab_id: u64) -> bool {
        self.state.get_tab(tab_id).await.is_ok_and(|t| t.has_page())
    }

    fn is_active(&self, tab_id: u64) -> bool {
        self.state.active_tab_id(DESKTOP_WINDOW_ID) == Some(tab_id)
            || self
                .state
                .ui_split_tree_for_window(DESKTOP_WINDOW_ID)
                .is_some_and(|t| t.contains_tab(tab_id))
    }

    fn pane_image_size(&self, tab_id: u64, (width, height): (u32, u32)) -> (u32, u32) {
        let Some(tree) = self.state.ui_split_tree_for_window(DESKTOP_WINDOW_ID) else {
            return (width, height);
        };
        let bounds = browsr_ui::PixelRect {
            x: 0,
            y: 0,
            width,
            height,
        };
        tree.layout_pixel_rects(bounds)
            .into_iter()
            .find(|(id, _)| *id == tab_id)
            .map_or((width, height), |(_, r)| (r.width.max(1), r.height.max(1)))
    }

    /// Send an image of the page to the window. Return an error when the window is gone.
    async fn show(&self, tab_id: u64) -> Result<(), String> {
        if !self.is_active(tab_id) {
            return Ok(());
        }
        let Ok(tab) = self.state.get_tab(tab_id).await else {
            return Ok(());
        };
        let base = *self.image.lock().unwrap_or_else(PoisonError::into_inner);
        let size = self.pane_image_size(tab_id, base);
        let image = if tab.has_page() {
            let (devtools, adapter) = (
                self.devtools_open.load(Ordering::Relaxed),
                self.state.adapter(),
            );
            if size != base {
                let _ = adapter
                    .set_frame_viewport(tab.root_frame_id, size.0, size.1)
                    .await;
            }
            capture_page_image(adapter, tab.root_frame_id, &tab.url, size, devtools).await
        } else {
            Some(PageImage::blank(size))
        };
        let Some(mut image) = image else {
            return Ok(());
        };
        let mut writer = self.writer.lock().await;
        if !self.is_active(tab_id) {
            return Ok(());
        }
        writer.1 += 1;
        let meta = image.meta(writer.1, tab_id);
        writer.0.send_frame(&meta, &image.rgba).await
    }

    async fn read_title(&self, tab_id: u64) {
        if let Ok(tab) = self.state.get_tab(tab_id).await
            && tab.has_page()
            && let Ok(s) = self.state.adapter().query_devtools(tab.root_frame_id).await
            && !s.title.trim().is_empty()
        {
            let title = PageTitle {
                url: tab.url,
                title: s.title,
            };
            let _ = self.reports.send(PageReport::Title { tab_id, title });
        }
    }
}

/// Input of the window. A task reads it all the time, so the window never waits to send.
pub(crate) struct ViewerInput {
    events: mpsc::Receiver<ViewerInputEvent>,
    reader: AbortHandle,
}

impl ViewerInput {
    pub(crate) fn start(mut reader: ViewerInputReader) -> Self {
        let (tx, events) = mpsc::channel(PAGE_INPUT_CAPACITY);
        let task = tokio::spawn(async move {
            loop {
                let event = match reader.recv_input().await {
                    Ok(event) => event,
                    Err(err) => {
                        eprintln!("browsr desktop: window input ended: {err}");
                        return;
                    }
                };
                // Images need no acknowledgement.
                let unused = matches!(event, ViewerInputEvent::AckFrame { .. });
                if !unused && tx.send(event).await.is_err() {
                    return;
                }
            }
        });
        Self {
            events,
            reader: task.abort_handle(),
        }
    }

    /// Wait for the next event. Return `None` when the window is gone.
    pub(crate) async fn next(&mut self) -> Option<ViewerInputEvent> {
        self.events.recv().await
    }
}

impl Drop for ViewerInput {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_moves_and_wheel_steps_that_follow_each_other_are_joined() {
        let down = ViewerInputEvent::PointerDown {
            x: 2,
            y: 2,
            button: 0,
        };
        let mut events = vec![
            ViewerInputEvent::PointerMove { x: 1, y: 1 },
            ViewerInputEvent::PointerMove { x: 2, y: 2 },
            down.clone(),
            ViewerInputEvent::PointerMove { x: 3, y: 3 },
            ViewerInputEvent::Wheel { dx: 0.0, dy: 1.0 },
            ViewerInputEvent::Wheel { dx: 0.0, dy: 2.0 },
        ];
        assert_eq!(
            join_events(&mut events),
            [
                ViewerInputEvent::PointerMove { x: 2, y: 2 },
                down,
                ViewerInputEvent::PointerMove { x: 3, y: 3 },
                ViewerInputEvent::Wheel { dx: 0.0, dy: 3.0 },
            ]
        );
    }
}
