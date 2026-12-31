#![cfg(test)]

use super::*;
use crate::text_shaping::TextDirection;
use crate::types::{Color, Display, Visibility};

const RED: Color = Color {
    r: 255,
    g: 0,
    b: 0,
    a: 255,
};
const BLUE: Color = Color {
    r: 0,
    g: 0,
    b: 255,
    a: 255,
};

#[test]
fn wide_keyword_sets_inherited_flag_and_prevents_fallback_overwrite() {
    let parent = ComputedStyle {
        color: Some(RED),
        visibility: Visibility::Hidden,
        ..ComputedStyle::default()
    };
    let ua = ComputedStyle::default();
    let origins = CascadeOrigins {
        parent: &parent,
        ua: &ua,
        prev_layer: None,
    };
    let mut style = ComputedStyle {
        color: Some(BLUE),
        visibility: Visibility::Visible,
        ..ComputedStyle::default()
    };
    let mut flags = InheritedFlags::default();

    apply_cascaded_declaration_with_origins(
        &mut style, &mut flags, &origins, "color", "initial", "initial",
    );
    apply_cascaded_declaration_with_origins(
        &mut style,
        &mut flags,
        &origins,
        "visibility",
        "inherit",
        "inherit",
    );
    apply_inherited_fallbacks(&mut style, flags, &parent);

    assert_eq!(style.color, None);
    assert_eq!(style.visibility, Visibility::Hidden);
}

#[test]
fn all_shorthand_via_cascade_preserves_direction_and_sets_flags() {
    let parent = ComputedStyle {
        color: Some(RED),
        display: Display::Flex,
        direction: Some(TextDirection::Ltr),
        ..ComputedStyle::default()
    };
    let ua = ComputedStyle::default();
    let origins = CascadeOrigins {
        parent: &parent,
        ua: &ua,
        prev_layer: None,
    };
    let mut style = ComputedStyle {
        color: Some(BLUE),
        display: Display::Grid,
        direction: Some(TextDirection::Rtl),
        ..ComputedStyle::default()
    };
    let mut flags = InheritedFlags::default();

    apply_cascaded_declaration_with_origins(
        &mut style, &mut flags, &origins, "all", "unset", "unset",
    );
    assert!(flags.color_set);
    assert!(!flags.direction_set);
    assert_eq!(style.color, Some(RED));
    assert_eq!(style.display, ComputedStyle::default().display);
    assert_eq!(style.direction, Some(TextDirection::Rtl));
}

#[test]
fn caret_color_records_inherits_and_resets() {
    let ua = ComputedStyle::default();
    let mut parent = ComputedStyle::default();
    let mut pflags = InheritedFlags::default();
    let root_origins = CascadeOrigins {
        parent: &ua,
        ua: &ua,
        prev_layer: None,
    };
    apply_cascaded_declaration_with_origins(
        &mut parent,
        &mut pflags,
        &root_origins,
        "caret-color",
        "lime",
        "lime",
    );
    assert!(pflags.caret_color_set);
    assert_eq!(
        parent
            .computed_colors
            .as_deref()
            .and_then(|m| m.get("caret-color"))
            .map(String::as_str),
        Some("rgb(0, 255, 0)")
    );

    let mut child = ComputedStyle::default();
    let mut cflags = InheritedFlags::default();
    apply_inherited_fallbacks(&mut child, cflags, &parent);
    assert_eq!(
        child
            .computed_colors
            .as_deref()
            .and_then(|m| m.get("caret-color"))
            .map(String::as_str),
        Some("rgb(0, 255, 0)")
    );

    let corigins = CascadeOrigins {
        parent: &parent,
        ua: &ua,
        prev_layer: None,
    };
    apply_cascaded_declaration_with_origins(
        &mut child,
        &mut cflags,
        &corigins,
        "caret-color",
        "initial",
        "initial",
    );
    assert!(cflags.caret_color_set);
    assert_eq!(
        child
            .computed_colors
            .as_deref()
            .and_then(|m| m.get("caret-color")),
        None
    );

    apply_cascaded_declaration_with_origins(
        &mut child,
        &mut cflags,
        &corigins,
        "caret-color",
        "inherit",
        "inherit",
    );
    assert_eq!(
        child
            .computed_colors
            .as_deref()
            .and_then(|m| m.get("caret-color"))
            .map(String::as_str),
        Some("rgb(0, 255, 0)")
    );
}

#[test]
fn text_decor_properties_inherit_and_reset_on_initial() {
    let ua = ComputedStyle::default();
    let mut parent = ComputedStyle::default();
    let mut pflags = InheritedFlags::default();
    let root_origins = CascadeOrigins {
        parent: &ua,
        ua: &ua,
        prev_layer: None,
    };
    for (prop, val) in [
        ("text-emphasis-color", "rgba(42, 53, 64, 0.75)"),
        ("text-emphasis-position", "under left"),
        ("text-emphasis-style", "triangle"),
        ("text-underline-position", "under"),
        ("text-decoration-skip-ink", "none"),
    ] {
        apply_cascaded_declaration_with_origins(
            &mut parent,
            &mut pflags,
            &root_origins,
            prop,
            val,
            val,
        );
    }

    let mut child = ComputedStyle::default();
    let mut cflags = InheritedFlags::default();
    apply_inherited_fallbacks(&mut child, cflags, &parent);
    let cmap = child.computed_colors.as_deref().expect("inherited map");
    assert_eq!(
        cmap.get("text-emphasis-color").map(String::as_str),
        Some("rgba(42, 53, 64, 0.75)")
    );
    assert_eq!(
        cmap.get("text-emphasis-position").map(String::as_str),
        Some("under left")
    );
    assert_eq!(
        cmap.get("text-emphasis-style").map(String::as_str),
        Some("triangle")
    );
    assert_eq!(
        cmap.get("text-underline-position").map(String::as_str),
        Some("under")
    );
    assert_eq!(
        cmap.get("text-decoration-skip-ink").map(String::as_str),
        Some("none")
    );

    let corigins = CascadeOrigins {
        parent: &parent,
        ua: &ua,
        prev_layer: None,
    };
    apply_cascaded_declaration_with_origins(
        &mut child,
        &mut cflags,
        &corigins,
        "text-emphasis-style",
        "initial",
        "initial",
    );
    apply_inherited_fallbacks(&mut child, cflags, &parent);
    assert_eq!(
        child
            .computed_colors
            .as_deref()
            .and_then(|m| m.get("text-emphasis-style"))
            .map(String::as_str),
        Some("none")
    );
}

#[test]
fn text_align_last_inherits_and_perspective_origin_records() {
    let ua = ComputedStyle::default();
    let mut parent = ComputedStyle::default();
    let mut pflags = InheritedFlags::default();
    let origins = CascadeOrigins {
        parent: &ua,
        ua: &ua,
        prev_layer: None,
    };
    apply_cascaded_declaration_with_origins(
        &mut parent,
        &mut pflags,
        &origins,
        "text-align-last",
        "justify",
        "justify",
    );
    apply_cascaded_declaration_with_origins(
        &mut parent,
        &mut pflags,
        &origins,
        "perspective-origin",
        "left 50%",
        "left 50%",
    );
    assert_eq!(
        parent
            .computed_colors
            .as_deref()
            .and_then(|m| m.get("perspective-origin"))
            .map(String::as_str),
        Some("left 50%")
    );
    let mut child = ComputedStyle::default();
    apply_inherited_fallbacks(&mut child, InheritedFlags::default(), &parent);
    assert_eq!(
        child
            .computed_colors
            .as_deref()
            .and_then(|m| m.get("text-align-last"))
            .map(String::as_str),
        Some("justify")
    );
}

#[test]
fn masking_properties_respect_inheritance() {
    let ua = ComputedStyle::default();
    let mut parent = ComputedStyle::default();
    let mut pflags = InheritedFlags::default();
    let origins = CascadeOrigins {
        parent: &ua,
        ua: &ua,
        prev_layer: None,
    };
    for (prop, val) in [
        ("clip-rule", "evenodd"),
        ("mask-clip", "no-clip"),
        ("mask-composite", "exclude"),
        ("mask-mode", "luminance"),
        ("mask-origin", "padding-box"),
        ("mask-position", "10px 20px"),
        ("mask-size", "10px 20px"),
        ("mask-type", "alpha"),
    ] {
        apply_cascaded_declaration_with_origins(&mut parent, &mut pflags, &origins, prop, val, val);
        assert_eq!(
            parent
                .computed_colors
                .as_deref()
                .and_then(|m| m.get(prop))
                .map(String::as_str),
            Some(val),
            "{prop}"
        );
    }
    let mut child = ComputedStyle::default();
    apply_inherited_fallbacks(&mut child, InheritedFlags::default(), &parent);
    assert_eq!(
        child
            .computed_colors
            .as_deref()
            .and_then(|m| m.get("clip-rule"))
            .map(String::as_str),
        Some("evenodd")
    );
    for non_inherited in [
        "mask-clip",
        "mask-composite",
        "mask-mode",
        "mask-origin",
        "mask-position",
        "mask-size",
        "mask-type",
    ] {
        assert_eq!(
            child
                .computed_colors
                .as_deref()
                .and_then(|m| m.get(non_inherited)),
            None,
            "{non_inherited} must not inherit"
        );
    }
}

#[test]
fn font_relative_units_in_font_properties_use_parent_font_size() {
    let ua = ComputedStyle::default();
    let parent = ComputedStyle {
        font_size: 10.0,
        ..ComputedStyle::default()
    };
    let origins = CascadeOrigins {
        parent: &parent,
        ua: &ua,
        prev_layer: None,
    };
    let mut target = ComputedStyle {
        font_size: 100.0,
        ..ComputedStyle::default()
    };
    let mut flags = InheritedFlags::default();
    flags.lengths.font_size = 100.0;

    apply_cascaded_declaration_with_origins(
        &mut target,
        &mut flags,
        &origins,
        "font-feature-settings",
        "\"swsh\" calc(1em / 1px)",
        "\"swsh\" calc(1em / 1px)",
    );
    apply_cascaded_declaration_with_origins(
        &mut target,
        &mut flags,
        &origins,
        "font-variation-settings",
        "\"xhgt\" calc(1em / 1px)",
        "\"xhgt\" calc(1em / 1px)",
    );
    apply_cascaded_declaration_with_origins(
        &mut target,
        &mut flags,
        &origins,
        "font-size-adjust",
        "calc(1em / 1px)",
        "calc(1em / 1px)",
    );
    apply_cascaded_declaration_with_origins(
        &mut target,
        &mut flags,
        &origins,
        "font-style",
        "oblique calc(1em / 1px * 1deg)",
        "oblique calc(1em / 1px * 1deg)",
    );
    apply_cascaded_declaration_with_origins(
        &mut target,
        &mut flags,
        &origins,
        "font-weight",
        "calc(1em / 1px)",
        "calc(1em / 1px)",
    );
    apply_cascaded_declaration_with_origins(
        &mut target,
        &mut flags,
        &origins,
        "font-width",
        "calc(1em / 1px * 1%)",
        "calc(1em / 1px * 1%)",
    );
    apply_cascaded_declaration_with_origins(
        &mut target,
        &mut flags,
        &origins,
        "font-size",
        "calc(1em / 1)",
        "calc(1em / 1)",
    );

    let cmap = target.computed_colors.as_deref().expect("computed_colors");
    assert_eq!(
        cmap.get("font-feature-settings").map(String::as_str),
        Some("\"swsh\" 10")
    );
    assert_eq!(
        cmap.get("font-variation-settings").map(String::as_str),
        Some("\"xhgt\" 10")
    );
    assert_eq!(cmap.get("font-size-adjust").map(String::as_str), Some("10"));
    assert_eq!(
        cmap.get("font-style").map(String::as_str),
        Some("oblique 10deg")
    );
    assert_eq!(cmap.get("font-width").map(String::as_str), Some("10%"));
    assert_eq!(target.font_weight, 10);
    assert_eq!(target.font_size, 10.0);
}

#[test]
fn dominant_baseline_and_text_orientation_record_inherit_and_reset() {
    let ua = ComputedStyle::default();
    let mut parent = ComputedStyle::default();
    let mut pflags = InheritedFlags::default();
    let origins = CascadeOrigins {
        parent: &ua,
        ua: &ua,
        prev_layer: None,
    };
    for (prop, val) in [
        ("dominant-baseline", "central"),
        ("text-orientation", "upright"),
        ("text-orientation", "foo"),
    ] {
        apply_cascaded_declaration_with_origins(&mut parent, &mut pflags, &origins, prop, val, val);
    }
    let pmap = parent.computed_colors.as_deref().expect("parent map");
    assert_eq!(
        pmap.get("dominant-baseline").map(String::as_str),
        Some("central")
    );
    assert_eq!(
        pmap.get("text-orientation").map(String::as_str),
        Some("upright")
    );

    let mut child = ComputedStyle::default();
    apply_inherited_fallbacks(&mut child, InheritedFlags::default(), &parent);
    let cmap = child.computed_colors.as_deref().expect("child map");
    assert_eq!(
        cmap.get("dominant-baseline").map(String::as_str),
        Some("central")
    );
    assert_eq!(
        cmap.get("text-orientation").map(String::as_str),
        Some("upright")
    );

    let corigins = CascadeOrigins {
        parent: &parent,
        ua: &ua,
        prev_layer: None,
    };
    let mut cflags = InheritedFlags::default();
    apply_cascaded_declaration_with_origins(
        &mut child,
        &mut cflags,
        &corigins,
        "text-orientation",
        "initial",
        "initial",
    );
    apply_cascaded_declaration_with_origins(
        &mut child,
        &mut cflags,
        &corigins,
        "dominant-baseline",
        "initial",
        "initial",
    );
    let cmap = child.computed_colors.as_deref().expect("child map");
    assert_eq!(
        cmap.get("text-orientation").map(String::as_str),
        Some("mixed")
    );
    assert_eq!(
        cmap.get("dominant-baseline").map(String::as_str),
        Some("auto")
    );
}

#[test]
fn transform_box_and_css_ui_properties_record_and_inherit() {
    let mut parent = ComputedStyle::default();
    let mut pflags = InheritedFlags::default();
    let ua = ComputedStyle::default();
    let porigins = CascadeOrigins {
        parent: &ua,
        ua: &ua,
        prev_layer: None,
    };
    for (prop, val) in [
        ("transform-box", "fill-box"),
        ("appearance", "auto"),
        ("caret-shape", "bar"),
        ("caret-color", "rgba(42, 53, 64, 0.75)"),
        ("outline-color", "rgba(42, 53, 64, 0.75)"),
        ("resize", "vertical"),
        ("user-select", "none"),
    ] {
        apply_cascaded_declaration_with_origins(
            &mut parent,
            &mut pflags,
            &porigins,
            prop,
            val,
            val,
        );
    }
    let pmap = parent.computed_colors.as_deref().expect("parent map");
    assert_eq!(
        pmap.get("transform-box").map(String::as_str),
        Some("fill-box")
    );
    assert_eq!(pmap.get("appearance").map(String::as_str), Some("auto"));
    assert_eq!(pmap.get("caret-shape").map(String::as_str), Some("bar"));
    assert_eq!(
        pmap.get("caret-color").map(String::as_str),
        Some("rgba(42, 53, 64, 0.75)")
    );
    assert_eq!(
        pmap.get("outline-color").map(String::as_str),
        Some("rgba(42, 53, 64, 0.75)")
    );
    assert_eq!(pmap.get("resize").map(String::as_str), Some("vertical"));
    assert_eq!(pmap.get("user-select").map(String::as_str), Some("none"));

    let mut child = ComputedStyle::default();
    let cflags = InheritedFlags::default();
    apply_inherited_fallbacks(&mut child, cflags, &parent);
    let cmap = child.computed_colors.as_deref().expect("child map");
    assert_eq!(cmap.get("caret-shape").map(String::as_str), Some("bar"));
    assert_eq!(
        cmap.get("caret-color").map(String::as_str),
        Some("rgba(42, 53, 64, 0.75)")
    );
    assert_eq!(cmap.get("transform-box"), None);
    assert_eq!(cmap.get("appearance"), None);
    assert_eq!(cmap.get("outline-color"), None);
    assert_eq!(cmap.get("resize"), None);
    assert_eq!(cmap.get("user-select"), None);
}

#[test]
fn display_initial_unset_and_math_values_compute_to_flow() {
    let parent = ComputedStyle {
        display: Display::Block,
        ..ComputedStyle::default()
    };
    let ua = ComputedStyle {
        display: Display::Block,
        ..ComputedStyle::default()
    };
    let origins = CascadeOrigins {
        parent: &parent,
        ua: &ua,
        prev_layer: None,
    };
    for kw in ["initial", "unset"] {
        let mut s = ComputedStyle::default();
        let mut f = InheritedFlags::default();
        apply_cascaded_declaration_with_origins(&mut s, &mut f, &origins, "display", kw, kw);
        assert_eq!(s.display, Display::Inline, "{kw}");
        assert_eq!(s.display_computed.as_deref(), Some("inline"), "{kw}");
    }
    for (val, exp_disp, exp_str) in [
        ("math", Display::Inline, "inline"),
        ("inline math", Display::Inline, "inline"),
        ("math inline", Display::Inline, "inline"),
        ("block math", Display::Block, "block"),
        ("math block", Display::Block, "block"),
    ] {
        let mut s = ComputedStyle::default();
        let mut f = InheritedFlags::default();
        apply_cascaded_declaration_with_origins(&mut s, &mut f, &origins, "display", val, val);
        assert_eq!(s.display, exp_disp, "{val}");
        assert_eq!(s.display_computed.as_deref(), Some(exp_str), "{val}");
    }
}

#[test]
fn border_color_inherit_and_column_rule_system_color_preserve_scheme() {
    let ua = ComputedStyle::default();
    let mut parent = ComputedStyle::default();
    let mut pflags = InheritedFlags::default();
    let porigins = CascadeOrigins {
        parent: &ua,
        ua: &ua,
        prev_layer: None,
    };
    apply_cascaded_declaration_with_origins(
        &mut parent,
        &mut pflags,
        &porigins,
        "color-scheme",
        "light",
        "light",
    );
    apply_cascaded_declaration_with_origins(
        &mut parent,
        &mut pflags,
        &porigins,
        "border-color",
        "menu",
        "menu",
    );
    let mut child = ComputedStyle::default();
    let mut cflags = InheritedFlags::default();
    let corigins = CascadeOrigins {
        parent: &parent,
        ua: &ua,
        prev_layer: None,
    };
    apply_cascaded_declaration_with_origins(
        &mut child,
        &mut cflags,
        &corigins,
        "color-scheme",
        "dark",
        "dark",
    );
    apply_cascaded_declaration_with_origins(
        &mut child,
        &mut cflags,
        &corigins,
        "border-color",
        "inherit",
        "inherit",
    );
    apply_cascaded_declaration_with_origins(
        &mut child,
        &mut cflags,
        &corigins,
        "column-rule-color",
        "menu",
        "menu",
    );
    let cmap = child.computed_colors.as_deref().expect("child map");
    for prop in [
        "border-top-color",
        "border-right-color",
        "border-bottom-color",
        "border-left-color",
    ] {
        assert_eq!(
            cmap.get(prop).map(String::as_str),
            Some("rgb(255, 255, 255)"),
            "{prop}"
        );
    }
    assert_eq!(
        cmap.get("column-rule-color").map(String::as_str),
        Some("rgb(43, 43, 43)")
    );
}

#[test]
fn gap_declaration_preserves_percentage_calc_and_resets() {
    let ua = ComputedStyle::default();
    let mut s = ComputedStyle::default();
    let mut f = InheritedFlags::default();
    let origins = CascadeOrigins {
        parent: &ua,
        ua: &ua,
        prev_layer: None,
    };
    apply_cascaded_declaration_with_origins(&mut s, &mut f, &origins, "row-gap", "15%", "15%");
    apply_cascaded_declaration_with_origins(
        &mut s,
        &mut f,
        &origins,
        "column-gap",
        "calc(5px + 10%)",
        "calc(5px + 10%)",
    );
    assert!(!s.row_gap_is_normal);
    assert!(!s.column_gap_is_normal);
    let cmap = s.computed_colors.as_deref().expect("gap computed_colors");
    assert_eq!(cmap.get("row-gap").map(String::as_str), Some("15%"));
    assert_eq!(
        cmap.get("column-gap").map(String::as_str),
        Some("calc(10% + 5px)")
    );
    // Invalid negative percentage leaves previous value intact.
    apply_cascaded_declaration_with_origins(&mut s, &mut f, &origins, "row-gap", "-10%", "-10%");
    assert_eq!(
        s.computed_colors
            .as_deref()
            .and_then(|m| m.get("row-gap"))
            .map(String::as_str),
        Some("15%")
    );
    // Pixel override and normal clear the computed_colors entry.
    apply_cascaded_declaration_with_origins(&mut s, &mut f, &origins, "row-gap", "12px", "12px");
    assert_eq!(s.row_gap, 12.0);
    assert_eq!(
        s.computed_colors.as_deref().and_then(|m| m.get("row-gap")),
        None
    );
    apply_cascaded_declaration_with_origins(
        &mut s,
        &mut f,
        &origins,
        "column-gap",
        "normal",
        "normal",
    );
    assert!(s.column_gap_is_normal);
    assert_eq!(
        s.computed_colors
            .as_deref()
            .and_then(|m| m.get("column-gap")),
        None
    );
    // Inherit and initial copy/clear percentage gaps.
    apply_cascaded_declaration_with_origins(&mut s, &mut f, &origins, "row-gap", "10%", "10%");
    let mut child = ComputedStyle::default();
    let mut cflags = InheritedFlags::default();
    let corigins = CascadeOrigins {
        parent: &s,
        ua: &ua,
        prev_layer: None,
    };
    apply_cascaded_declaration_with_origins(
        &mut child,
        &mut cflags,
        &corigins,
        "row-gap",
        "inherit",
        "inherit",
    );
    assert!(!child.row_gap_is_normal);
    assert_eq!(
        child
            .computed_colors
            .as_deref()
            .and_then(|m| m.get("row-gap"))
            .map(String::as_str),
        Some("10%")
    );
    apply_cascaded_declaration_with_origins(
        &mut child,
        &mut cflags,
        &corigins,
        "row-gap",
        "initial",
        "initial",
    );
    assert!(child.row_gap_is_normal);
    assert_eq!(
        child
            .computed_colors
            .as_deref()
            .and_then(|m| m.get("row-gap")),
        None
    );
}

#[test]
fn contains_cq_unit_and_decl_flags() {
    assert!(super::contains_cq_unit("10cqw"));
    assert!(super::contains_cq_unit("calc(5CQH + 1px)"));
    assert!(super::contains_cq_unit("2cqi"));
    assert!(super::contains_cq_unit("3cqb"));
    assert!(super::contains_cq_unit("4cqmin"));
    assert!(super::contains_cq_unit("5CQMAX"));
    assert!(!super::contains_cq_unit("10px"));
    assert!(!super::contains_cq_unit("cq"));
    assert!(!super::contains_cq_unit("cqx"));

    let cq_decl = super::build_declaration(
        Arc::from("filter"),
        Arc::from("blur(2cqw)"),
        Arc::from("blur(2cqw)"),
        false,
        false,
    );
    assert!(cq_decl.flags.has(super::DeclFlags::HAS_CQ_UNIT));
    assert!(!cq_decl.flags.has(super::DeclFlags::IS_REVERT_LAYER));

    let rev_decl = super::build_declaration(
        Arc::from("color"),
        Arc::from("revert-layer"),
        Arc::from("revert-layer"),
        false,
        false,
    );
    assert!(rev_decl.flags.has(super::DeclFlags::IS_REVERT_LAYER));
    assert!(!rev_decl.flags.has(super::DeclFlags::HAS_CQ_UNIT));

    let plain_decl = super::build_declaration(
        Arc::from("color"),
        Arc::from("red"),
        Arc::from("red"),
        false,
        false,
    );
    assert!(!plain_decl.flags.has(super::DeclFlags::HAS_CQ_UNIT));
    assert!(!plain_decl.flags.has(super::DeclFlags::IS_REVERT_LAYER));
}

#[test]
fn revert_in_var_fallback_restores_ua_for_shorthand_and_longhand() {
    let parent = ComputedStyle::default();
    let ua = ComputedStyle {
        display: Display::Block,
        display_computed: Some("block".into()),
        margin: crate::types::BoxEdges {
            top: 8.0,
            right: 8.0,
            bottom: 8.0,
            left: 8.0,
        },
        ..ComputedStyle::default()
    };
    let origins = CascadeOrigins {
        parent: &parent,
        ua: &ua,
        prev_layer: None,
    };
    let mut style = ComputedStyle {
        display: Display::Grid,
        display_computed: Some("grid".into()),
        margin: crate::types::BoxEdges {
            top: -1.0,
            right: -1.0,
            bottom: -1.0,
            left: -1.0,
        },
        ..ComputedStyle::default()
    };
    let mut flags = InheritedFlags::default();

    let margin_decl = build_declaration(
        Arc::from("margin"),
        Arc::from("var(--unknown, revert)"),
        Arc::from("var(--unknown, revert)"),
        false,
        true,
    );
    apply_with_vars(&mut style, &mut flags, &origins, &margin_decl, None, None);
    assert_eq!(style.margin.top, 8.0);
    assert_eq!(style.margin.right, 8.0);
    assert_eq!(style.margin.bottom, 8.0);
    assert_eq!(style.margin.left, 8.0);

    let display_decl = build_declaration(
        Arc::from("display"),
        Arc::from("var(--unknown, revert)"),
        Arc::from("var(--unknown, revert)"),
        false,
        true,
    );
    apply_with_vars(&mut style, &mut flags, &origins, &display_decl, None, None);
    assert_eq!(style.display, Display::Block);
    assert_eq!(style.display_computed.as_deref(), Some("block"));
}

#[test]
fn baseline_source_persists_valid_values_and_is_non_inherited() {
    use super::super::types::BaselineSource;
    let ua = ComputedStyle::default();
    let mut parent = ComputedStyle::default();
    let mut pflags = InheritedFlags::default();
    let origins = CascadeOrigins {
        parent: &ua,
        ua: &ua,
        prev_layer: None,
    };
    assert_eq!(parent.baseline_source(), BaselineSource::Auto);
    apply_cascaded_declaration_with_origins(
        &mut parent,
        &mut pflags,
        &origins,
        "baseline-source",
        "first",
        "first",
    );
    assert_eq!(parent.baseline_source(), BaselineSource::First);
    apply_cascaded_declaration_with_origins(
        &mut parent,
        &mut pflags,
        &origins,
        "baseline-source",
        "bogus",
        "bogus",
    );
    assert_eq!(parent.baseline_source(), BaselineSource::First);
    apply_cascaded_declaration_with_origins(
        &mut parent,
        &mut pflags,
        &origins,
        "baseline-source",
        "last",
        "last",
    );
    assert_eq!(parent.baseline_source(), BaselineSource::Last);

    let mut child = ComputedStyle::default();
    apply_inherited_fallbacks(&mut child, InheritedFlags::default(), &parent);
    assert_eq!(child.baseline_source(), BaselineSource::Auto);

    let corigins = CascadeOrigins {
        parent: &parent,
        ua: &ua,
        prev_layer: None,
    };
    let mut cflags = InheritedFlags::default();
    apply_cascaded_declaration_with_origins(
        &mut child,
        &mut cflags,
        &corigins,
        "baseline-source",
        "inherit",
        "inherit",
    );
    assert_eq!(child.baseline_source(), BaselineSource::Last);
    apply_cascaded_declaration_with_origins(
        &mut child,
        &mut cflags,
        &corigins,
        "baseline-source",
        "unset",
        "unset",
    );
    assert_eq!(child.baseline_source(), BaselineSource::Auto);
}
