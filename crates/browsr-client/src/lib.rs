//! Public Rust AXP `1.0` client SDK for `browsr`.

mod client;
mod error;
mod transport;
mod types;

pub use client::AxpBrowserClient;
pub use error::ClientError;
pub use types::{
    ActParams, CloseResult, ControlResult, FindMatch, FindResult, ObserveResult, OpenResult,
    QueryFilter, QueryResult,
};
