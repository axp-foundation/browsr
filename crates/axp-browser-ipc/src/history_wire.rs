//! Wire types for the session history that a page shares with its tab.

/// Change that a page made to its own part of the session history.
///
/// A key names one entry of the document that sends it. The first entry has the key zero.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub enum WireHistoryStep {
    /// The page added an entry after the current one and moved to it.
    Push {
        /// Address of the entry.
        url: String,
        /// Name of the entry in its document.
        key: u32,
        /// `history.state` as structured-clone JSON. `None` means `null`, or a value too large to keep.
        state: Option<String>,
    },
    /// The page changed the current entry.
    Replace {
        /// Address of the entry.
        url: String,
        /// Name of the entry in its document.
        key: u32,
        /// `history.state` as structured-clone JSON. `None` means `null`, or a value too large to keep.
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
    /// The scroll position that an entry has now. It is sent with each answer to the host.
    Scrolled {
        /// Name of the entry in its document.
        key: u32,
        /// Scroll position in whole CSS pixels.
        to: (u32, u32),
    },
}

/// Entry of the session history that belongs to a document.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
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
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(
    Debug, Clone, Default, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize,
)]
pub struct WireHistoryContext {
    /// Number of entries before `entries`.
    pub before: u32,
    /// Number of entries after `entries`.
    pub after: u32,
    /// Entries that the document made before it was loaded again. Empty for a new document.
    pub entries: Vec<WireHistoryEntry>,
    /// Current entry in `entries`.
    pub index: u32,
}
