//! Engine-owned frame tree metadata, remote frame placeholders, and cross-tab window state.

mod remote;
mod state;
mod tree;

pub(crate) use state::{NESTED_DOC_ID_BASE, PageFocus, origin_from_url_str};
pub use tree::{EngineFrameTree, FrameTreeNode, FrameTreeSnapshot};
