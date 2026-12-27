//! Logical-property mirroring and background serialization helpers for `getComputedStyle`.

use std::collections::HashMap;

use crate::css::{
    ComputedStyle, format_background_box, format_background_position, format_background_repeat,
    format_background_size, format_single_background_image_with_scheme,
};

use super::computed_style_ext::format_length;

pub(super) fn populate_logical_properties(
    s: &ComputedStyle,
    props: &mut HashMap<String, String>,
    ordered_keys: &mut Vec<String>,
) {
    let vertical = s.writing_mode.is_vertical();
    let rtl = s.direction == Some(crate::text_shaping::TextDirection::Rtl);
    let bs = match (vertical, s.writing_mode.is_block_rtl()) {
        (true, true) => 1usize,
        (true, false) => 3usize,
        (false, _) => 0usize,
    };
    let is = match (vertical, s.writing_mode.is_inline_reversed() ^ rtl) {
        (true, true) => 2usize,
        (true, false) => 0usize,
        (false, true) => 1usize,
        (false, false) => 3usize,
    };
    let (be, ie) = ((bs + 2) % 4, (is + 2) % 4);
    for (l, h, v) in [
        ("inline-size", "width", "height"),
        ("block-size", "height", "width"),
        ("min-inline-size", "min-width", "min-height"),
        ("min-block-size", "min-height", "min-width"),
        ("max-inline-size", "max-width", "max-height"),
        ("max-block-size", "max-height", "max-width"),
        ("overflow-inline", "overflow-x", "overflow-y"),
        ("overflow-block", "overflow-y", "overflow-x"),
    ] {
        copy_style_prop(props, ordered_keys, l, if vertical { v } else { h });
    }
    const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];
    for (suf, idx) in [
        ("block-start", bs),
        ("block-end", be),
        ("inline-start", is),
        ("inline-end", ie),
    ] {
        let side = SIDES[idx];
        copy_style_prop(props, ordered_keys, &format!("inset-{suf}"), side);
        copy_style_prop(
            props,
            ordered_keys,
            &format!("margin-{suf}"),
            &format!("margin-{side}"),
        );
        copy_style_prop(
            props,
            ordered_keys,
            &format!("padding-{suf}"),
            &format!("padding-{side}"),
        );
        for tail in ["width", "style", "color"] {
            copy_style_prop(
                props,
                ordered_keys,
                &format!("border-{suf}-{tail}"),
                &format!("border-{side}-{tail}"),
            );
        }
    }
    let corner = |b: usize, i: usize| -> &'static str {
        match if b == 0 || b == 2 { (b, i) } else { (i, b) } {
            (0, 3) => "border-top-left-radius",
            (0, 1) => "border-top-right-radius",
            (2, 3) => "border-bottom-left-radius",
            _ => "border-bottom-right-radius",
        }
    };
    for (l, b, i) in [
        ("border-start-start-radius", bs, is),
        ("border-start-end-radius", bs, ie),
        ("border-end-start-radius", be, is),
        ("border-end-end-radius", be, ie),
    ] {
        copy_style_prop(props, ordered_keys, l, corner(b, i));
    }
    populate_logical_shorthands(props, ordered_keys);
}

fn copy_style_prop(
    props: &mut HashMap<String, String>,
    keys: &mut Vec<String>,
    logical: &str,
    physical: &str,
) {
    if let Some(v) = props.get(physical).cloned() {
        if !props.contains_key(logical) {
            keys.push(logical.to_owned());
        }
        props.insert(logical.to_owned(), v);
    }
}

fn populate_logical_shorthands(
    props: &mut HashMap<String, String>,
    ordered_keys: &mut Vec<String>,
) {
    for (sh, a, b) in [
        ("inset-block", "inset-block-start", "inset-block-end"),
        ("inset-inline", "inset-inline-start", "inset-inline-end"),
        ("margin-block", "margin-block-start", "margin-block-end"),
        ("margin-inline", "margin-inline-start", "margin-inline-end"),
        ("padding-block", "padding-block-start", "padding-block-end"),
        (
            "padding-inline",
            "padding-inline-start",
            "padding-inline-end",
        ),
        (
            "border-block-width",
            "border-block-start-width",
            "border-block-end-width",
        ),
        (
            "border-inline-width",
            "border-inline-start-width",
            "border-inline-end-width",
        ),
        (
            "border-block-style",
            "border-block-start-style",
            "border-block-end-style",
        ),
        (
            "border-inline-style",
            "border-inline-start-style",
            "border-inline-end-style",
        ),
        (
            "border-block-color",
            "border-block-start-color",
            "border-block-end-color",
        ),
        (
            "border-inline-color",
            "border-inline-start-color",
            "border-inline-end-color",
        ),
    ] {
        if let (Some(va), Some(vb)) = (props.get(a), props.get(b)) {
            let val = if va == vb {
                va.clone()
            } else {
                format!("{va} {vb}")
            };
            if !props.contains_key(sh) {
                ordered_keys.push(sh.to_owned());
            }
            props.insert(sh.to_owned(), val);
        }
    }
}

pub(super) fn is_dark_color_scheme(s: &ComputedStyle) -> bool {
    s.computed_colors
        .as_deref()
        .and_then(|m| m.get("color-scheme"))
        .is_some_and(|v| {
            let toks: Vec<&str> = v.split_ascii_whitespace().collect();
            toks.iter().any(|t| t.eq_ignore_ascii_case("dark"))
                && !toks.iter().any(|t| t.eq_ignore_ascii_case("light"))
        })
}

fn background_layer_defaults(
    s: &ComputedStyle,
    is_dark: bool,
) -> (
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
) {
    if s.background_layers.is_empty() {
        return (
            "none".to_owned(),
            "auto".to_owned(),
            "0% 0%".to_owned(),
            "0%".to_owned(),
            "0%".to_owned(),
            "repeat".to_owned(),
            "padding-box".to_owned(),
            "border-box".to_owned(),
        );
    }
    let sizes: Vec<_> = s.background_layers.iter().map(|l| l.size).collect();
    let positions: Vec<_> = s.background_layers.iter().map(|l| l.position).collect();
    let repeats: Vec<_> = s.background_layers.iter().map(|l| l.repeat).collect();
    let origins: Vec<_> = s.background_layers.iter().map(|l| l.origin).collect();
    let clips: Vec<_> = s.background_layers.iter().map(|l| l.clip).collect();
    let images_fmt = s
        .background_layers
        .iter()
        .map(|l| format_single_background_image_with_scheme(&l.image, is_dark))
        .collect::<Vec<_>>()
        .join(", ");
    let pos_x = positions
        .iter()
        .map(|p| format_length(p.x))
        .collect::<Vec<_>>()
        .join(", ");
    let pos_y = positions
        .iter()
        .map(|p| format_length(p.y))
        .collect::<Vec<_>>()
        .join(", ");
    (
        images_fmt,
        format_background_size(&sizes),
        format_background_position(&positions),
        pos_x,
        pos_y,
        format_background_repeat(&repeats),
        format_background_box(&origins),
        format_background_box(&clips),
    )
}

pub(super) fn lookup_wave1_background_props(
    s: &ComputedStyle,
    is_dark: bool,
    push: &mut impl FnMut(&str, String),
) {
    let lh = s.background_longhands.as_deref();
    let empty = s.background_layers.is_empty();
    let (images_fmt, def_size, def_pos, def_px, def_py, def_rep, def_orig, def_clip) =
        background_layer_defaults(s, is_dark);
    let pick_lh = |val: Option<&String>, def: &str, check: bool| -> String {
        let Some(v) = val else { return def.to_owned() };
        if empty || !check {
            return v.clone();
        }
        let lh_it: Vec<&str> = v.split(',').map(str::trim).collect();
        let ly_it: Vec<&str> = def.split(',').map(str::trim).collect();
        if !lh_it.is_empty()
            && !ly_it.is_empty()
            && ly_it
                .iter()
                .enumerate()
                .all(|(i, x)| *x == lh_it[i % lh_it.len()])
        {
            v.clone()
        } else {
            def.to_owned()
        }
    };
    let (pos_x, pos_y) = (
        pick_lh(lh.and_then(|l| l.position_x.as_ref()), &def_px, true),
        pick_lh(lh.and_then(|l| l.position_y.as_ref()), &def_py, true),
    );
    let pos = match lh.and_then(|l| l.position.as_ref()) {
        Some(v) => pick_lh(Some(v), &def_pos, true),
        None => {
            let (xs, ys): (Vec<&str>, Vec<&str>) = (
                pos_x.split(',').map(str::trim).collect(),
                pos_y.split(',').map(str::trim).collect(),
            );
            if xs.is_empty() || ys.is_empty() {
                def_pos
            } else {
                (0..xs.len().max(ys.len()))
                    .map(|i| format!("{} {}", xs[i % xs.len()], ys[i % ys.len()]))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        }
    };
    let clip_lh = lh.and_then(|l| l.clip.as_ref());
    let clip_check = clip_lh.is_some_and(|c| !c.contains("border-area") && !c.contains("text"));
    push("background-image", images_fmt);
    push(
        "background-attachment",
        lh.and_then(|l| l.attachment.clone())
            .unwrap_or_else(|| "scroll".to_owned()),
    );
    push(
        "background-size",
        pick_lh(lh.and_then(|l| l.size.as_ref()), &def_size, true),
    );
    push("background-position", pos);
    push("background-position-x", pos_x);
    push("background-position-y", pos_y);
    push(
        "background-repeat",
        pick_lh(lh.and_then(|l| l.repeat.as_ref()), &def_rep, true),
    );
    push(
        "background-origin",
        pick_lh(lh.and_then(|l| l.origin.as_ref()), &def_orig, true),
    );
    push("background-clip", pick_lh(clip_lh, &def_clip, clip_check));
}

pub(super) fn resolve_perspective_origin_computed(
    props: &mut HashMap<String, String>,
    ordered_keys: &mut Vec<String>,
    box_w: f64,
    box_h: f64,
) {
    use std::borrow::Cow;

    use crate::css::Length as L;

    let raw = props
        .get("perspective-origin")
        .map_or("50% 50%", String::as_str);
    let cleaned = if raw.contains("/**/") {
        Cow::Owned(raw.replace("/**/", " "))
    } else {
        Cow::Borrowed(raw)
    };
    let Some(pos) = crate::css::parse_object_position(&cleaned) else {
        return;
    };
    let axis = |len: L, sz: f64| match len {
        L::Px(px) => px,
        L::Percent(pct) => (sz * f64::from(pct) / 100.0) as f32,
        L::Calc { px, pct } => (f64::from(px) + sz * f64::from(pct) / 100.0) as f32,
        _ => 0.0,
    };
    let fmt = super::computed_style_ext::format_px;
    if !props.contains_key("perspective-origin") {
        ordered_keys.push("perspective-origin".to_owned());
    }
    props.insert(
        "perspective-origin".to_owned(),
        format!("{} {}", fmt(axis(pos.x, box_w)), fmt(axis(pos.y, box_h))),
    );
}
