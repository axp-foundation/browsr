//! Canonical per-frame page zoom types and bounds shared across host, IPC, and renderer.

use serde::{Deserialize, Serialize};

/// Default page zoom factor in thousandths (`1000` = 100% / 1.0x).
pub const DEFAULT_PAGE_ZOOM_MILLI: u32 = 1000;

/// Minimum supported page zoom factor in thousandths (`250` = 25% / 0.25x).
pub const MIN_PAGE_ZOOM_MILLI: u32 = 250;

/// Maximum supported page zoom factor in thousandths (`5000` = 500% / 5.0x).
pub const MAX_PAGE_ZOOM_MILLI: u32 = 5000;

/// Clamp a raw milli-percent page zoom value to [`MIN_PAGE_ZOOM_MILLI`]..=[`MAX_PAGE_ZOOM_MILLI`].
#[must_use]
pub const fn clamp_page_zoom_milli(zoom_milli: u32) -> u32 {
    if zoom_milli < MIN_PAGE_ZOOM_MILLI {
        MIN_PAGE_ZOOM_MILLI
    } else if zoom_milli > MAX_PAGE_ZOOM_MILLI {
        MAX_PAGE_ZOOM_MILLI
    } else {
        zoom_milli
    }
}

/// Validated per-frame page zoom factor stored in thousandths (`1000` = 100%).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ZoomMilli(u32);

impl Default for ZoomMilli {
    fn default() -> Self {
        Self(DEFAULT_PAGE_ZOOM_MILLI)
    }
}

impl ZoomMilli {
    /// Construct a clamped [`ZoomMilli`] value within `250..=5000`.
    #[must_use]
    pub const fn new(raw: u32) -> Self {
        Self(clamp_page_zoom_milli(raw))
    }

    /// Return the underlying milli-percent value (`1000` = 100%).
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Convert to a floating-point CSS-to-device scale multiplier (`1000` -> `1.0`).
    #[must_use]
    pub fn as_scale(self) -> f32 {
        self.0 as f32 / 1000.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_milli_clamps_and_scales() {
        assert_eq!(ZoomMilli::default().get(), 1000);
        assert_eq!(ZoomMilli::new(50).get(), MIN_PAGE_ZOOM_MILLI);
        assert_eq!(ZoomMilli::new(9000).get(), MAX_PAGE_ZOOM_MILLI);
        assert_eq!(ZoomMilli::new(2000).as_scale(), 2.0);
        assert_eq!(clamp_page_zoom_milli(0), MIN_PAGE_ZOOM_MILLI);
        assert_eq!(clamp_page_zoom_milli(10_000), MAX_PAGE_ZOOM_MILLI);
    }
}
