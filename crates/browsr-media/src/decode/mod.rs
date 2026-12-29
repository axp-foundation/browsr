//! Software video decoding from MP4 and WebM files.

mod clip;
mod codec;
mod picture;

pub use clip::{ClipInfo, MAX_VIDEO_SIDE, VideoClip};
pub use picture::{RgbaPicture, YuvPicture};
