//! Wire types for a navigation that a page asked for.

/// Body of a form that is sent with `POST`.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireFormPost {
    /// Value of the `Content-Type` request header.
    pub content_type: String,
    /// Encoded form fields.
    pub body: Vec<u8>,
}

/// Navigation that a link, form, or script asked for.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct WireNavigation {
    /// Absolute URL of the new document.
    pub url: String,
    /// `true` when the new document replaces the current history entry.
    pub replace: bool,
    /// Origin of the document that asked, or `"null"` for an opaque origin.
    ///
    /// `None` means that the user or the host asked.
    pub source_origin: Option<String>,
    /// Form body for a `POST` request. `None` means `GET`.
    pub post: Option<WireFormPost>,
}

impl WireNavigation {
    /// Build a `GET` navigation to `url` that no page asked for.
    #[must_use]
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            replace: false,
            source_origin: None,
            post: None,
        }
    }

    /// Build a `GET` navigation to `url` that a script of `source_origin` asked for.
    #[must_use]
    pub const fn from_script(url: String, replace: bool, source_origin: String) -> Self {
        Self {
            url,
            replace,
            source_origin: Some(source_origin),
            post: None,
        }
    }
}
