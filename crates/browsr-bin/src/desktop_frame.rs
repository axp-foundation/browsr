//! Viewer input conversion and page images for desktop sessions.

use browsr_host::{EngineAdapter, wire_edit_command};
use browsr_ipc::{WireInputEvent, WireMenuTarget, WireModifiers};
use browsr_present::{DamageRect, SidebandFrameMeta, ViewerInputEvent};
use browsr_proto::{DevToolsPerfMetrics, DevToolsSnapshot, PageMenu, PageMenuField};

use crate::desktop_settings::resolve_tab_title;

pub(crate) fn viewer_to_wire_input(event: ViewerInputEvent) -> Option<WireInputEvent> {
    match event {
        ViewerInputEvent::AckFrame { .. }
        | ViewerInputEvent::PageResize { .. }
        | ViewerInputEvent::FocusPane { .. }
        | ViewerInputEvent::TargetPane { .. } => None,
        ViewerInputEvent::PointerMove { x, y } => Some(WireInputEvent::PointerMove { x, y }),
        ViewerInputEvent::PointerDown { x, y, button } => {
            Some(WireInputEvent::PointerDown { x, y, button })
        }
        ViewerInputEvent::PointerUp { x, y, button } => {
            Some(WireInputEvent::PointerUp { x, y, button })
        }
        ViewerInputEvent::Wheel { dx, dy } => Some(WireInputEvent::Wheel { dx, dy }),
        ViewerInputEvent::KeyDown { key } => Some(WireInputEvent::KeyDown { key }),
        ViewerInputEvent::TextInput { text } => Some(WireInputEvent::TextInput { text }),
        ViewerInputEvent::Paste { text, is_last } => Some(WireInputEvent::Paste { text, is_last }),
        ViewerInputEvent::KeyUp { key } => Some(WireInputEvent::KeyUp { key }),
        ViewerInputEvent::Modifiers {
            ctrl,
            shift,
            alt,
            meta,
        } => Some(WireInputEvent::Modifiers(WireModifiers {
            ctrl,
            shift,
            alt,
            meta,
        })),
        ViewerInputEvent::PageFocus { focused, .. } => Some(WireInputEvent::PageFocus { focused }),
        ViewerInputEvent::Edit { command } => {
            Some(WireInputEvent::Edit(wire_edit_command(command)))
        }
        ViewerInputEvent::DragStep { x, y } => Some(WireInputEvent::DragStep { x, y }),
        ViewerInputEvent::PointerLeave => Some(WireInputEvent::PointerLeave),
    }
}

/// Return the menu request for the window.
pub(crate) fn page_menu(target: WireMenuTarget) -> PageMenu {
    PageMenu {
        x: target.x,
        y: target.y,
        link_url: target.link_url,
        image_url: target.image_url,
        selected_text: target.selected_text,
        field: target.field.map(|field| PageMenuField {
            can_undo: field.can_undo,
            can_redo: field.can_redo,
            can_delete: field.can_delete,
            can_copy: field.can_copy,
        }),
    }
}

/// Image of a page that is ready for the window.
pub(crate) struct PageImage {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rgba: Vec<u8>,
    pub(crate) devtools: Option<DevToolsSnapshot>,
}

impl PageImage {
    /// Return the image of a tab that has no page yet.
    pub(crate) fn blank((width, height): (u32, u32)) -> Self {
        Self {
            width,
            height,
            rgba: vec![255; width as usize * height as usize * 4],
            devtools: None,
        }
    }

    /// Return the message header for this image. Each image needs a higher `seq`.
    pub(crate) fn meta(&mut self, seq: u64, tab_id: u64) -> SidebandFrameMeta {
        SidebandFrameMeta {
            frame_id: seq,
            viewport_revision: seq,
            tab_id,
            width: self.width,
            height: self.height,
            damage: DamageRect {
                x: 0,
                y: 0,
                width: self.width,
                height: self.height,
            },
            byte_len: self.rgba.len() as u64,
            devtools: self.devtools.take(),
        }
    }
}

/// Take an image of the page, with a DevTools snapshot when `include_devtools` is true.
///
/// Return `None` when the page gives no image. One lost image never ends the session.
pub(crate) async fn capture_page_image<A: EngineAdapter + 'static>(
    adapter: &A,
    frame_id: u64,
    url: &str,
    (width, height): (u32, u32),
    include_devtools: bool,
) -> Option<PageImage> {
    let start = std::time::Instant::now();
    let capture = match adapter.capture(frame_id, width, height).await {
        Ok(capture) => capture,
        Err(err) => {
            eprintln!("browsr desktop: frame capture({frame_id}) failed: {err}");
            return None;
        }
    };
    let paint_us = u32::try_from(start.elapsed().as_micros()).unwrap_or(u32::MAX);
    let devtools = if include_devtools {
        let mut snap = match adapter.query_devtools(frame_id).await {
            Ok(snap) => snap,
            Err(err) => {
                eprintln!("browsr desktop: query_devtools({frame_id}) failed: {err}");
                DevToolsSnapshot {
                    url: url.to_owned(),
                    title: url.to_owned(),
                    perf: DevToolsPerfMetrics::default(),
                    ..DevToolsSnapshot::default()
                }
            }
        };
        if snap.url.is_empty() {
            snap.url = url.to_owned();
        }
        snap.title = resolve_tab_title(&snap.title, url);
        snap.perf.paint_us = paint_us;
        snap.perf.frame_bytes = capture.rgba.len() as u64;
        snap.push_axp_summary(format!(
            "frame={frame_id} {}x{}",
            capture.width, capture.height
        ));
        Some(snap.capped())
    } else {
        None
    };
    Some(PageImage {
        width: capture.width,
        height: capture.height,
        rgba: capture.rgba,
        devtools,
    })
}
