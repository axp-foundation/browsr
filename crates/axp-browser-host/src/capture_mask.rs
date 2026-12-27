//! Cover for the sensitive areas of a page image.

use axp_browser_present::{DamageRect, SensitiveReason, SensitiveRect, mask_rgba_for_agent};

use crate::adapter::CaptureResult;
use crate::error::HostError;

impl CaptureResult {
    /// Cover every sensitive area of the image. Returns the number of covered areas.
    pub fn mask_sensitive(&mut self) -> Result<usize, HostError> {
        let rects: Vec<SensitiveRect> = self
            .sensitive_rects
            .iter()
            .map(|r| SensitiveRect {
                rect: DamageRect {
                    x: r.x,
                    y: r.y,
                    width: r.width,
                    height: r.height,
                },
                reason: SensitiveReason::HostPolicyRule,
            })
            .collect();
        mask_rgba_for_agent(self.width, self.height, &mut self.rgba, &rects)
            .map_err(|err| HostError::Server(format!("mask of sensitive areas failed: {err}")))
    }
}
