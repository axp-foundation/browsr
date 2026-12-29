//! Software video decoding from MP4 and WebM files.

mod clip;
mod codec;
mod container;
mod picture;

pub use clip::{ClipInfo, MAX_VIDEO_SIDE, VideoClip};
pub(crate) use container::{Demuxer, Timeline, unreadable};
pub use picture::{RgbaPicture, YuvPicture};
