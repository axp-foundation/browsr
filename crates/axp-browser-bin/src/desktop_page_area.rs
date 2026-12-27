//! Page area of the window: page size in CSS pixels and size of the page image.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axp_browser_host::{BrowserServerState, EngineAdapter, LiveTabScheduler};
use axp_browser_ipc::MAX_FRAME_BYTES;
use axp_browser_present::MAX_CANVAS_DIM;

use crate::desktop::active_tab_frame;
use crate::desktop_frame::push_frame_for;
use crate::desktop_transport::DesktopSidebandSession;

/// Time that a resize waits for the next one. Dragging a window edge sends many.
const RESIZE_WAIT: Duration = Duration::from_millis(40);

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

/// Size of the page image and the resize that waits.
#[derive(Debug)]
pub(crate) struct PageArea {
    image: (u32, u32),
    pending: Option<(WindowPageSize, Instant)>,
}

impl PageArea {
    /// Start with an image of one pixel per CSS pixel.
    pub(crate) fn new(page: (u32, u32)) -> Self {
        Self {
            image: image_size(page, 1.0),
            pending: None,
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

    /// Return the time to run the waiting resize.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.pending.map(|(_, at)| at)
    }

    /// Run the waiting resize and send the page at its new size.
    pub(crate) async fn apply<A: EngineAdapter + 'static>(
        &mut self,
        server: &mut DesktopSidebandSession,
        state: &Arc<BrowserServerState<A>>,
        scheduler: &mut LiveTabScheduler<A>,
        frame_seq: &mut u64,
        devtools_open: bool,
    ) -> Result<(), String> {
        let Some((size, _)) = self.pending.take() else {
            return Ok(());
        };
        state.set_measured_viewport(size.window.0, size.window.1, true);
        let image = image_size(size.page, size.scale);
        let (width, height) = size.page;
        let changed = match state.commands().resize_page_area(width, height).await {
            Ok(changed) => changed,
            Err(err) => {
                eprintln!("axp-browser desktop: resize to {width}x{height} failed: {err}");
                return Ok(());
            }
        };
        if !changed && image == self.image {
            return Ok(());
        }
        self.image = image;
        scheduler.sync_tabs().await;
        if let Some((_, frame_id, url)) = active_tab_frame(state).await {
            push_frame_for(
                server,
                state,
                frame_id,
                &url,
                image,
                frame_seq,
                devtools_open,
            )
            .await?;
        }
        Ok(())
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
