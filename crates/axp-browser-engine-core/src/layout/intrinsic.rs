//! Intrinsic sizing helpers for replaced media elements (`<video>`, `<canvas>`, `<iframe>`,
//! `<audio>`, `<svg>`, `<img>`).

use crate::dom::NodeSlot;
use crate::images::DecodedImageCache;

use super::entry::{
    DEFAULT_AUDIO_HEIGHT, DEFAULT_AUDIO_WIDTH, DEFAULT_IFRAME_HEIGHT, DEFAULT_IFRAME_WIDTH,
    DEFAULT_VIDEO_HEIGHT, DEFAULT_VIDEO_WIDTH,
};

const DEFAULT_REPLACED_WIDTH: f32 = 300.0;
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
        let width = parse_media_dim_opt(slot.attr("width"));
        let height = parse_media_dim_opt(slot.attr("height"));
        let (natural_w, natural_h) = slot
            .natural_size
            .map_or((DEFAULT_VIDEO_WIDTH, DEFAULT_VIDEO_HEIGHT), |(w, h)| {
                (w as f32, h as f32)
            });
        // One attribute alone scales a loaded video. An unloaded one keeps the default side.
        let ratio = slot
            .natural_size
            .and_then(|_| ratio_of(natural_w, natural_h));
        let w = width
            .or_else(|| Some(height? * ratio?))
            .unwrap_or(natural_w);
        let h = height
            .or_else(|| Some(width? / ratio?))
            .unwrap_or(natural_h);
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
    let view_box = slot
        .attr("viewBox")
        .or_else(|| slot.attr("viewbox"))
        .and_then(crate::svg::parse_viewbox);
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
    let src = slot.attr("src");
    let data_nat = src.and_then(|url| {
        if is_svg_data_url(url) {
            svg_data_url_natural_size(url)
        } else {
            None
        }
    });
    let natural = if let Some(nat) = data_nat {
        Some(nat)
    } else {
        images
            .zip(src)
            .and_then(|(cache, url)| cache.peek_resolved(base_url, url))
            .filter(|img| img.width > 0 && img.height > 0)
            .map(|img| NaturalSize::with_ratio(img.width as f32, img.height as f32))
            .or_else(|| src.and_then(raster_data_url_natural_size))
    };
    match (attr_w, attr_h, natural) {
        (Some(w), Some(h), _) => Some(NaturalSize {
            ratio: natural.and_then(|n| n.ratio).or_else(|| ratio_of(w, h)),
            ..NaturalSize::fixed(w, h)
        }),
        (Some(w), None, Some(nat)) => {
            let h = nat
                .ratio
                .filter(|&r| r > 0.0)
                .map(|r| w / r)
                .or(nat.height)
                .unwrap_or(DEFAULT_REPLACED_HEIGHT);
            Some(NaturalSize {
                width: Some(w),
                height: Some(h),
                ratio: nat.ratio,
            })
        }
        (None, Some(h), Some(nat)) => {
            let w = nat
                .ratio
                .filter(|&r| r > 0.0)
                .map(|r| h * r)
                .or(nat.width)
                .unwrap_or(DEFAULT_REPLACED_WIDTH);
            Some(NaturalSize {
                width: Some(w),
                height: Some(h),
                ratio: nat.ratio,
            })
        }
        (None, None, Some(nat)) => Some(nat),
        (Some(w), None, None) => Some(NaturalSize::with_ratio(w, w)),
        (None, Some(h), None) => Some(NaturalSize::with_ratio(h, h)),
        (None, None, None) => None,
    }
}

fn is_svg_data_url(src: &str) -> bool {
    let trimmed = src.trim();
    trimmed
        .get(..18)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:image/svg+xml"))
}

fn split_data_url(src: &str) -> Option<(&str, bool, &str)> {
    let trimmed = src.trim();
    let rest = trimmed.get(5..)?.strip_prefix("").filter(|_| {
        trimmed
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
    })?;
    let (meta, payload) = rest.split_once(',')?;
    let mut parts = meta.split(';');
    let mime = parts.next()?.trim();
    let is_base64 = parts.any(|p| p.trim().eq_ignore_ascii_case("base64"));
    Some((mime, is_base64, payload))
}

fn svg_data_url_natural_size(src: &str) -> Option<NaturalSize> {
    let (mime, is_base64, payload) = split_data_url(src)?;
    if !mime.eq_ignore_ascii_case("image/svg+xml") {
        return None;
    }
    let bytes = if is_base64 {
        decode_base64(payload.as_bytes())?
    } else {
        percent_decode(payload.as_bytes())
    };
    if bytes.len() > 256 * 1024 {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    let dom = crate::dom::parse_html_chunked(text);
    let svg = dom
        .iter_slots()
        .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("svg")))?;
    Some(svg_natural_size(svg))
}

fn raster_data_url_natural_size(src: &str) -> Option<NaturalSize> {
    let (mime, is_base64, payload) = split_data_url(src)?;
    if !is_base64 {
        return None;
    }
    let supported = mime.eq_ignore_ascii_case("image/png")
        || mime.eq_ignore_ascii_case("image/jpeg")
        || mime.eq_ignore_ascii_case("image/jpg")
        || mime.eq_ignore_ascii_case("image/gif")
        || mime.eq_ignore_ascii_case("image/webp");
    if !supported {
        return None;
    }
    let bytes = decode_base64(payload.as_bytes())?;
    let dims = crate::images::probe_image_dimensions(&bytes).ok()?;
    Some(NaturalSize::with_ratio(
        dims.width as f32,
        dims.height as f32,
    ))
}

fn percent_decode(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0usize;
    while i < input.len() {
        if input[i] == b'%'
            && i + 2 < input.len()
            && let (Some(hi), Some(lo)) = (hex_val(input[i + 1]), hex_val(input[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(input[i]);
        i += 1;
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_base64(input: &[u8]) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let filtered: Vec<u8> = input
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if filtered.is_empty() || !filtered.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(filtered.len() / 4 * 3);
    for chunk in filtered.as_chunks::<4>().0 {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Some(out)
}

fn parse_media_dim_opt(raw: Option<&str>) -> Option<f32> {
    raw.and_then(|s| s.trim().trim_end_matches("px").trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
}

fn parse_media_dim(raw: Option<&str>, fallback: f32) -> f32 {
    parse_media_dim_opt(raw).unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_data_urls_preserve_natural_dimensions_and_ratio() {
        let bare = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg'%3E%3Crect width='100%' height='100%'/%3E%3C/svg%3E";
        assert_eq!(
            svg_data_url_natural_size(bare),
            Some(NaturalSize {
                width: None,
                height: None,
                ratio: None,
            })
        );

        let vb_only = "data:image/svg+xml,%3Csvg viewBox='0 0 100 10' xmlns='http://www.w3.org/2000/svg'%3E%3C/svg%3E";
        assert_eq!(
            svg_data_url_natural_size(vb_only),
            Some(NaturalSize {
                width: None,
                height: None,
                ratio: Some(10.0),
            })
        );

        let vb_w = "data:image/svg+xml,%3Csvg viewBox='0 0 100 10' width='100px' xmlns='http://www.w3.org/2000/svg'%3E%3C/svg%3E";
        assert_eq!(
            svg_data_url_natural_size(vb_w),
            Some(NaturalSize {
                width: Some(100.0),
                height: None,
                ratio: Some(10.0),
            })
        );

        let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAMgAAACWAQMAAAChElVaAAAABGdBTUEAALGPC/xhBQAAACBjSFJNAAB6JgAAgIQAAPoAAACA6AAAdTAAAOpgAAA6mAAAF3CculE8AAAABlBMVEUAgAD///8UPy9PAAAAAWJLR0QB/wIt3gAAAAd0SU1FB+MBDwkdA1Cz/EMAAAAbSURBVEjH7cGBAAAAAMOg+VPf4ARVAQAAAM8ADzwAAeM8wQsAAAAldEVYdGRhdGU6Y3JlYXRlADIwMTktMDEtMTVUMTc6Mjk6MDMtMDg6MDCYDy9IAAAAJXRFWHRkYXRlOm1vZGlmeQAyMDE5LTAxLTE1VDE3OjI5OjAzLTA4OjAw6VKX9AAAAABJRU5ErkJggg==";
        assert_eq!(
            raster_data_url_natural_size(png),
            Some(NaturalSize::with_ratio(200.0, 150.0))
        );
    }
    #[test]
    fn svg_intrinsic_size_008_layout_dimensions() {
        let html = r#"<!doctype html><html><head><style>
            .block { display: block; width: 400px; height: 400px; border: 2px solid black; }
            svg { background: teal; height: max-content; }
        </style></head><body>
            <div class="block"><svg id="s1"></svg></div>
            <div class="block"><svg id="s2" width="40" viewBox="0 0 4 1"></svg></div>
            <div class="block"><svg id="s3" height="40" viewBox="0 0 4 1"></svg></div>
            <div class="block"><svg id="s4" width="40" height="40" viewBox="0 0 4 1"></svg></div>
            <div class="block"><svg id="s5" viewBox="0 0 4 1"></svg></div>
        </body></html>"#;
        let dom = crate::dom::parse_html_chunked(html);
        let styles = crate::css::compute_styles(&dom);
        let tree = crate::layout::compute_layout(&dom, &styles, crate::layout::Viewport::default());
        let dims = |id: &str| {
            let slot = (0..dom.len() as u32)
                .find(|&i| dom.get(i).and_then(|s| s.attr("id")) == Some(id))
                .expect("svg slot");
            let cm = tree.client_metrics(slot).expect("client metrics");
            (cm.client_width, cm.client_height)
        };
        assert_eq!(dims("s1"), (300.0, 150.0));
        assert_eq!(dims("s2"), (40.0, 10.0));
        assert_eq!(dims("s3"), (160.0, 40.0));
        assert_eq!(dims("s4"), (40.0, 40.0));
        assert_eq!(dims("s5"), (400.0, 100.0));
    }
}
