//! Layout-dependent `getComputedStyle` resolution (auto dimensions, grid tracks, and insets).

use ecmar::Vm;

use crate::css::{ComputedStyle, Display, GridTrack, GridTrackBound, Length, MediaEnv, Position};
use crate::dom::{NO_NODE, SlabDom};
use crate::js::ecmar_rt::get_vm_data;
use crate::js::element::ElementHandle;
use crate::js::iframe::read_doc_dom;
use crate::layout::{LayoutTree, Rect};

use super::computed_style::{ComputedStyleCache, ComputedStyleData};
use super::computed_style_ext::format_px;

type CbInfo = (bool, Rect, Option<(u32, Rect, f32)>);

fn has_calc_size_prop(style: &ComputedStyle, key: &str) -> bool {
    style
        .computed_colors
        .as_deref()
        .and_then(|m| m.get(key))
        .is_some_and(|v| {
            v.get(..10)
                .is_some_and(|p| p.eq_ignore_ascii_case("calc-size("))
        })
}

fn extract_cb_info(
    dom: &crate::dom::SlabDom,
    tree: &crate::layout::LayoutTree,
    slot: u32,
    style: &ComputedStyle,
    b: &crate::layout::LayoutBox,
) -> Option<CbInfo> {
    (style.position != Position::Static).then(|| {
        let is_rel_or_sticky = matches!(style.position, Position::Relative | Position::Sticky);
        let cb_slot = if style.position == Position::Fixed {
            None
        } else if is_rel_or_sticky {
            dom.get(slot).map(|n| n.parent).filter(|&p| p != NO_NODE)
        } else {
            b.offset_parent_slot
        };
        let cb_rect = cb_slot.and_then(|sid| {
            let cb_box = tree.get(sid)?;
            Some((sid, cb_box.bounds, cb_box.border_width))
        });
        (is_rel_or_sticky, b.bounds, cb_rect)
    })
}

struct ResolvedLayout {
    width: Option<String>,
    height: Option<String>,
    grid_tpl: Option<(Option<String>, Option<String>)>,
    cb_info: Option<CbInfo>,
    auto_margin_pair: Option<(u32, Rect, Rect)>,
}

fn has_clamped_axis(min_len: Length, max_len: Length) -> bool {
    min_len != Length::Auto || max_len != Length::Auto
}

fn extract_auto_margin_pair(
    dom: &SlabDom,
    tree: &LayoutTree,
    slot: u32,
    style: &ComputedStyle,
    b: &crate::layout::LayoutBox,
) -> Option<(u32, Rect, Rect)> {
    if (!style.margin_auto.left && !style.margin_auto.right)
        || matches!(style.position, Position::Absolute | Position::Fixed)
    {
        return None;
    }
    let psid = dom.get(slot).map(|n| n.parent).filter(|&p| p != NO_NODE)?;
    Some((psid, b.bounds, tree.get(psid)?.bounds))
}

fn resolve_axis_css(
    slot: u32,
    style: &ComputedStyle,
    tree: &LayoutTree,
    horizontal: bool,
    used_px: f32,
) -> Option<String> {
    let (key, len, min_len, max_len) = if horizontal {
        ("width", style.width, style.min_width, style.max_width)
    } else {
        ("height", style.height, style.min_height, style.max_height)
    };
    if has_calc_size_prop(style, key) {
        Some(format_px(
            tree.calc_size_px(slot, horizontal).unwrap_or(used_px),
        ))
    } else {
        (matches!(
            len,
            Length::Auto | Length::MinContent | Length::MaxContent | Length::FitContent(_)
        ) || has_clamped_axis(min_len, max_len))
        .then(|| format_px(used_px))
    }
}

pub(super) fn resolve_layout_values(
    vm: &mut Vm,
    handle: &ElementHandle,
    style: &ComputedStyle,
    env: &MediaEnv,
    data: &mut ComputedStyleData,
) {
    let raw_layout =
        crate::js::doc_layout_cache::compute_doc_layout(vm, handle.doc_id, |dom, tree| {
            let b = tree.get(handle.slot)?;
            let [bt, br, bb, bl] = style.border_sides.used_widths();
            let pad_x = style.padding.left.max(0.0) + style.padding.right.max(0.0);
            let pad_y = style.padding.top.max(0.0) + style.padding.bottom.max(0.0);
            let content_w = (b.bounds.width - pad_x - bl - br).max(0.0);
            let content_h = (b.bounds.height - pad_y - bt - bb).max(0.0);
            let used_w = if style.border_box_sizing {
                b.bounds.width
            } else {
                content_w
            };
            let used_h = if style.border_box_sizing {
                b.bounds.height
            } else {
                content_h
            };
            let width = resolve_axis_css(handle.slot, style, tree, true, used_w);
            let height = resolve_axis_css(handle.slot, style, tree, false, used_h);
            let grid_tpl = (style.display == Display::Grid).then(|| {
                let inline = dom
                    .get(handle.slot)
                    .and_then(|n| n.attr("style"))
                    .unwrap_or("");
                let (col_max, row_max) = grid_child_max_sizes(dom, tree, handle.slot);
                let cols = resolve_grid_template_css(
                    inline,
                    "grid-template-columns",
                    style.grid_template_columns(),
                    content_w,
                    col_max,
                    style,
                    env,
                );
                let rows = resolve_grid_template_css(
                    inline,
                    "grid-template-rows",
                    style.grid_template_rows(),
                    content_h,
                    row_max,
                    style,
                    env,
                );
                (cols, rows)
            });
            let cb_info = extract_cb_info(dom, tree, handle.slot, style, b);
            let auto_margin_pair = extract_auto_margin_pair(dom, tree, handle.slot, style, b);
            Some(ResolvedLayout {
                width,
                height,
                grid_tpl,
                cb_info,
                auto_margin_pair,
            })
        });
    let Ok(Some(resolved)) = raw_layout else {
        return;
    };
    let vertical = style.writing_mode.is_vertical();
    if let Some(w) = resolved.width {
        let logical = if vertical {
            "block-size"
        } else {
            "inline-size"
        };
        data.props.insert("width".to_owned(), w.clone());
        data.props.insert(logical.to_owned(), w);
    }
    if let Some(h) = resolved.height {
        let logical = if vertical {
            "inline-size"
        } else {
            "block-size"
        };
        data.props.insert("height".to_owned(), h.clone());
        data.props.insert(logical.to_owned(), h);
    }
    if let Some((cols, rows)) = resolved.grid_tpl {
        if let Some(c) = cols {
            data.props.insert("grid-template-columns".to_owned(), c);
        }
        if let Some(r) = rows {
            data.props.insert("grid-template-rows".to_owned(), r);
        }
    }
    if let Some(cb) = resolved.cb_info {
        apply_inset_values(vm, handle.doc_id, style, env, cb, data);
    }
    if let Some(pair) = resolved.auto_margin_pair {
        apply_auto_margin_values(vm, handle.doc_id, style, pair, data);
    }
    apply_percent_padding_values(vm, handle, style, env, data);
}

fn apply_auto_margin_values(
    vm: &mut Vm,
    doc_id: Option<u32>,
    style: &ComputedStyle,
    (psid, box_bounds, parent_bounds): (u32, Rect, Rect),
    data: &mut ComputedStyleData,
) {
    let parent_insets = read_doc_dom(vm, doc_id, |state| {
        let cache = get_vm_data::<ComputedStyleCache>(vm)?;
        if !cache.valid || cache.key.doc_id != doc_id {
            return None;
        }
        let (ps, _) = cache.compiled.resolve_element_with_custom_props(
            &state.dom,
            psid,
            &state.dom.interaction_state(),
        )?;
        let [_, pr, _, pl] = ps.border_sides.used_widths();
        Some((
            pl.max(0.0) + ps.padding.left.max(0.0),
            pr.max(0.0) + ps.padding.right.max(0.0),
        ))
    })
    .ok()
    .flatten();
    let (pad_border_l, pad_border_r) = parent_insets.unwrap_or((0.0, 0.0));
    let cb_left = parent_bounds.x + pad_border_l;
    let cb_right = parent_bounds.x + parent_bounds.width - pad_border_r;
    if style.margin_auto.left {
        let used_ml = (box_bounds.x - cb_left).max(0.0);
        data.props
            .insert("margin-left".to_owned(), format_px(used_ml));
    }
    if style.margin_auto.right {
        let used_mr = (cb_right - (box_bounds.x + box_bounds.width)).max(0.0);
        data.props
            .insert("margin-right".to_owned(), format_px(used_mr));
    }
}

fn apply_percent_padding_values(
    vm: &mut Vm,
    handle: &ElementHandle,
    style: &ComputedStyle,
    env: &MediaEnv,
    data: &mut ComputedStyleData,
) {
    let needs_pct = style.padding_lengths.iter().any(|l| {
        matches!(l, Length::Percent(_)) || matches!(l, Length::Calc { pct, .. } if *pct != 0.0)
    });
    if !needs_pct {
        return;
    }
    let cb_w = resolve_padding_cb_width(vm, handle, style, env);
    let keys = [
        "padding-top",
        "padding-right",
        "padding-bottom",
        "padding-left",
    ];
    let mut resolved = [String::new(), String::new(), String::new(), String::new()];
    for (i, len) in style.padding_lengths.iter().copied().enumerate() {
        let px = match len {
            Length::Percent(p) => (p / 100.0 * cb_w).max(0.0),
            Length::Calc { px, pct } => (px + pct / 100.0 * cb_w).max(0.0),
            Length::Px(p) => p.max(0.0),
            other => other
                .resolve_viewport_px(env.viewport_width, env.viewport_height)
                .unwrap_or(0.0)
                .max(0.0),
        };
        let s = format_px(px);
        data.props.insert(keys[i].to_owned(), s.clone());
        resolved[i] = s;
    }
    data.props.insert(
        "padding".to_owned(),
        super::style_canon::format_four_sides_shortest(
            &resolved[0],
            &resolved[1],
            &resolved[2],
            &resolved[3],
        ),
    );
    let vert = style.writing_mode.is_vertical();
    let rtl = style.direction == Some(crate::text_shaping::TextDirection::Rtl);
    let bs = match (vert, style.writing_mode.is_block_rtl()) {
        (true, true) => 1,
        (true, false) => 3,
        (false, _) => 0,
    };
    let is = match (vert, style.writing_mode.is_inline_reversed() ^ rtl) {
        (true, true) => 2,
        (true, false) => 0,
        (false, true) => 1,
        (false, false) => 3,
    };
    let (be, ie) = ((bs + 2) % 4, (is + 2) % 4);
    for (k, i) in [
        ("padding-block-start", bs),
        ("padding-block-end", be),
        ("padding-inline-start", is),
        ("padding-inline-end", ie),
    ] {
        data.props.insert(k.to_owned(), resolved[i].clone());
    }
    let pair = |a: usize, b: usize| {
        if resolved[a] == resolved[b] {
            resolved[a].clone()
        } else {
            format!("{} {}", resolved[a], resolved[b])
        }
    };
    data.props.insert("padding-block".to_owned(), pair(bs, be));
    data.props.insert("padding-inline".to_owned(), pair(is, ie));
}

fn is_abs_containing_block(s: &ComputedStyle) -> bool {
    if s.position != Position::Static || s.has_transform {
        return true;
    }
    s.computed_colors
        .as_deref()
        .and_then(|m| m.get("will-change"))
        .is_some_and(|wc| {
            wc.split(',')
                .map(str::trim)
                .any(|tok| matches!(tok, "transform" | "filter" | "perspective"))
        })
}

fn resolve_padding_cb_width(
    vm: &mut Vm,
    handle: &ElementHandle,
    style: &ComputedStyle,
    env: &MediaEnv,
) -> f32 {
    if style.position == Position::Fixed {
        return env.viewport_width;
    }
    let cb_slot = read_doc_dom(vm, handle.doc_id, |state| {
        let cache = get_vm_data::<ComputedStyleCache>(vm)?;
        if !cache.valid || cache.key.doc_id != handle.doc_id {
            return None;
        }
        let mut cur = state.dom.get(handle.slot)?.parent;
        if style.position == Position::Absolute {
            while cur != NO_NODE {
                let (anc_style, _) = cache.compiled.resolve_element_with_custom_props(
                    &state.dom,
                    cur,
                    &state.dom.interaction_state(),
                )?;
                if is_abs_containing_block(&anc_style) {
                    return Some((cur, anc_style));
                }
                cur = state.dom.get(cur)?.parent;
            }
            return None;
        }
        if cur != NO_NODE {
            let (anc_style, _) = cache.compiled.resolve_element_with_custom_props(
                &state.dom,
                cur,
                &state.dom.interaction_state(),
            )?;
            return Some((cur, anc_style));
        }
        None
    })
    .ok()
    .flatten();
    let Some((sid, cb_style)) = cb_slot else {
        return env.viewport_width;
    };
    let width_from_layout =
        crate::js::doc_layout_cache::compute_doc_layout(vm, handle.doc_id, |_dom, tree| {
            let cb_box = tree.get(sid)?;
            let [_, br, _, bl] = cb_style.border_sides.used_widths();
            let px = cb_style.padding.left.max(0.0) + cb_style.padding.right.max(0.0);
            Some((cb_box.bounds.width - px - bl - br).max(0.0))
        });
    width_from_layout
        .ok()
        .flatten()
        .unwrap_or(env.viewport_width)
}

fn apply_inset_values(
    vm: &mut Vm,
    doc_id: Option<u32>,
    style: &ComputedStyle,
    env: &MediaEnv,
    (is_rel_or_sticky, b_bounds, cb_rect): CbInfo,
    data: &mut ComputedStyleData,
) {
    let cb_metrics =
        cb_rect.map(|(sid, _, fallback)| lookup_slot_cb_metrics(vm, doc_id, sid, fallback));
    let (cb_x, cb_y, cb_w, cb_h, flip_x, flip_y) = match (cb_rect, cb_metrics) {
        (Some((_, rect, _)), Some(([ct, cr, cb_b, cl], fx, fy))) => (
            rect.x + cl,
            rect.y + ct,
            (rect.width - cl - cr).max(0.0),
            (rect.height - ct - cb_b).max(0.0),
            fx,
            fy,
        ),
        _ => (
            0.0,
            0.0,
            env.viewport_width,
            env.viewport_height,
            false,
            false,
        ),
    };
    let [top, right, bottom, left] = if is_rel_or_sticky {
        let (t, bt) = resolve_relative_inset_pair(style.top, style.bottom, cb_h, env);
        let (l, r) = resolve_relative_inset_pair(style.left, style.right, cb_w, env);
        [t, r, bt, l]
    } else {
        let raw_top = b_bounds.y - cb_y;
        let raw_bottom = (cb_y + cb_h) - (b_bounds.y + b_bounds.height);
        let raw_left = b_bounds.x - cb_x;
        let raw_right = (cb_x + cb_w) - (b_bounds.x + b_bounds.width);
        let both_y_auto = style.top == Length::Auto && style.bottom == Length::Auto;
        let both_x_auto = style.left == Length::Auto && style.right == Length::Auto;
        let (auto_top, auto_bottom) = if both_y_auto && flip_y {
            (raw_bottom, raw_top)
        } else {
            (raw_top, raw_bottom)
        };
        let (auto_left, auto_right) = if both_x_auto && flip_x {
            (raw_right, raw_left)
        } else {
            (raw_left, raw_right)
        };
        [
            resolve_inset_side(style.top, cb_h, auto_top, env),
            resolve_inset_side(style.right, cb_w, auto_right, env),
            resolve_inset_side(style.bottom, cb_h, auto_bottom, env),
            resolve_inset_side(style.left, cb_w, auto_left, env),
        ]
    };
    data.props.insert("top".to_owned(), top);
    data.props.insert("right".to_owned(), right);
    data.props.insert("bottom".to_owned(), bottom);
    data.props.insert("left".to_owned(), left);
}

fn lookup_slot_cb_metrics(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot_id: u32,
    fallback_bw: f32,
) -> ([f32; 4], bool, bool) {
    let bw = fallback_bw.max(0.0);
    let found = read_doc_dom(vm, doc_id, |state| {
        let cache = get_vm_data::<ComputedStyleCache>(vm)?;
        if !cache.valid || cache.key.doc_id != doc_id {
            return None;
        }
        let (s, _) = cache.compiled.resolve_element_with_custom_props(
            &state.dom,
            slot_id,
            &state.dom.interaction_state(),
        )?;
        let cb_vertical = s.writing_mode.is_vertical();
        let cb_rtl = s.direction == Some(crate::text_shaping::TextDirection::Rtl);
        let cb_block_rtl = s.writing_mode.is_block_rtl();
        let flip_x = (!cb_vertical && cb_rtl) || (cb_vertical && cb_block_rtl);
        let flip_y = cb_vertical && cb_rtl;
        Some((s.border_sides.used_widths(), flip_x, flip_y))
    });
    found
        .ok()
        .flatten()
        .unwrap_or(([bw, bw, bw, bw], false, false))
}

fn grid_child_max_sizes(dom: &SlabDom, tree: &LayoutTree, slot: u32) -> (f32, f32) {
    let Some(node) = dom.get(slot) else {
        return (0.0, 0.0);
    };
    let (mut mw, mut mh) = (0.0_f32, 0.0_f32);
    for &child in &node.children {
        if let Some(cb) = tree.get(child) {
            mw = mw.max(cb.bounds.width);
            mh = mh.max(cb.bounds.height);
        }
    }
    (mw, mh)
}

fn extract_inline_decl<'a>(inline: &'a str, prop: &str) -> Option<&'a str> {
    let mut found = None;
    for part in crate::css::split_declarations(inline) {
        if let Some((k, v)) = part.split_once(':')
            && k.trim().eq_ignore_ascii_case(prop)
        {
            found = Some(v.trim());
        }
    }
    found
}

fn resolve_grid_template_css(
    inline: &str,
    prop: &str,
    tracks: &[GridTrack],
    avail: f32,
    first_auto_size: f32,
    style: &ComputedStyle,
    env: &MediaEnv,
) -> Option<String> {
    let raw = extract_inline_decl(inline, prop);
    if let Some(val) = raw
        && val.contains('[')
        && let Some(resolved) = resolve_named_track_list(val, avail, first_auto_size, style, env)
    {
        return Some(resolved);
    }
    if tracks.is_empty() {
        return (first_auto_size > 0.0).then(|| format_px(first_auto_size));
    }
    let resolved = resolve_track_slice(tracks, avail, first_auto_size);
    Some(
        resolved
            .into_iter()
            .map(format_px)
            .collect::<Vec<_>>()
            .join(" "),
    )
}

fn resolve_track_slice(tracks: &[GridTrack], avail: f32, first_auto_size: f32) -> Vec<f32> {
    let eval_bound = |b: GridTrackBound| match b {
        GridTrackBound::Px(px) => Some(px.max(0.0)),
        GridTrackBound::Percent(p) => Some((avail * p / 100.0).max(0.0)),
        GridTrackBound::Calc { px, pct } => Some((avail * pct / 100.0 + px).max(0.0)),
        GridTrackBound::Auto | GridTrackBound::Fr(_) => None,
    };
    let mut sizes = vec![0.0_f32; tracks.len()];
    let mut frs = vec![0.0_f32; tracks.len()];
    let mut used = 0.0_f32;
    let mut total_fr = 0.0_f32;
    for (i, &tr) in tracks.iter().enumerate() {
        match tr {
            GridTrack::Px(px) => {
                sizes[i] = px.max(0.0);
                used += sizes[i];
            }
            GridTrack::Fr(fr) => {
                frs[i] = fr.max(0.0);
                total_fr += frs[i];
            }
            GridTrack::Auto => {
                if i == 0 {
                    sizes[i] = first_auto_size.max(0.0);
                    used += sizes[i];
                }
            }
            GridTrack::MinMax { min, max } => {
                let mn = eval_bound(min).unwrap_or(0.0);
                let mx = eval_bound(max).unwrap_or(mn);
                sizes[i] = mn.max(mx);
                used += sizes[i];
            }
        }
    }
    if total_fr > 0.0 {
        let rem = (avail - used).max(0.0);
        for (i, &fr) in frs.iter().enumerate() {
            if fr > 0.0 {
                sizes[i] = rem * (fr / total_fr);
            }
        }
    }
    sizes
}

fn resolve_named_track_list(
    raw: &str,
    avail: f32,
    first_auto_size: f32,
    style: &ComputedStyle,
    env: &MediaEnv,
) -> Option<String> {
    let mut tokens = Vec::new();
    let (mut start, mut paren, mut brk) = (None, 0usize, 0usize);
    for (idx, ch) in raw.char_indices() {
        match ch {
            '(' => {
                start.get_or_insert(idx);
                paren = paren.saturating_add(1);
            }
            ')' => paren = paren.saturating_sub(1),
            '[' => {
                start.get_or_insert(idx);
                brk = brk.saturating_add(1);
            }
            ']' => brk = brk.saturating_sub(1),
            c if c.is_ascii_whitespace() && paren == 0 && brk == 0 => {
                if let Some(s) = start.take() {
                    tokens.push(&raw[s..idx]);
                }
            }
            _ => {
                start.get_or_insert(idx);
            }
        }
    }
    if let Some(s) = start {
        tokens.push(&raw[s..]);
    }
    if brk != 0 || paren != 0 {
        return None;
    }
    let mut line_names: Vec<Vec<String>> = vec![Vec::new()];
    let mut tracks: Vec<GridTrack> = Vec::new();
    let mut pending = false;
    for tok in tokens {
        if let Some(inner) = tok.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if pending {
                return None;
            }
            let names: Option<Vec<String>> = inner
                .split_ascii_whitespace()
                .map(|n| is_valid_grid_line_name(n).then(|| n.to_owned()))
                .collect();
            let names = names?;
            if let Some(last) = line_names.last_mut() {
                last.extend(names);
            }
            pending = true;
        } else if tok.starts_with('[') || tok.ends_with(']') {
            return None;
        } else {
            let tr = parse_simple_track_for_css(tok, avail, style, env)?;
            tracks.push(tr);
            line_names.push(Vec::new());
            pending = false;
        }
    }
    if tracks.is_empty() {
        return None;
    }
    let sizes = resolve_track_slice(&tracks, avail, first_auto_size);
    let mut out = Vec::new();
    for (i, sz) in sizes.into_iter().enumerate() {
        if let Some(names) = line_names.get(i).filter(|n| !n.is_empty()) {
            out.push(format!("[{}]", names.join(" ")));
        }
        out.push(format_px(sz));
    }
    if let Some(names) = line_names.get(tracks.len()).filter(|n| !n.is_empty()) {
        out.push(format!("[{}]", names.join(" ")));
    }
    Some(out.join(" "))
}

fn is_valid_grid_line_name(tok: &str) -> bool {
    if tok.eq_ignore_ascii_case("span")
        || tok.eq_ignore_ascii_case("initial")
        || tok.eq_ignore_ascii_case("inherit")
        || tok.eq_ignore_ascii_case("unset")
        || tok.eq_ignore_ascii_case("revert")
        || tok.eq_ignore_ascii_case("revert-layer")
        || tok.eq_ignore_ascii_case("default")
    {
        return false;
    }
    let mut chars = tok.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let ok = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-' || !c.is_ascii();
    ok(first) && !first.is_ascii_digit() && chars.all(ok)
}

fn parse_simple_track_for_css(
    tok: &str,
    avail: f32,
    style: &ComputedStyle,
    env: &MediaEnv,
) -> Option<GridTrack> {
    let t = tok.trim();
    if matches!(t, "auto" | "min-content" | "max-content") {
        return Some(GridTrack::Auto);
    }
    if let Some(fr) = t.strip_suffix("fr") {
        let n = fr.trim().parse::<f32>().ok()?;
        return n.is_finite().then_some(GridTrack::Fr(n.max(0.0)));
    }
    if let Some(inner) = t.strip_prefix("minmax(").and_then(|s| s.strip_suffix(')')) {
        let (a, b) = inner.split_once(',')?;
        let parse_b = |s: &str| {
            let s = s.trim();
            if matches!(s, "auto" | "min-content" | "max-content") {
                return Some(GridTrackBound::Auto);
            }
            let px = eval_len_against(s, avail, style, env)?;
            Some(GridTrackBound::Px(px))
        };
        return Some(GridTrack::MinMax {
            min: parse_b(a)?,
            max: parse_b(b)?,
        });
    }
    Some(GridTrack::Px(eval_len_against(t, avail, style, env)?))
}

#[allow(clippy::question_mark)]
fn eval_len_against(tok: &str, avail: f32, style: &ComputedStyle, env: &MediaEnv) -> Option<f32> {
    let t = tok.trim().to_ascii_lowercase();
    if let Some(inner) = t.strip_prefix("calc(").and_then(|s| s.strip_suffix(')')) {
        if let Some((a, b)) = inner.split_once(" + ") {
            return Some(
                (eval_len_against(a, avail, style, env)? + eval_len_against(b, avail, style, env)?)
                    .max(0.0),
            );
        }
        if let Some((a, b)) = inner.split_once(" - ") {
            return Some(
                (eval_len_against(a, avail, style, env)? - eval_len_against(b, avail, style, env)?)
                    .max(0.0),
            );
        }
        return eval_len_against(inner, avail, style, env);
    }
    if t == "0" {
        return Some(0.0);
    }
    let (num, mult) = if let Some(n) = t.strip_suffix("px") {
        (n, 1.0)
    } else if let Some(n) = t.strip_suffix('%') {
        (n, avail / 100.0)
    } else if let Some(n) = t.strip_suffix("rem") {
        (n, style.root_font_size)
    } else if let Some(n) = t.strip_suffix("em") {
        (n, style.font_size)
    } else if let Some(n) = t.strip_suffix("vw") {
        (n, env.viewport_width / 100.0)
    } else {
        (t.strip_suffix("vh")?, env.viewport_height / 100.0)
    };
    let v = num.trim().parse::<f32>().ok()?;
    v.is_finite().then_some((v * mult).max(0.0))
}

fn eval_inset_length(len: Length, basis: f32, env: &MediaEnv) -> Option<f32> {
    if let Some(vp_px) = len.resolve_viewport_px(env.viewport_width, env.viewport_height) {
        return Some(vp_px);
    }
    match len {
        Length::Px(px) => Some(px),
        Length::Percent(pct) => Some(basis * pct / 100.0),
        Length::Calc { px, pct } => Some(basis * pct / 100.0 + px),
        Length::Math(id) => Some(crate::css::eval_calc(id, basis)),
        Length::Auto
        | Length::MinContent
        | Length::MaxContent
        | Length::FitContent(_)
        | Length::Vw(_)
        | Length::Vh(_)
        | Length::Vmin(_)
        | Length::Vmax(_) => None,
    }
}

fn resolve_relative_inset_pair(
    first: Length,
    second: Length,
    basis: f32,
    env: &MediaEnv,
) -> (String, String) {
    match (
        eval_inset_length(first, basis, env),
        eval_inset_length(second, basis, env),
    ) {
        (None, None) => ("0px".to_owned(), "0px".to_owned()),
        (Some(a), None) => (format_px(a), format_px(-a)),
        (None, Some(b)) => (format_px(-b), format_px(b)),
        (Some(a), Some(_b)) => (format_px(a), format_px(-a)),
    }
}

fn resolve_inset_side(len: Length, basis: f32, auto_px: f32, env: &MediaEnv) -> String {
    format_px(eval_inset_length(len, basis, env).unwrap_or(auto_px))
}
