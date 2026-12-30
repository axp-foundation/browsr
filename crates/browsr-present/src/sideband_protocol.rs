//! Shared wire protocol types for presentation sideband transports.

#[cfg(target_os = "linux")]
use std::os::fd::OwnedFd;
use std::time::Duration;

use browsr_proto::{DevToolsSnapshot, HostEvent, PageEditCommand};
use serde::{Deserialize, Serialize};

use crate::surface::DamageRect;

/// Maximum time allowed for a viewer to complete `SO_PEERCRED` and token authentication.
pub const SIDEBAND_AUTH_TIMEOUT: Duration = Duration::from_secs(5);

/// Initial authentication greeting sent by a viewer over the presentation sideband.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidebandHello {
    /// Per-surface bearer token verified in constant time alongside `SO_PEERCRED`.
    pub surface_token: String,
}

/// Frame metadata transmitted alongside a sealed `memfd` RGBA buffer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidebandFrameMeta {
    /// Monotonic frame sequence identifier.
    pub frame_id: u64,
    /// Owning tab identifier (`0` = default/active tab for single-pane callers).
    #[serde(default)]
    pub tab_id: u64,
    /// Viewport geometry revision rendered by this frame.
    pub viewport_revision: u64,
    /// Frame width in physical pixels.
    pub width: u32,
    /// Frame height in physical pixels.
    pub height: u32,
    /// Dirty pixel rectangle covered by this frame.
    pub damage: DamageRect,
    /// Byte length of the RGBA buffer stored inside the attached `memfd`.
    pub byte_len: u64,
    /// Optional bounded DevTools diagnostics snapshot for this frame.
    #[serde(default)]
    pub devtools: Option<DevToolsSnapshot>,
}

/// Wire envelope sent from the browser host to a viewer over the presentation sideband.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "packet", content = "payload", rename_all = "snake_case")]
pub enum SidebandHostPacket {
    /// Video frame metadata paired with a sealed `memfd` (Unix) or raw RGBA payload (TCP).
    Frame(SidebandFrameMeta),
    /// Asynchronous host-to-viewer event with no attached pixel buffer or file descriptor.
    Event(HostEvent),
}

/// Borrowed wire envelope for zero-clone serialization from host to viewer.
#[derive(Serialize)]
#[serde(tag = "packet", content = "payload", rename_all = "snake_case")]
pub(crate) enum SidebandHostPacketRef<'a> {
    /// Borrowed video frame metadata.
    Frame(&'a SidebandFrameMeta),
    /// Borrowed asynchronous host-to-viewer event.
    Event(&'a HostEvent),
}

/// Decoded host-to-viewer packet received over the Linux `AF_UNIX` sideband.
#[cfg(target_os = "linux")]
#[derive(Debug)]
pub enum SidebandReceivedPacket {
    /// Frame metadata paired with its sealed `memfd` descriptor.
    Frame(SidebandFrameMeta, OwnedFd),
    /// Asynchronous host-to-viewer event.
    Event(HostEvent),
}

/// Bidirectional viewer-to-host input and frame-acknowledgement event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ViewerInputEvent {
    /// Pointer moved to `(x, y)` in surface pixel coordinates.
    PointerMove {
        /// Horizontal coordinate in pixels.
        x: u32,
        /// Vertical coordinate in pixels.
        y: u32,
    },
    /// Pointer button pressed at `(x, y)`.
    PointerDown {
        /// Horizontal coordinate in pixels.
        x: u32,
        /// Vertical coordinate in pixels.
        y: u32,
        /// Mouse button index.
        button: u8,
    },
    /// Pointer button released at `(x, y)`.
    PointerUp {
        /// Horizontal coordinate in pixels.
        x: u32,
        /// Vertical coordinate in pixels.
        y: u32,
        /// Mouse button index.
        button: u8,
    },
    /// Time passed while the primary button that went down in the page is down.
    DragStep {
        /// Horizontal coordinate in pixels. It can be outside the page.
        x: i32,
        /// Vertical coordinate in pixels. It can be outside the page.
        y: i32,
    },
    /// Scroll wheel delta.
    Wheel {
        /// Horizontal scroll delta.
        dx: f32,
        /// Vertical scroll delta.
        dy: f32,
    },
    /// Key press event with symbolic key name.
    KeyDown {
        /// Logical key identifier.
        key: String,
    },
    /// Committed UTF-8 text input event.
    TextInput {
        /// Text string entered by the viewer.
        text: String,
    },
    /// One part of a text that the user pastes.
    Paste {
        /// The next part of the text.
        text: String,
        /// The text is complete with this part.
        is_last: bool,
    },
    /// Key release event with symbolic key name.
    KeyUp {
        /// Logical key identifier.
        key: String,
    },
    /// Modifier keys that are down for the events after this one.
    Modifiers {
        /// Control key.
        ctrl: bool,
        /// Shift key.
        shift: bool,
        /// Alt or Option key.
        alt: bool,
        /// Command, Windows, or Super key.
        meta: bool,
    },
    /// Pointer left the page area.
    PointerLeave,
    /// The user chose an editing command in the menu of the page.
    Edit {
        /// Command for the focused field or the selection.
        command: PageEditCommand,
    },
    /// The window or its page got or lost the attention of the user.
    PageFocus {
        /// A part of the window is on the screen.
        visible: bool,
        /// Keys go to the page.
        focused: bool,
    },
    /// The page area of the window has a new size or scale.
    PageResize {
        /// Width in CSS pixels.
        width: u32,
        /// Height in CSS pixels.
        height: u32,
        /// Physical pixels per CSS pixel.
        scale: f32,
        /// Width of the whole window in CSS pixels.
        window_width: u32,
        /// Height of the whole window in CSS pixels.
        window_height: u32,
    },
    /// Focus a visible split pane by its owning tab identifier.
    FocusPane {
        /// Identifier of the tab whose pane should receive focus and input.
        tab_id: u64,
    },
    /// Route a viewer input event to a specific pane tab without changing keyboard focus.
    TargetPane {
        /// Identifier of the tab whose pane should receive `event`.
        tab_id: u64,
        /// Inner viewer input event addressed to `tab_id`.
        event: Box<ViewerInputEvent>,
    },
    /// Acknowledgement that the viewer consumed `frame_id`.
    AckFrame {
        /// Identifier of the acknowledged frame.
        frame_id: u64,
    },
}
