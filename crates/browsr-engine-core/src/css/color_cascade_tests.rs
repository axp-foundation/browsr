//! Cascade integration tests verifying `color-mix()` with `var()` and `currentColor`.

use super::super::color::parse_color_with_current;
use super::super::types::Color;

#[test]
fn resolves_var_inside_color_mix_in_cascade() {
    let html = r#"<!doctype html><html><head><style>
        :root { --mui-palette-custom-primary: color(display-p3 0.197 0.197 0.197); }
        #btn {
            color: color-mix(in srgb, var(--mui-palette-custom-primary) 70%, transparent);
            background-color: var(--mui-palette-custom-primary);
        }
    </style></head><body><div id="btn">Sign In</div></body></html>"#;
    let dom = crate::dom::parse_html_chunked(html);
    let styles = crate::css::compute_styles(&dom);
    let btn_slot = (0..dom.len() as u32)
        .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some("btn"))
        .expect("btn slot");
    let style = styles.get(&btn_slot).expect("btn style");
    assert_eq!(
        style.background,
        Some(Color {
            r: 50,
            g: 50,
            b: 50,
            a: 255,
        })
    );
    assert_eq!(
        style.color,
        Some(Color {
            r: 50,
            g: 50,
            b: 50,
            a: 179,
        })
    );
}

#[test]
fn parses_color_mix_with_currentcolor_in_cascade() {
    assert_eq!(
        parse_color_with_current("color-mix(in srgb, currentColor 50%, red)", None),
        None
    );

    let html = r#"<!doctype html><html><head><style>
        #chip {
            color: #0000ff;
            background-color: color-mix(in srgb, currentColor 50%, #ff0000);
        }
    </style></head><body><div id="chip">Tag</div></body></html>"#;
    let dom = crate::dom::parse_html_chunked(html);
    let styles = crate::css::compute_styles(&dom);
    let chip_slot = (0..dom.len() as u32)
        .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some("chip"))
        .expect("chip slot");
    let style = styles.get(&chip_slot).expect("chip style");
    assert_eq!(
        style.background,
        Some(Color {
            r: 128,
            g: 0,
            b: 128,
            a: 255,
        })
    );
}
