//! Size of the page area that the window tells the host.

use axp_browser_present::ViewerInputEvent;
use axp_browser_ui::PixelRect;

use super::handler::ShellApp;
use crate::app_windows::WindowCtx;

/// Page area that the host knows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct SentPageArea {
    size: (u32, u32),
    scale: f32,
    window: (u32, u32),
}

impl SentPageArea {
    /// Return the page size in CSS pixels.
    pub(super) const fn size(&self) -> (u32, u32) {
        self.size
    }
}

/// Queue the size of `content` for the host when it differs from the last one.
fn queue_page_area(
    content: PixelRect,
    scale: f32,
    window: (u32, u32),
    sent: &mut Option<SentPageArea>,
    pending: &mut Vec<ViewerInputEvent>,
) -> bool {
    let next = SentPageArea {
        size: (content.width, content.height),
        scale,
        window,
    };
    if !content.is_non_empty() || *sent == Some(next) {
        return false;
    }
    *sent = Some(next);
    pending.retain(|event| !matches!(event, ViewerInputEvent::PageResize { .. }));
    pending.push(ViewerInputEvent::PageResize {
        width: content.width,
        height: content.height,
        scale,
        window_width: window.0,
        window_height: window.1,
    });
    true
}

impl ShellApp {
    /// Tell the host the page area of `ctx`.
    ///
    /// All windows show pages of one size, so only the window in use decides it.
    pub(super) fn sync_page_area(&mut self, ctx: &WindowCtx) {
        let other_in_use = self.windows.values().any(|other| other.focused);
        if !ctx.focused && (other_in_use || self.page_area.is_some()) && !self.windows.is_empty() {
            return;
        }
        let Some(layout) = ctx.last_layout.as_ref() else {
            return;
        };
        let window = (ctx.transform.width, ctx.transform.height);
        queue_page_area(
            layout.content,
            ctx.transform.scale,
            window,
            &mut self.page_area,
            &mut self.pending_inputs,
        );
        // The connection to the host can start later than the window.
        let waits = |event: &ViewerInputEvent| matches!(event, ViewerInputEvent::PageResize { .. });
        if self.pending_inputs.iter().any(waits) {
            self.flush_inputs_to_sideband();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_new_page_area_is_sent_once() {
        let rect = |width, height| PixelRect {
            x: 240,
            y: 56,
            width,
            height,
        };
        let (mut sent, mut pending) = (None, Vec::new());
        let mut queue = |content, scale, pending: &mut Vec<ViewerInputEvent>| {
            queue_page_area(content, scale, (1280, 800), &mut sent, pending)
        };
        assert!(queue(rect(1032, 736), 1.0, &mut pending));
        assert!(!queue(rect(1032, 736), 1.0, &mut pending));
        assert!(!queue(rect(0, 736), 1.0, &mut pending));
        assert!(queue(rect(1032, 736), 2.0, &mut pending));
        assert!(queue(rect(900, 700), 2.0, &mut pending));
        assert_eq!(
            pending,
            [ViewerInputEvent::PageResize {
                width: 900,
                height: 700,
                scale: 2.0,
                window_width: 1280,
                window_height: 800,
            }]
        );
    }
}
