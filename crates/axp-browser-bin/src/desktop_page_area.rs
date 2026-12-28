//! Page area of the window: page size in CSS pixels and size of the page image.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axp_browser_host::{BrowserServerState, EngineAdapter};
use axp_browser_ipc::MAX_FRAME_BYTES;
use axp_browser_present::{MAX_CANVAS_DIM, ViewerInputEvent};
use tokio::task::JoinHandle;

/// Time that a resize waits for the next one. Dragging a window edge sends many.
const RESIZE_WAIT: Duration = Duration::from_millis(40);

/// Longest time that a resize holds input. The renderer then has the new size in its queue.
const MAX_INPUT_HOLD: Duration = Duration::from_secs(1);

/// Most input events that one resize holds.
const MAX_HELD_INPUT: usize = 256;

/// Bytes of an image message that are not pixels.
const IMAGE_MESSAGE_RESERVE: usize = 256 * 1024;

/// Size that the window reported for its page area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WindowPageSize {
    /// Page size in CSS pixels.
    pub(crate) page: (u32, u32),
    /// Physical pixels per CSS pixel.
    pub(crate) scale: f32,
    /// Size of the whole window in CSS pixels.
    pub(crate) window: (u32, u32),
}

/// Size of the page image and the resizes that wait or run.
#[derive(Debug)]
pub(crate) struct PageArea {
    image: (u32, u32),
    pending: Option<(WindowPageSize, Instant)>,
    running: Option<RunningResize>,
}

/// Resize that waits for the pages.
#[derive(Debug)]
struct RunningResize {
    image: (u32, u32),
    /// Return whether the page size changed, or `None` after an error.
    task: JoinHandle<Option<bool>>,
    /// Input that belongs to the resized page.
    held: Vec<ViewerInputEvent>,
    hold_until: Instant,
}

impl PageArea {
    /// Start with an image of one pixel per CSS pixel.
    pub(crate) fn new(page: (u32, u32)) -> Self {
        Self {
            image: image_size(page, 1.0),
            pending: None,
            running: None,
        }
    }

    /// Return the size of the page image in pixels.
    pub(crate) const fn image(&self) -> (u32, u32) {
        self.image
    }

    /// Keep `size` until [`Self::deadline`]. A newer size replaces it.
    pub(crate) fn queue(&mut self, size: WindowPageSize) {
        let at = self
            .pending
            .map_or_else(|| Instant::now() + RESIZE_WAIT, |(_, at)| at);
        self.pending = Some((size, at));
    }

    /// Return the time to call [`Self::run_due`].
    pub(crate) fn deadline(&self) -> Option<Instant> {
        match &self.running {
            Some(running) => (!running.held.is_empty()).then_some(running.hold_until),
            None => self.pending.map(|(_, at)| at),
        }
    }

    /// Start the waiting resize. Return held input that waited long enough.
    pub(crate) fn run_due<A: EngineAdapter + 'static>(
        &mut self,
        state: &Arc<BrowserServerState<A>>,
    ) -> Vec<ViewerInputEvent> {
        if let Some(running) = &mut self.running {
            return std::mem::take(&mut running.held);
        }
        self.start(state);
        Vec::new()
    }

    /// Return `event` when the page can take it now. Hold it while a resize runs.
    pub(crate) fn admit<A: EngineAdapter + 'static>(
        &mut self,
        state: &Arc<BrowserServerState<A>>,
        event: ViewerInputEvent,
    ) -> Option<ViewerInputEvent> {
        self.start(state);
        match &mut self.running {
            Some(running)
                if Instant::now() < running.hold_until && running.held.len() < MAX_HELD_INPUT =>
            {
                running.held.push(event);
                None
            }
            _ => Some(event),
        }
    }

    fn start<A: EngineAdapter + 'static>(&mut self, state: &Arc<BrowserServerState<A>>) {
        if self.running.is_some() {
            return;
        }
        let Some((size, _)) = self.pending.take() else {
            return;
        };
        state.set_measured_viewport(size.window.0, size.window.1, true);
        let (width, height) = size.page;
        let state = Arc::clone(state);
        self.running = Some(RunningResize {
            image: image_size(size.page, size.scale),
            task: tokio::spawn(async move {
                match state.commands().resize_page_area(width, height).await {
                    Ok(changed) => Some(changed),
                    Err(err) => {
                        eprintln!("axp-browser desktop: resize to {width}x{height} failed: {err}");
                        None
                    }
                }
            }),
            held: Vec::new(),
            hold_until: Instant::now() + MAX_INPUT_HOLD,
        });
    }

    /// Wait for the resize that runs. Return whether to show the page again, and held input.
    ///
    /// Cancelling the wait loses nothing.
    pub(crate) async fn finished(&mut self) -> (bool, Vec<ViewerInputEvent>) {
        let Some(running) = &mut self.running else {
            return std::future::pending().await;
        };
        let changed = (&mut running.task).await.ok().flatten();
        let image = running.image;
        let held = std::mem::take(&mut running.held);
        self.running = None;
        let show = changed.is_some_and(|changed| changed || image != self.image);
        if show {
            self.image = image;
        }
        (show, held)
    }
}

/// Return the image size for a page of `page` CSS pixels at `scale` pixels per CSS pixel.
///
/// An image that is too large for one message gets fewer pixels and keeps its shape.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn image_size(page: (u32, u32), scale: f32) -> (u32, u32) {
    let scale = if scale.is_finite() && scale > 0.0 {
        f64::from(scale)
    } else {
        1.0
    };
    let width = f64::from(page.0.max(1)) * scale;
    let height = f64::from(page.1.max(1)) * scale;
    let max_pixels = (MAX_FRAME_BYTES.saturating_sub(IMAGE_MESSAGE_RESERVE) / 4) as f64;
    let max_dim = f64::from(MAX_CANVAS_DIM);
    let factor = (max_pixels / (width * height))
        .sqrt()
        .min(max_dim / width)
        .min(max_dim / height)
        .min(1.0);
    let fit = |v: f64| {
        let v = v * factor;
        let v = if factor < 1.0 { v.floor() } else { v.round() };
        (v as u32).clamp(1, MAX_CANVAS_DIM)
    };
    (fit(width), fit(height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_image_has_the_pixels_of_the_screen_until_the_message_limit() {
        assert_eq!(image_size((806, 911), 1.0), (806, 911));
        assert_eq!(image_size((1000, 600), 1.5), (1500, 900));
        assert_eq!(image_size((1000, 600), f32::NAN), (1000, 600));

        let (width, height) = image_size((3840, 2160), 2.0);
        assert!(width as usize * height as usize * 4 < MAX_FRAME_BYTES);
        assert!(width > 2500, "{width}x{height}");
        let ratio = f64::from(width) / f64::from(height);
        assert!((ratio - 16.0 / 9.0).abs() < 0.01, "{width}x{height}");

        let (width, height) = image_size((16_000, 10), 1.0);
        assert_eq!((width, height), (MAX_CANVAS_DIM, 2));
    }

    #[test]
    fn a_newer_size_replaces_the_waiting_one_and_keeps_its_time() {
        let size = |width| WindowPageSize {
            page: (width, 500),
            scale: 1.0,
            window: (width, 600),
        };
        let mut area = PageArea::new((1280, 720));
        assert_eq!(area.deadline(), None);
        area.queue(size(900));
        let first = area.deadline();
        area.queue(size(800));
        assert_eq!(area.deadline(), first);
        assert_eq!(area.pending.map(|(s, _)| s), Some(size(800)));
        assert_eq!(area.image(), (1280, 720));
    }
}
