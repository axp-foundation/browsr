//! Pure `serde`-only WebAPI wire DTOs, limits, and window-identifier helpers
//! shared with `browsr-engine-webapi` without pulling `rkyv` into `browsr-proto`.

use serde::{Deserialize, Serialize};

/// Largest text in bytes that a page can copy. A larger text is not copied.
pub const MAX_COPIED_TEXT_BYTES: usize = 1024 * 1024;

/// Maximum number of outbound WebSocket/realtime commands emitted in a single tick.
pub const MAX_REALTIME_COMMANDS_PER_TICK: usize = 64;

/// Maximum number of IndexedDB mutation operations carried in a single renderer reply.
pub const MAX_IDB_OPS_PER_REPLY: usize = 128;

/// Maximum decoded pixel payload size in bytes for a single media frame.
pub const MAX_MEDIA_PICTURE_BYTES: usize = 1920 * 1088 * 4;

/// Most bytes of a page file in one message.
pub const MAX_PAGE_FILE_PART_BYTES: usize = 4 * 1024 * 1024;

const WINDOW_ID_MASK: u64 = 0b11 << 62;
const WINDOW_ID_MARK: u64 = 0b01 << 62;

/// Turn `value` into the identifier of a window in another tab.
///
/// The host and the renderer both make identifiers. `by_host` keeps the two sets apart.
#[must_use]
pub const fn window_id(value: u64, by_host: bool) -> u64 {
    let side = if by_host { 1 << 61 } else { 0 };
    WINDOW_ID_MARK | side | (value & ((1 << 61) - 1))
}

/// Return whether `frame_id` names a window in another tab.
#[must_use]
pub const fn is_window_id(frame_id: u64) -> bool {
    frame_id & WINDOW_ID_MASK == WINDOW_ID_MARK
}

/// Fetch credentials mode shared across host and renderer IPC boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WireCredentialsMode {
    /// Omit cookies on both same-origin and cross-origin requests.
    Omit,
    /// Attach cookies only on same-origin requests (default).
    #[default]
    SameOrigin,
    /// Attach cookies on same-origin and cross-origin requests.
    Include,
}

impl WireCredentialsMode {
    /// Return the lowercase string representation (`"omit"`, `"same-origin"`, or `"include"`).
    #[must_use]
    pub const fn as_header_str(self) -> &'static str {
        match self {
            Self::Omit => "omit",
            Self::SameOrigin => "same-origin",
            Self::Include => "include",
        }
    }

    /// Parse a credentials mode string (`"omit"` or `"include"`), defaulting to `SameOrigin`.
    #[must_use]
    pub fn from_header_str(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("omit") {
            Self::Omit
        } else if trimmed.eq_ignore_ascii_case("include") {
            Self::Include
        } else {
            Self::SameOrigin
        }
    }
}

/// Result returned by the host for a renderer geolocation request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum WireGeolocationResult {
    /// Resolved geographic position.
    Position {
        /// Latitude in decimal degrees.
        latitude: f64,
        /// Longitude in decimal degrees.
        longitude: f64,
        /// Estimated accuracy radius in meters.
        accuracy_m: f64,
        /// Unix timestamp in milliseconds when the fix was acquired.
        timestamp_ms: u64,
    },
    /// Geolocation error matching W3C error codes.
    Error {
        /// Numeric error code (e.g., 1 = denied, 2 = unavailable, 3 = timeout).
        code: u8,
        /// Human-readable error message.
        message: String,
    },
}

/// Modifier keys that the user holds down.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireModifiers {
    /// Control key.
    pub ctrl: bool,
    /// Shift key.
    pub shift: bool,
    /// Alt or Option key.
    pub alt: bool,
    /// Command, Windows, or Super key.
    pub meta: bool,
}

/// Kind of synchronous browser JavaScript dialog intercepted inside a renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WireDialogKind {
    /// `window.alert(message)`.
    Alert,
    /// `window.confirm(message)`.
    Confirm,
    /// `window.prompt(message, defaultValue)`.
    Prompt,
}

/// Recorded untrusted-web JavaScript dialog event emitted during an action turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireDialogEvent {
    /// Dialog kind (`alert`, `confirm`, or `prompt`).
    pub kind: WireDialogKind,
    /// Untrusted dialog message text (bounded and truncated by the renderer).
    pub message: String,
    /// Optional default text supplied to `window.prompt`.
    pub default_value: Option<String>,
    /// Whether the active dialog policy accepted the dialog.
    pub accepted: bool,
}

/// Body of a form that is sent with `POST`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireFormPost {
    /// Value of the `Content-Type` request header.
    pub content_type: String,
    /// Encoded form fields.
    pub body: Vec<u8>,
}

/// Page that starts a request, for the `Referer` header.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireReferrer {
    /// Address of the page. The host cuts it down to what `policy` permits.
    pub url: String,
    /// Referrer policy of the page or element. Empty means the default policy.
    pub policy: String,
}

/// Navigation that a link, form, or script asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireNavigation {
    /// Absolute URL of the new document.
    pub url: String,
    /// `true` when the new document replaces the current history entry.
    pub replace: bool,
    /// `true` when the page asked to load its own document again.
    pub reload: bool,
    /// Origin of the document that asked, or `"null"` for an opaque origin.
    pub source_origin: Option<String>,
    /// Form body for a `POST` request. `None` means `GET`.
    pub post: Option<WireFormPost>,
    /// Page that asked. `None` means that the request shows no referrer.
    pub referrer: Option<Box<WireReferrer>>,
}

impl WireNavigation {
    /// Build a `GET` navigation to `url` that no page asked for.
    #[must_use]
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            replace: false,
            reload: false,
            source_origin: None,
            post: None,
            referrer: None,
        }
    }

    /// Build a `GET` navigation to `url` that a script of `source_origin` asked for.
    #[must_use]
    pub const fn from_script(url: String, replace: bool, source_origin: String) -> Self {
        Self {
            url,
            replace,
            reload: false,
            source_origin: Some(source_origin),
            post: None,
            referrer: None,
        }
    }
}

/// Change that a page made to its own part of the session history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WireHistoryStep {
    /// The page added an entry after the current one and moved to it.
    Push {
        /// Address of the entry.
        url: String,
        /// Name of the entry in its document.
        key: u32,
        /// `history.state` as structured-clone JSON. `None` means `null`, or a value too large.
        state: Option<String>,
    },
    /// The page changed the current entry.
    Replace {
        /// Address of the entry.
        url: String,
        /// Name of the entry in its document.
        key: u32,
        /// `history.state` as structured-clone JSON. `None` means `null`, or a value too large.
        state: Option<String>,
    },
    /// The page moved to another entry of its own document.
    Select {
        /// Name of the entry in its document.
        key: u32,
        /// `true` when the page wants its old scroll position back.
        restore_scroll: bool,
    },
    /// The page asked for an entry that belongs to another document.
    Go {
        /// Number of entries to move. A negative number moves back.
        delta: i32,
    },
    /// The page chose who restores the scroll position of an entry.
    ScrollMode {
        /// Name of the entry in its document.
        key: u32,
        /// `true` when the page does it itself (`history.scrollRestoration` is `manual`).
        manual: bool,
    },
    /// The scroll position that an entry has now.
    Scrolled {
        /// Name of the entry in its document.
        key: u32,
        /// Scroll position in whole CSS pixels.
        to: (u32, u32),
    },
}

/// Entry of the session history that belongs to a document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireHistoryEntry {
    /// Name of the entry in its document.
    pub key: u32,
    /// Address of the entry.
    pub url: String,
    /// `history.state` as structured-clone JSON. `None` means `null`.
    pub state: Option<String>,
    /// Scroll position in whole CSS pixels.
    pub scroll: (u32, u32),
    /// `true` when the page restores its scroll position itself.
    pub manual_scroll: bool,
}

/// Place of a document in the session history of its tab.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireHistoryContext {
    /// Number of entries before `entries`.
    pub before: u32,
    /// Number of entries after `entries`.
    pub after: u32,
    /// Entries that the document made before it was loaded again.
    pub entries: Vec<WireHistoryEntry>,
    /// Current entry in `entries`.
    pub index: u32,
}

/// What the user sees of a page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WirePageAttention {
    /// The tab is in the background, or no window shows it.
    Hidden,
    /// A window shows the page. Keys go somewhere else.
    Visible,
    /// Keys go to the iframe with this frame identifier, which runs in another process.
    FocusInFrame(u64),
    /// Keys go to the page.
    #[default]
    Focused,
}

/// Request or report about a window in another tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WireWindowMessage {
    /// Open a new tab for a page.
    Open {
        /// Identifier that the page uses for the new window.
        window_id: u64,
        /// Frame of the page that asked.
        source_frame_id: u64,
        /// `window.name` of the new window.
        name: String,
        /// Document to load. `None` means `about:blank`.
        navigation: Option<WireNavigation>,
        /// `false` when the two windows must not see each other.
        keep_opener: bool,
        /// The user stays on the page that asked.
        in_background: bool,
    },
    /// Close the tab of the page that sends this.
    CloseSelf,
    /// Step in the session history of the page that sends this.
    History(WireHistoryStep),
    /// The page has history steps that the host can fetch.
    HistoryChanged,
    /// The page copied `text` after an action of the user.
    CopyText {
        /// Text for the clipboard, up to [`MAX_COPIED_TEXT_BYTES`] bytes.
        text: String,
    },
    /// Save a file. The host reads a `blob:` or `data:` address from the page.
    Download {
        /// Address of the file, and the document that asks.
        navigation: WireNavigation,
        /// Name that the page proposes.
        name: Option<String>,
    },
    /// Set `window.opener` to `null`.
    Disown {
        /// Window that loses its opener. `None` means the page that sends this.
        window_id: Option<u64>,
    },
    /// Report the document of a window. Only the host sends this.
    State {
        /// Identifier that the receiver uses for the window.
        window_id: u64,
        /// Address of the document. `None` when the receiver has another origin.
        url: Option<String>,
        /// `true` once the window is closed or can no longer be reached.
        closed: bool,
    },
}

/// Window that opened a tab, as the page of that tab sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireOpener {
    /// Identifier that the page uses for its opener.
    pub window_id: u64,
    /// Address of the opener. `None` when it has another origin.
    pub url: Option<String>,
}

/// How a tab came to be, for the first script of its document.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireWindowContext {
    /// `window.opener` of the page.
    pub opener: Option<WireOpener>,
    /// `window.name` of a tab that a page opened.
    pub name: String,
    /// `true` when a page opened this tab, so its own script can close it.
    pub opened_by_page: bool,
    /// Place of the document in the session history.
    pub history: WireHistoryContext,
    /// What the user sees of the page when its first script runs.
    pub attention: WirePageAttention,
}

/// Page whose bytes are not plain UTF-8. Its own process decodes it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireUndecodedPage {
    /// Body of the response.
    pub bytes: Vec<u8>,
    /// Value of the `Content-Type` response header.
    pub content_type: String,
}

/// How a document was requested, for its first script.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireDocumentSource {
    /// `Referer` value of the request, which `document.referrer` returns. Empty when none was sent.
    pub referrer: String,
    /// `Referrer-Policy` header of the response. Empty when the response has none.
    pub referrer_policy: String,
    /// Opener and name of the tab.
    pub window: WireWindowContext,
    /// The page, when the host did not decode it.
    pub undecoded: Option<WireUndecodedPage>,
}

/// Part of a file that a page made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirePageFilePart {
    /// Size of the whole file in bytes.
    pub total: u64,
    /// Media type of the file, or an empty string.
    pub content_type: String,
    /// Bytes from the offset on, up to [`MAX_PAGE_FILE_PART_BYTES`]. Empty at the end of the file.
    pub bytes: Vec<u8>,
}
