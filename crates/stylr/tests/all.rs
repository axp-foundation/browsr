//! Consolidated standalone CSS value primitives conformance suite for `stylr`.

use stylr::{
    CalcOp, Color, ColorParseContext, CssLength, CssTransformOp, LengthContext, LengthUnit,
    compose_affine_2d, eval_calc, format_calc, format_color_css, format_css_length,
    format_transform_list, intern_calc, parse_color_base, parse_color_ext_with_context,
    parse_color_with_current, parse_computed_color, parse_css_length, parse_transform_list,
    resolve_px,
};

fn approx(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-4
}

#[test]
fn lengths_parse_format_and_resolve_all_units() {
    let ctx = LengthContext {
        viewport_width: 1000.0,
        viewport_height: 800.0,
        root_font_size: 16.0,
        elem_font_size: 20.0,
        container_basis: 400.0,
    };

    assert_eq!(
        parse_css_length("0"),
        Some(CssLength::new(0.0, LengthUnit::Px))
    );
    assert_eq!(
        parse_css_length("1.5rem"),
        Some(CssLength::new(1.5, LengthUnit::Rem))
    );
    assert_eq!(
        format_css_length(CssLength::new(24.0, LengthUnit::Px)),
        "24px"
    );
    assert_eq!(
        format_css_length(CssLength::new(50.0, LengthUnit::Pct)),
        "50%"
    );

    let cases = [
        ("16px", 16.0),
        ("2em", 40.0),
        ("2rem", 32.0),
        ("10vw", 100.0),
        ("10vh", 80.0),
        ("10vmin", 80.0),
        ("10vmax", 100.0),
        ("4ch", 40.0),
        ("25%", 100.0),
        ("1in", 96.0),
        ("72pt", 96.0),
        ("6pc", 96.0),
    ];
    for (raw, expected) in cases {
        let len = parse_css_length(raw).expect("parse length");
        assert!(
            approx(resolve_px(len, ctx), expected),
            "{raw}: expected {expected}, got {}",
            resolve_px(len, ctx)
        );
    }
    assert_eq!(parse_css_length("12foo"), None);
    assert_eq!(parse_css_length(""), None);
}

#[test]
fn transforms_parse_format_and_compose_affine() {
    assert_eq!(parse_transform_list("none"), Some(Vec::new()));
    assert_eq!(format_transform_list(&[]), "none");

    let ops = parse_transform_list("translate(10px, 20px) scale(2, 3) rotate(90deg)")
        .expect("parse transform");
    assert_eq!(
        ops,
        vec![
            CssTransformOp::Translate(10.0, 20.0),
            CssTransformOp::Scale(2.0, 3.0),
            CssTransformOp::RotateDeg(90.0),
        ]
    );
    assert_eq!(
        format_transform_list(&ops),
        "translate(10px, 20px) scale(2, 3) rotate(90deg)"
    );

    let m = compose_affine_2d(&[
        CssTransformOp::Translate(10.0, 5.0),
        CssTransformOp::Scale(2.0, 4.0),
    ]);
    assert!(approx(m[0], 2.0) && approx(m[3], 4.0));
    assert!(approx(m[4], 10.0) && approx(m[5], 5.0));

    let rot = compose_affine_2d(&[CssTransformOp::RotateDeg(90.0)]);
    assert!(approx(rot[0], 0.0) && approx(rot[1], 1.0));
    assert!(approx(rot[2], -1.0) && approx(rot[3], 0.0));
}

#[test]
fn color_spaces_mix_and_serialization_roundtrip() {
    assert_eq!(
        parse_color_base("#ff0000", None),
        Some(Color {
            r: 255,
            g: 0,
            b: 0,
            a: 255
        })
    );
    assert_eq!(
        format_color_css(Color {
            r: 255,
            g: 128,
            b: 0,
            a: 255
        }),
        "rgb(255, 128, 0)"
    );

    let ctx = ColorParseContext::default();
    for spec in [
        "oklch(0.7 0.15 180)",
        "oklab(0.6 -0.1 0.1)",
        "lab(50 20 -30)",
        "lch(50 30 120)",
        "hwb(120 10% 20%)",
        "color-mix(in srgb, red 50%, blue)",
    ] {
        let parsed = parse_color_ext_with_context(spec, ctx)
            .or_else(|| parse_color_with_current(spec, None));
        assert!(parsed.is_some(), "failed to parse {spec}");
    }

    let computed =
        parse_computed_color("color(srgb 0.2 0.4 0.6 / 0.5)", ctx).expect("parse computed color");
    assert_eq!(computed.to_css_string(), "color(srgb 0.2 0.4 0.6 / 0.5)");
}

#[test]
fn calc_expressions_evaluate_and_format() {
    let pct_50 = intern_calc(CalcOp::Linear { px: 0.0, pct: 50.0 });
    let px_20 = intern_calc(CalcOp::Linear { px: 20.0, pct: 0.0 });
    let sum = intern_calc(CalcOp::Add(pct_50, px_20));
    assert!((eval_calc(sum, 200.0) - 120.0).abs() < 1e-4);
    assert!(!format_calc(sum).is_empty());

    let clamped = intern_calc(CalcOp::Clamp {
        low: intern_calc(CalcOp::Linear { px: 10.0, pct: 0.0 }),
        value: sum,
        high: intern_calc(CalcOp::Linear { px: 80.0, pct: 0.0 }),
    });
    assert!((eval_calc(clamped, 200.0) - 80.0).abs() < 1e-4);
    assert!((eval_calc(clamped, 0.0) - 20.0).abs() < 1e-4);
}
