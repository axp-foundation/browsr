//! Intrinsic sizing helpers for replaced media elements (`<video>`, `<canvas>`, `<iframe>`,
//! `<audio>`, `<svg>`, `<img>`).

use crate::dom::NodeSlot;
use crate::images::DecodedImageCache;

use super::taffy_bridge::{
    DEFAULT_AUDIO_HEIGHT, DEFAULT_AUDIO_WIDTH, DEFAULT_IFRAME_HEIGHT, DEFAULT_IFRAME_WIDTH,
    DEFAULT_VIDEO_HEIGHT, DEFAULT_VIDEO_WIDTH,
};

/// Width of a replaced element without natural dimensions.
const DEFAULT_REPLACED_WIDTH: f32 = 300.0;
/// Height of a replaced element without natural dimensions.
const DEFAULT_REPLACED_HEIGHT: f32 = 150.0;

/// Natural dimensions of a replaced element. A missing part means the element has none.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct NaturalSize {
    pub(super) width: Option<f32>,
    pub(super) height: Option<f32>,
    /// Width divided by height.
    pub(super) ratio: Option<f32>,
}

impl NaturalSize {
    fn fixed(width: f32, height: f32) -> Self {
        Self {
            width: Some(width),
            height: Some(height),
            ratio: None,
        }
    }

    fn with_ratio(width: f32, height: f32) -> Self {
        Self {
            ratio: ratio_of(width, height),
            ..Self::fixed(width, height)
        }
    }

    /// Content size when CSS leaves both dimensions `auto`.
    pub(super) fn default_content_size(self, available_width: f32) -> (f32, f32) {
        let width = self
            .width
            .unwrap_or_else(|| match (self.height, self.ratio) {
                (Some(height), Some(ratio)) => height * ratio,
                (None, Some(_)) => available_width.max(0.0),
                (_, None) => DEFAULT_REPLACED_WIDTH,
            });
        let height = match (self.height, self.ratio) {
            (Some(height), _) => height,
            (None, Some(ratio)) => width / ratio,
            (None, None) => DEFAULT_REPLACED_HEIGHT,
        };
        (width, height)
    }
}

fn ratio_of(width: f32, height: f32) -> Option<f32> {
    let ratio = width / height;
    (ratio.is_finite() && ratio > 0.0).then_some(ratio)
}

/// Return the natural dimensions of `slot`, or `None` when it is not a replaced element
/// or its content is not available.
pub(super) fn natural_size(
    slot: &NodeSlot,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) -> Option<NaturalSize> {
    let tag = slot.tag()?;
    if tag.eq_ignore_ascii_case("video") || tag.eq_ignore_ascii_case("canvas") {
        let w = parse_media_dim(slot.attr("width"), DEFAULT_VIDEO_WIDTH);
        let h = parse_media_dim(slot.attr("height"), DEFAULT_VIDEO_HEIGHT);
        return Some(NaturalSize::with_ratio(w, h));
    }
    if tag.eq_ignore_ascii_case("iframe") {
        let w = parse_media_dim(slot.attr("width"), DEFAULT_IFRAME_WIDTH);
        let h = parse_media_dim(slot.attr("height"), DEFAULT_IFRAME_HEIGHT);
        return Some(NaturalSize::fixed(w, h));
    }
    if tag.eq_ignore_ascii_case("audio") {
        return Some(if slot.attr("controls").is_some() {
            NaturalSize::fixed(DEFAULT_AUDIO_WIDTH, DEFAULT_AUDIO_HEIGHT)
        } else {
            NaturalSize::fixed(0.0, 0.0)
        });
    }
    if tag.eq_ignore_ascii_case("svg") {
        return Some(svg_natural_size(slot));
    }
    if tag.eq_ignore_ascii_case("img") {
        return img_natural_size(slot, images, base_url);
    }
    None
}

fn svg_natural_size(slot: &NodeSlot) -> NaturalSize {
    let width = parse_media_dim_opt(slot.attr("width"));
    let height = parse_media_dim_opt(slot.attr("height"));
    let view_box = slot.attr("viewBox").and_then(crate::svg::parse_viewbox);
    let ratio = match (width, height) {
        (Some(w), Some(h)) => ratio_of(w, h),
        _ => view_box.and_then(|vb| ratio_of(vb.width, vb.height)),
    };
    NaturalSize {
        width,
        height,
        ratio,
    }
}

fn img_natural_size(
    slot: &NodeSlot,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) -> Option<NaturalSize> {
    let attr_w = parse_media_dim_opt(slot.attr("width"));
    let attr_h = parse_media_dim_opt(slot.attr("height"));
    let natural = images
        .zip(slot.attr("src"))
        .and_then(|(cache, src)| cache.peek_resolved(base_url, src))
        .filter(|img| img.width > 0 && img.height > 0)
        .map(|img| (img.width as f32, img.height as f32));
    match (attr_w, attr_h, natural) {
        (Some(w), Some(h), _) => Some(NaturalSize {
            ratio: natural.map_or_else(|| ratio_of(w, h), |(nw, nh)| ratio_of(nw, nh)),
            ..NaturalSize::fixed(w, h)
        }),
        (Some(w), None, Some((nw, nh))) => Some(NaturalSize::with_ratio(w, w * (nh / nw))),
        (None, Some(h), Some((nw, nh))) => Some(NaturalSize::with_ratio(h * (nw / nh), h)),
        (None, None, Some((nw, nh))) => Some(NaturalSize::with_ratio(nw, nh)),
        (Some(w), None, None) => Some(NaturalSize::with_ratio(w, w)),
        (None, Some(h), None) => Some(NaturalSize::with_ratio(h, h)),
        (None, None, None) => None,
    }
}

fn parse_media_dim_opt(raw: Option<&str>) -> Option<f32> {
    raw.and_then(|s| s.trim().trim_end_matches("px").trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
}

fn parse_media_dim(raw: Option<&str>, fallback: f32) -> f32 {
    parse_media_dim_opt(raw).unwrap_or(fallback)
}
