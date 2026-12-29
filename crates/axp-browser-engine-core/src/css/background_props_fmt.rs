//! CSSOM serializers for background, replaced-element fit, clip-path, filter, mask,
//! and border-image computed values.

use super::background_props::{
    BackgroundBox, BackgroundImage, BackgroundPosition, BackgroundRepeat, BackgroundRepeatMode,
    BackgroundSize, BorderImageRepeat, ClipPath, CssFilter, MaskSpec, ObjectFit, ObjectPosition,
    RadialGradient, RadialShape,
};
use super::types::{Color, GradientStop, Length};

/// Format a CSS `background-image` layer list.
#[must_use]
pub fn format_background_image(layers: &[BackgroundImage]) -> String {
    if layers.is_empty() {
        return "none".to_owned();
    }
    layers
        .iter()
        .map(format_single_background_image)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Format a single [`BackgroundImage`] value.
#[must_use]
pub fn format_single_background_image(img: &BackgroundImage) -> String {
    match img {
        BackgroundImage::None => "none".to_owned(),
        BackgroundImage::Url(u) => format!("url(\"{u}\")"),
        BackgroundImage::LinearGradient(g) => {
            let spec = g.direction_keyword.clone().unwrap_or_else(|| {
                if (g.angle_deg - 180.0).abs() < 1e-4 {
                    String::new()
                } else {
                    format!("{}deg", fmt_num(g.angle_deg))
                }
            });
            format_gradient_fn(
                "linear-gradient",
                &spec,
                g.color_interpolation.as_deref(),
                &g.stops,
            )
        }
        BackgroundImage::RadialGradient(g) => format_radial_gradient(g),
        BackgroundImage::ConicGradient(g) => {
            let mut parts = Vec::new();
            if g.angle_deg.abs() >= 1e-4 {
                parts.push(format!("from {}deg", fmt_num(g.angle_deg)));
            }
            if !is_center_pos(g.center) {
                parts.push(format!("at {}", fmt_pos(g.center)));
            }
            format_gradient_fn(
                "conic-gradient",
                &parts.join(" "),
                g.color_interpolation.as_deref(),
                &g.stops,
            )
        }
        BackgroundImage::ImageSet(cands) => {
            let parts: Vec<String> = cands
                .iter()
                .map(|c| format!("url(\"{}\") {}x", c.url, fmt_num(c.resolution)))
                .collect();
            format!("image-set({})", parts.join(", "))
        }
        BackgroundImage::LightDark(light, dark) => format!(
            "light-dark({}, {})",
            format_single_background_image(light),
            format_single_background_image(dark)
        ),
    }
}

/// Format a single [`BackgroundImage`] resolved against `is_dark` for `light-dark()`.
///
/// Per CSS Color 5, `none` selected from `light-dark()` computes to `image(rgba(0, 0, 0, 0))`.
#[must_use]
pub fn format_single_background_image_with_scheme(img: &BackgroundImage, is_dark: bool) -> String {
    match img {
        BackgroundImage::LightDark(light, dark) => {
            let chosen = if is_dark { dark } else { light };
            match chosen.as_ref() {
                BackgroundImage::None => "image(rgba(0, 0, 0, 0))".to_owned(),
                other => format_single_background_image_with_scheme(other, is_dark),
            }
        }
        other => format_single_background_image(other),
    }
}

/// Format a CSS `background-size` list.
#[must_use]
pub fn format_background_size(sizes: &[BackgroundSize]) -> String {
    if sizes.is_empty() {
        return "auto".to_owned();
    }
    sizes
        .iter()
        .map(|s| match *s {
            BackgroundSize::Auto => "auto".to_owned(),
            BackgroundSize::Cover => "cover".to_owned(),
            BackgroundSize::Contain => "contain".to_owned(),
            BackgroundSize::Explicit { width, height } => {
                format!("{} {}", fmt_len(width), fmt_len(height))
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Format a CSS `background-position` list.
#[must_use]
pub fn format_background_position(positions: &[BackgroundPosition]) -> String {
    if positions.is_empty() {
        return "0% 0%".to_owned();
    }
    positions
        .iter()
        .copied()
        .map(fmt_pos)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Format a CSS `background-repeat` list.
#[must_use]
pub fn format_background_repeat(repeats: &[BackgroundRepeat]) -> String {
    if repeats.is_empty() {
        return "repeat".to_owned();
    }
    repeats
        .iter()
        .map(|r| match (r.x, r.y) {
            (BackgroundRepeatMode::Repeat, BackgroundRepeatMode::NoRepeat) => "repeat-x".to_owned(),
            (BackgroundRepeatMode::NoRepeat, BackgroundRepeatMode::Repeat) => "repeat-y".to_owned(),
            (a, b) if a == b => fmt_repeat_mode(a).to_owned(),
            (a, b) => format!("{} {}", fmt_repeat_mode(a), fmt_repeat_mode(b)),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Parse and canonically serialize a comma-separated CSS `background-clip` list.
///
/// Supports `border-box`, `padding-box`, `content-box`, `border-area`, `text`,
/// and the two-keyword pair `border-area text` (in either order, serialized as `border-area text`).
#[must_use]
pub fn parse_background_clip(value: &str) -> Option<String> {
    let mut out = Vec::new();
    for item in super::values::split_top_level_commas(value.trim())
        .into_iter()
        .take(16)
    {
        let toks = super::flex_grid::split_top_level_whitespace(item.trim());
        let layer = match toks.as_slice() {
            [one] => match one.to_ascii_lowercase().as_str() {
                "border-box" => "border-box",
                "padding-box" => "padding-box",
                "content-box" => "content-box",
                "border-area" => "border-area",
                "text" => "text",
                _ => return None,
            },
            [a, b]
                if (a.eq_ignore_ascii_case("border-area") && b.eq_ignore_ascii_case("text"))
                    || (a.eq_ignore_ascii_case("text")
                        && b.eq_ignore_ascii_case("border-area")) =>
            {
                "border-area text"
            }
            _ => return None,
        };
        out.push(layer);
    }
    (!out.is_empty()).then(|| out.join(", "))
}

/// Format a CSS `background-origin` or `background-clip` list.
#[must_use]
pub fn format_background_box(boxes: &[BackgroundBox]) -> String {
    if boxes.is_empty() {
        return "border-box".to_owned();
    }
    boxes
        .iter()
        .map(|b| match b {
            BackgroundBox::BorderBox => "border-box",
            BackgroundBox::PaddingBox => "padding-box",
            BackgroundBox::ContentBox => "content-box",
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Parse and canonically serialize a comma-separated CSS `background-attachment` list.
pub(super) fn parse_background_attachment(value: &str) -> Option<String> {
    let mut out = Vec::new();
    for item in super::values::split_top_level_commas(value.trim())
        .into_iter()
        .take(16)
    {
        let kw = match item.trim().to_ascii_lowercase().as_str() {
            "scroll" => "scroll",
            "fixed" => "fixed",
            "local" => "local",
            _ => return None,
        };
        out.push(kw);
    }
    (!out.is_empty()).then(|| out.join(", "))
}

/// Format a comma-separated list of computed axis lengths.
pub(super) fn format_length_list(lens: &[Length]) -> String {
    lens.iter()
        .copied()
        .map(fmt_len)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Record a canonical computed value for a single independent background longhand.
pub(super) fn record_bg_longhand(style: &mut super::types::ComputedStyle, prop: &str, val: String) {
    let lists = style.background_longhands.get_or_insert_with(Box::default);
    match prop {
        "background-attachment" => lists.attachment = Some(val),
        "background-clip" => lists.clip = Some(val),
        "background-origin" => lists.origin = Some(val),
        "background-position" => lists.position = Some(val),
        "background-position-x" => {
            lists.position_x = Some(val);
            lists.position = None;
        }
        "background-position-y" => {
            lists.position_y = Some(val);
            lists.position = None;
        }
        "background-repeat" => lists.repeat = Some(val),
        "background-size" => lists.size = Some(val),
        _ => {}
    }
}

/// Record canonical `background-position`, `background-position-x`, and `background-position-y`.
pub(super) fn record_bg_position(
    style: &mut super::types::ComputedStyle,
    positions: &[BackgroundPosition],
) {
    let xs: Vec<Length> = positions.iter().map(|p| p.x).collect();
    let ys: Vec<Length> = positions.iter().map(|p| p.y).collect();
    let lists = style.background_longhands.get_or_insert_with(Box::default);
    lists.position = Some(format_background_position(positions));
    lists.position_x = Some(format_length_list(&xs));
    lists.position_y = Some(format_length_list(&ys));
}

/// Format CSS `object-fit`.
#[must_use]
pub fn format_object_fit(fit: ObjectFit) -> &'static str {
    match fit {
        ObjectFit::Fill => "fill",
        ObjectFit::Contain => "contain",
        ObjectFit::Cover => "cover",
        ObjectFit::None => "none",
        ObjectFit::ScaleDown => "scale-down",
    }
}

/// Format CSS `object-position`.
#[must_use]
pub fn format_object_position(pos: ObjectPosition) -> String {
    format!("{} {}", fmt_len(pos.x), fmt_len(pos.y))
}

/// Format CSS `clip-path`.
#[must_use]
pub fn format_clip_path(clip: &ClipPath) -> String {
    match clip {
        ClipPath::None => "none".to_owned(),
        ClipPath::Inset {
            top,
            right,
            bottom,
            left,
            radii,
        } => {
            let base = format!(
                "inset({} {} {} {}",
                fmt_len(*top),
                fmt_len(*right),
                fmt_len(*bottom),
                fmt_len(*left)
            );
            if radii.is_zero() {
                format!("{base})")
            } else {
                format!(
                    "{base} round {})",
                    super::border_format::format_border_radii(*radii)
                )
            }
        }
        ClipPath::Circle { radius, center } => {
            format!("circle({} at {})", fmt_len(*radius), fmt_pos(*center))
        }
        ClipPath::Ellipse { rx, ry, center } => format!(
            "ellipse({} {} at {})",
            fmt_len(*rx),
            fmt_len(*ry),
            fmt_pos(*center)
        ),
        ClipPath::Polygon { even_odd, points } => {
            let rule = if *even_odd { "evenodd, " } else { "" };
            let pts: Vec<String> = points
                .iter()
                .map(|&(x, y)| format!("{} {}", fmt_len(x), fmt_len(y)))
                .collect();
            format!("polygon({rule}{})", pts.join(", "))
        }
        ClipPath::Url(url) => format!("url({url})"),
    }
}

/// Format CSS `filter` or `backdrop-filter`.
#[must_use]
pub fn format_filter(filters: &[CssFilter]) -> String {
    format_filter_with_current(filters, None)
}

/// Format CSS `filter` or `backdrop-filter`, resolving `currentcolor` shadows against `current`.
#[must_use]
pub fn format_filter_with_current(filters: &[CssFilter], current: Option<Color>) -> String {
    if filters.is_empty() {
        return "none".to_owned();
    }
    let resolved_current = current.unwrap_or(Color {
        r: 0,
        g: 0,
        b: 0,
        a: 255,
    });
    filters
        .iter()
        .map(|f| match f {
            CssFilter::Blur(px) => format!("blur({}px)", fmt_num(*px)),
            CssFilter::Brightness(v) => format!("brightness({})", fmt_num(*v)),
            CssFilter::Contrast(v) => format!("contrast({})", fmt_num(*v)),
            CssFilter::Grayscale(v) => format!("grayscale({})", fmt_num(*v)),
            CssFilter::Opacity(v) => format!("opacity({})", fmt_num(*v)),
            CssFilter::Saturate(v) => format!("saturate({})", fmt_num(*v)),
            CssFilter::Sepia(v) => format!("sepia({})", fmt_num(*v)),
            CssFilter::Invert(v) => format!("invert({})", fmt_num(*v)),
            CssFilter::HueRotate(deg) => format!("hue-rotate({}deg)", fmt_num(*deg)),
            CssFilter::DropShadow(s) => format!(
                "drop-shadow({} {}px {}px {}px)",
                fmt_color(s.color),
                fmt_num(s.offset_x),
                fmt_num(s.offset_y),
                fmt_num(s.blur)
            ),
            CssFilter::DropShadowCurrent {
                offset_x,
                offset_y,
                blur,
            } => format!(
                "drop-shadow({} {}px {}px {}px)",
                fmt_color(resolved_current),
                fmt_num(*offset_x),
                fmt_num(*offset_y),
                fmt_num(*blur)
            ),
            CssFilter::Url(u) => format!("url(\"{u}\")"),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Format CSS `mask-image`.
#[must_use]
pub fn format_mask_image(mask: &MaskSpec) -> String {
    format_background_image(&mask.images)
}

/// Format CSS `border-image-repeat`.
#[must_use]
pub fn format_border_image_repeat(rx: BorderImageRepeat, ry: BorderImageRepeat) -> String {
    let name = |r| match r {
        BorderImageRepeat::Stretch => "stretch",
        BorderImageRepeat::Repeat => "repeat",
        BorderImageRepeat::Round => "round",
        BorderImageRepeat::Space => "space",
    };
    if rx == ry {
        name(rx).to_owned()
    } else {
        format!("{} {}", name(rx), name(ry))
    }
}

fn fmt_num(v: f32) -> String {
    if (v - v.round()).abs() < 1e-4 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.3}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

fn fmt_len(len: Length) -> String {
    match len {
        Length::Auto => "auto".to_owned(),
        Length::Px(px) => format!("{}px", fmt_num(px)),
        Length::Percent(pct) => format!("{}%", fmt_num(pct)),
        Length::Vw(v) => format!("{}vw", fmt_num(v)),
        Length::Vh(v) => format!("{}vh", fmt_num(v)),
        Length::Vmin(v) => format!("{}vmin", fmt_num(v)),
        Length::Vmax(v) => format!("{}vmax", fmt_num(v)),
        Length::Calc { px, pct } => format!("calc({}% + {}px)", fmt_num(pct), fmt_num(px)),
        Length::Math(id) => super::calc_expr::format_calc(id),
        Length::MinContent => "min-content".to_owned(),
        Length::MaxContent => "max-content".to_owned(),
        Length::FitContent(None) => "fit-content".to_owned(),
        Length::FitContent(Some(id)) => {
            format!("fit-content({})", super::calc_expr::format_calc(id))
        }
    }
}

fn fmt_pos(pos: BackgroundPosition) -> String {
    format!("{} {}", fmt_len(pos.x), fmt_len(pos.y))
}

fn fmt_color(c: Color) -> String {
    if c.a == 255 {
        format!("rgb({}, {}, {})", c.r, c.g, c.b)
    } else {
        format!(
            "rgba({}, {}, {}, {})",
            c.r,
            c.g,
            c.b,
            fmt_num(f32::from(c.a) / 255.0)
        )
    }
}

fn fmt_stops(stops: &[GradientStop]) -> String {
    let last = stops.len().saturating_sub(1);
    let evenly_spaced = stops.len() >= 2
        && stops
            .iter()
            .enumerate()
            .all(|(i, s)| (s.position - i as f32 / last as f32).abs() < 1e-4);
    stops
        .iter()
        .map(|s| {
            if evenly_spaced {
                fmt_color(s.color)
            } else {
                format!("{} {}%", fmt_color(s.color), fmt_num(s.position * 100.0))
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_gradient_fn(
    name: &str,
    spec: &str,
    color_interp: Option<&str>,
    stops: &[GradientStop],
) -> String {
    let stops_s = fmt_stops(stops);
    match (spec.is_empty(), color_interp) {
        (true, None) => format!("{name}({stops_s})"),
        (true, Some(in_m)) => format!("{name}(in {in_m}, {stops_s})"),
        (false, None) => format!("{name}({spec}, {stops_s})"),
        (false, Some(in_m)) => format!("{name}({spec} in {in_m}, {stops_s})"),
    }
}

fn is_center_pos(pos: BackgroundPosition) -> bool {
    matches!(pos.x, Length::Percent(x) if (x - 50.0).abs() < 1e-4)
        && matches!(pos.y, Length::Percent(y) if (y - 50.0).abs() < 1e-4)
}

fn format_radial_gradient(g: &RadialGradient) -> String {
    use super::background_props::RadialSize;
    let mut parts = Vec::new();
    match g.size {
        RadialSize::Explicit(rx, None) => {
            parts.push(fmt_len(rx));
        }
        RadialSize::Explicit(rx, Some(ry)) => {
            parts.push(fmt_len(rx));
            parts.push(fmt_len(ry));
        }
        RadialSize::FarthestCorner => {
            if g.shape == RadialShape::Circle {
                parts.push("circle".to_owned());
            }
        }
        RadialSize::ClosestSide => {
            if g.shape == RadialShape::Circle {
                parts.push("circle".to_owned());
            }
            parts.push("closest-side".to_owned());
        }
        RadialSize::FarthestSide => {
            if g.shape == RadialShape::Circle {
                parts.push("circle".to_owned());
            }
            parts.push("farthest-side".to_owned());
        }
        RadialSize::ClosestCorner => {
            if g.shape == RadialShape::Circle {
                parts.push("circle".to_owned());
            }
            parts.push("closest-corner".to_owned());
        }
    }
    if !is_center_pos(g.center) {
        parts.push(format!("at {}", fmt_pos(g.center)));
    }
    format_gradient_fn(
        "radial-gradient",
        &parts.join(" "),
        g.color_interpolation.as_deref(),
        &g.stops,
    )
}

fn fmt_repeat_mode(m: BackgroundRepeatMode) -> &'static str {
    match m {
        BackgroundRepeatMode::Repeat => "repeat",
        BackgroundRepeatMode::Space => "space",
        BackgroundRepeatMode::Round => "round",
        BackgroundRepeatMode::NoRepeat => "no-repeat",
    }
}

#[cfg(test)]
mod tests {
    use super::super::background_props_effects::*;
    use super::super::background_props_parse::*;
    use super::*;

    #[test]
    fn parses_and_serializes_multi_layer_background_images() {
        let raw = r#"url("a.png"), linear-gradient(90deg, #ff0000, #0000ff), radial-gradient(circle at 20% 30%, red 0%, blue 100%), conic-gradient(from 45deg at center, red, green, blue), image-set("x.png" 1x, "y.webp" 2x)"#;
        let layers = parse_background_image(raw).expect("parse layers");
        assert_eq!(layers.len(), 5);
        assert!(matches!(&layers[0], BackgroundImage::Url(u) if u == "a.png"));
        assert!(matches!(&layers[1], BackgroundImage::LinearGradient(_)));
        assert!(matches!(
            &layers[2],
            BackgroundImage::RadialGradient(r) if r.shape == RadialShape::Circle
        ));
        assert!(matches!(
            &layers[3],
            BackgroundImage::ConicGradient(c) if (c.angle_deg - 45.0).abs() < 1e-3
        ));
        assert_eq!(layers[4].resolved_url(2.0), Some("y.webp"));
        let serialized = format_background_image(&layers);
        assert!(serialized.contains("url(\"a.png\")"));
        assert!(serialized.contains("radial-gradient(circle at 20% 30%"));
        assert!(serialized.contains("conic-gradient(from 45deg,"));
        assert_eq!(
            format_single_background_image(
                &parse_single_background_image("linear-gradient(30deg, red, blue)")
                    .expect("linear 30deg")
            ),
            "linear-gradient(30deg, rgb(255, 0, 0), rgb(0, 0, 255))"
        );
        assert_eq!(
            format_single_background_image(
                &parse_single_background_image("linear-gradient(red, blue)")
                    .expect("linear default")
            ),
            "linear-gradient(rgb(255, 0, 0), rgb(0, 0, 255))"
        );
        assert_eq!(
            format_single_background_image(
                &parse_single_background_image("linear-gradient(90deg, red 20%, blue 80%)")
                    .expect("linear explicit stops")
            ),
            "linear-gradient(90deg, rgb(255, 0, 0) 20%, rgb(0, 0, 255) 80%)"
        );
    }

    #[test]
    fn parses_background_size_position_repeat_and_boxes() {
        let sizes = parse_background_size("cover, contain, 100px auto, auto").expect("sizes");
        assert_eq!(sizes[0], BackgroundSize::Cover);
        assert_eq!(sizes[1], BackgroundSize::Contain);
        assert_eq!(
            format_background_size(&sizes),
            "cover, contain, 100px auto, auto"
        );

        let pos = parse_background_position("right 10px bottom 20px, top center").expect("pos");
        assert_eq!(
            pos[0],
            BackgroundPosition {
                x: Length::Calc {
                    px: -10.0,
                    pct: 100.0
                },
                y: Length::Calc {
                    px: -20.0,
                    pct: 100.0
                },
            }
        );
        assert_eq!(
            pos[1],
            BackgroundPosition {
                x: Length::Percent(50.0),
                y: Length::Percent(0.0),
            }
        );

        let rep = parse_background_repeat("repeat-x, space round, no-repeat").expect("repeat");
        assert_eq!(
            format_background_repeat(&rep),
            "repeat-x, space round, no-repeat"
        );

        let boxes = parse_background_box("border-box, padding-box, content-box").expect("boxes");
        assert_eq!(
            format_background_box(&boxes),
            "border-box, padding-box, content-box"
        );
    }

    #[test]
    fn parses_object_fit_position_clip_path_and_filter() {
        assert_eq!(parse_object_fit("scale-down"), Some(ObjectFit::ScaleDown));
        assert_eq!(format_object_fit(ObjectFit::Cover), "cover");
        let opos = parse_object_position("left 25%").expect("object-position");
        assert_eq!(format_object_position(opos), "0% 25%");

        let inset = parse_clip_path("inset(10px 20px round 8px)").expect("inset");
        assert!(format_clip_path(&inset).contains("round 8px"));
        let circle = parse_clip_path("circle(40px at 50% 50%)").expect("circle");
        assert_eq!(format_clip_path(&circle), "circle(40px at 50% 50%)");
        let ellipse = parse_clip_path("ellipse(30px 20px at left top)").expect("ellipse");
        assert_eq!(format_clip_path(&ellipse), "ellipse(30px 20px at 0% 0%)");
        let poly = parse_clip_path("polygon(evenodd, 0% 0%, 100% 0%, 50% 100%)").expect("poly");
        assert_eq!(
            format_clip_path(&poly),
            "polygon(evenodd, 0% 0%, 100% 0%, 50% 100%)"
        );

        let filters = parse_filter(
            "blur(4px) brightness(120%) grayscale(0.5) hue-rotate(90deg) drop-shadow(2px 4px 6px #000)",
        )
        .expect("filters");
        assert_eq!(filters.len(), 5);
        let fmt = format_filter(&filters);
        assert!(fmt.contains("blur(4px)"));
        assert!(fmt.contains("brightness(1.2)"));
        assert!(fmt.contains("hue-rotate(90deg)"));
        assert!(fmt.contains("drop-shadow("));
        assert!(parse_filter("blur (4px)").is_none());
        assert!(parse_filter("brightness(-1)").is_none());
        assert!(parse_filter("contrast(-10%)").is_none());
        assert!(parse_filter("grayscale(-0.2)").is_none());
        assert!(parse_filter("opacity(-0.5)").is_none());
        assert!(parse_filter("saturate(-2)").is_none());
        assert!(parse_filter("sepia(-0.1)").is_none());
        assert!(parse_filter("invert(-0.5)").is_none());
        assert!(parse_filter("drop-shadow(10px 10px -1px red)").is_none());
        assert!(parse_filter("url(#a #b)").is_none());
        assert_eq!(
            parse_filter("url('#a')"),
            Some(vec![CssFilter::Url("#a".to_owned())])
        );
        assert_eq!(
            parse_filter("opacity(300%)"),
            Some(vec![CssFilter::Opacity(1.0)])
        );
    }

    #[test]
    fn parses_mask_border_image_list_style_and_extracts_urls() {
        let mask =
            parse_mask_image("url('/m.svg'), linear-gradient(black, transparent)").expect("mask");
        assert!(mask.has_image());
        assert_eq!(parse_list_style_image("none"), Some(BackgroundImage::None));
        assert!(parse_border_image_slice("10 20% fill").expect("slice").2);
        assert_eq!(
            parse_border_image_repeat("round space"),
            Some((BorderImageRepeat::Round, BorderImageRepeat::Space))
        );
        let urls = extract_css_url_refs("url(a.png), url('b.svg'), image-set(\"c.webp\" 1x)");
        assert_eq!(urls, vec!["a.png", "b.svg", "c.webp"]);
    }

    #[test]
    fn parses_attachment_and_border_area_text_clip() {
        assert_eq!(
            parse_background_attachment("local, fixed, scroll, fixed"),
            Some("local, fixed, scroll, fixed".to_owned())
        );
        assert_eq!(parse_background_attachment("bogus"), None);
        assert_eq!(
            parse_background_clip("border-area text"),
            Some("border-area text".to_owned())
        );
        assert_eq!(
            parse_background_clip("text border-area"),
            Some("border-area text".to_owned())
        );
        assert_eq!(
            parse_background_clip("border-area text, content-box"),
            Some("border-area text, content-box".to_owned())
        );
        let ctx = super::super::units::LengthContext {
            font_size: 40.0,
            root_font_size: 16.0,
            viewport_width: 800.0,
            viewport_height: 600.0,
        };
        let xs =
            parse_background_position_axis_with_ctx("calc(10px - 0.5em), -20%, right, 15%", &ctx)
                .expect("bg pos x");
        assert_eq!(format_length_list(&xs), "-10px, -20%, 100%, 15%");
    }
}
