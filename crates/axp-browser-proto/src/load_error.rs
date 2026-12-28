//! Reasons why a page load failed.

use serde::{Deserialize, Serialize};

/// Reason why a page load failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoadErrorKind {
    /// The machine has no name server, which usually means no network.
    Offline,
    /// The host name has no address.
    Dns,
    /// The server did not answer in time.
    Timeout,
    /// The certificate of the server is not valid.
    Certificate,
    /// The server refused or closed the connection.
    Unreachable,
    /// The answer of the server is not a page that the browser can show.
    BadAnswer,
}

impl LoadErrorKind {
    /// Return the address of the browser page that explains this error.
    #[must_use]
    pub const fn page(self) -> &'static str {
        match self {
            Self::Offline => "browsr://offline",
            Self::Dns => "browsr://dns",
            Self::Timeout => "browsr://timeout",
            Self::Certificate => "browsr://invalid",
            Self::Unreachable => "browsr://unreachable",
            Self::BadAnswer => "browsr://bad-answer",
        }
    }
}
