//! Engine-owned frame tree metadata, remote frame placeholders, and cross-tab window state.

mod attention;
mod remote;
mod state;
mod tree;
mod windows;

pub use state::PageFiles;
pub(crate) use state::{NESTED_DOC_ID_BASE, origin_from_url_str};
pub use tree::{EngineFrameTree, FrameTreeNode, FrameTreeSnapshot};
