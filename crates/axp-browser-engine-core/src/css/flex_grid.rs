//! Flex, CSS Grid, and min/max box-constraint declarations.

#![allow(dead_code)]

use std::hash::{Hash, Hasher};

use super::alignment::{AlignProperty, Alignment};
use super::grid_areas::is_css_ident;
pub(super) use super::grid_areas::{GridAutoFlow, GridTemplateAreas};
use super::grid_lines::{
    GridAutoRepeat, GridNamedLineRefs, GridTrackTemplate, fmt_grid_tracks, format_grid_track_css,
    has_grid_line_ident, track_sort_key,
};
use super::grid_track_kind::{GridTrackKind, kind_at, parse_grid_track_with_kind};
use super::parser::{parse_size, set_non_negative_px};
use super::types::{
    AspectRatio, ComputedStyle, FlexDirection, FlexWrap, GridLine, GridTrack, GridTracks, Length,
    MAX_GRID_TRACKS,
};
use super::units::LengthContext;

pub(super) fn apply_flex_grid_declaration(
    style: &mut ComputedStyle,
    property: &str,
    v: &str,
    ctx: &LengthContext,
) {
    match property {
        "min-width" => apply_size_constraint(style, 0, v, ctx),
        "max-width" if v.trim() == "none" => {
            style.stretch_size_flags &= !(1 << 1);
            style.max_width = Length::Auto;
        }
        "max-width" => apply_size_constraint(style, 1, v, ctx),
        "min-height" => apply_size_constraint(style, 2, v, ctx),
        "max-height" if v.trim() == "none" => {
            style.stretch_size_flags &= !(1 << 3);
            style.max_height = Length::Auto;
        }
        "max-height" => apply_size_constraint(style, 3, v, ctx),
        "grid-column-start" => apply_grid_line_prop(style, 0, v),
        "grid-column-end" => apply_grid_line_prop(style, 1, v),
        "grid-row-start" => apply_grid_line_prop(style, 2, v),
        "grid-row-end" => apply_grid_line_prop(style, 3, v),
        "order" => {
            if let Ok(order) = v.parse::<i32>() {
                style.order = order;
            }
        }
        "aspect-ratio" => {
            if let Some(ratio) = parse_aspect_ratio(v) {
                style.aspect_ratio = ratio;
            }
        }
        "flex-direction" => style.flex_direction = parse_flex_direction(v, style.flex_direction),
        "flex-wrap" => style.flex_wrap = parse_flex_wrap(v, style.flex_wrap),
        "justify-content" => {
            set_align(&mut style.justify_content, v, AlignProperty::JustifyContent)
        }
        "align-content" => set_align(&mut style.align_content, v, AlignProperty::AlignContent),
        "align-items" => set_align(&mut style.align_items, v, AlignProperty::AlignItems),
        "justify-items" => set_align(&mut style.justify_items, v, AlignProperty::JustifyItems),
        "align-self" => set_align(&mut style.align_self, v, AlignProperty::AlignSelf),
        "justify-self" => set_align(&mut style.justify_self, v, AlignProperty::JustifySelf),
        "flex-grow" => set_flex_factor(&mut style.flex_grow, v),
        "flex-shrink" => set_flex_factor(&mut style.flex_shrink, v),
        "flex-basis" => {
            if let Some(basis) = parse_flex_basis(v, ctx) {
                style.flex_basis = basis;
            }
        }
        "flex" => apply_flex_shorthand(style, v, ctx),
        "row-gap" if v == "normal" => style.row_gap = 0.0,
        "row-gap" => set_non_negative_px(&mut style.row_gap, v, ctx),
        "column-gap" if v == "normal" => {
            style.column_gap = 0.0;
            if let Some(mc) = style.multicol.as_deref_mut() {
                mc.column_gap = None;
            }
        }
        "column-gap" => {
            set_non_negative_px(&mut style.column_gap, v, ctx);
            if let Some(gap) = super::writing_bidi::MulticolSpec::parse_column_gap(v, ctx) {
                style
                    .multicol
                    .get_or_insert_with(|| Box::new(super::writing_bidi::MulticolSpec::default()))
                    .column_gap = gap;
            }
        }
        "grid" => apply_grid_shorthand(style, v, ctx),
        "grid-template-columns" => apply_grid_template(style, v, true, ctx),
        "grid-template-rows" => apply_grid_template(style, v, false, ctx),
        "grid-template" => apply_grid_template_shorthand(style, v, ctx),
        "grid-auto-rows" => {
            if let Some(tracks) = parse_grid_auto_tracks(v, ctx) {
                style.grid_auto_rows = tracks;
            }
        }
        "grid-auto-columns" => {
            if let Some(tracks) = parse_grid_auto_tracks(v, ctx) {
                style.grid_auto_columns = tracks;
            }
        }
        "grid-auto-flow" => {
            if let Some(flow) = GridAutoFlow::parse(v) {
                style.grid_auto_flow = flow;
            }
        }
        "grid-template-areas" => {
            if let Some(areas) = GridTemplateAreas::parse(v) {
                style.grid_template_areas = (!areas.areas.is_empty()).then(|| Box::new(areas));
            }
        }
        "container-type" | "container-name" | "container" => {
            super::cascade_decl::apply_container_declaration(style, property, v);
        }
        _ => {
            let _ = style.table_props.apply_declaration(property, v, ctx);
        }
    }
}

fn apply_grid_shorthand(style: &mut ComputedStyle, v: &str, ctx: &LengthContext) {
    style.grid_auto_rows.clear();
    style.grid_auto_columns.clear();
    style.grid_auto_flow = GridAutoFlow::default();
    style.grid_template_areas = None;
    if v.trim().eq_ignore_ascii_case("none") {
        if let Some(gt) = style.grid_tracks.as_deref_mut() {
            gt.columns.clear();
            gt.rows.clear();
            gt.columns_auto_repeat = None;
            gt.rows_auto_repeat = None;
            gt.col_template = None;
            gt.row_template = None;
        }
    } else if let Some((rows_v, cols_v)) = super::grid_lines::split_top_level_slash(v) {
        apply_grid_template(style, rows_v, false, ctx);
        apply_grid_template(style, cols_v, true, ctx);
    }
}

fn apply_size_constraint(style: &mut ComputedStyle, slot: u8, v: &str, ctx: &LengthContext) {
    let t = v.trim();
    let bit = 1u8 << slot;
    let val = if t.eq_ignore_ascii_case("stretch")
        || t.eq_ignore_ascii_case("-webkit-fill-available")
        || t.eq_ignore_ascii_case("-moz-available")
    {
        style.stretch_size_flags |= bit;
        Length::Percent(100.0)
    } else {
        let Some(parsed) = parse_size(v, ctx) else {
            return;
        };
        style.stretch_size_flags &= !bit;
        parsed
    };
    match slot {
        0 => style.min_width = val,
        1 => style.max_width = val,
        2 => style.min_height = val,
        _ => style.max_height = val,
    }
}

fn set_flex_factor(dst: &mut f32, v: &str) {
    if let Some(n) = parse_flex_factor(v) {
        *dst = n;
    }
}
fn set_align(dst: &mut Alignment, value: &str, property: AlignProperty) {
    if let Some(a) = Alignment::parse(value, property) {
        *dst = a;
    }
}
fn parse_aspect_ratio(value: &str) -> Option<Option<AspectRatio>> {
    let (mut rest, mut auto) = (value.trim(), false);
    if let Some(after) = rest.strip_prefix("auto") {
        (auto, rest) = (true, after.trim_start());
    } else if let Some(before) = rest.strip_suffix("auto") {
        (auto, rest) = (true, before.trim_end());
    }
    if rest.is_empty() {
        return auto.then_some(None);
    }
    let (w, h) = match rest.split_once('/') {
        Some((ws, hs)) => (
            super::units::parse_number(ws)?,
            super::units::parse_number(hs)?,
        ),
        None => (super::units::parse_number(rest)?, 1.0),
    };
    if w < 0.0 || h < 0.0 {
        return None;
    }
    Some((w > 0.0 && h > 0.0).then_some(AspectRatio { ratio: w / h, auto }))
}
fn parse_grid_line(token: &str) -> GridLine {
    let t = token.trim();
    if let Some(n) = t
        .strip_prefix("span")
        .and_then(|r| r.trim().parse::<u16>().ok())
        && n > 0
    {
        return GridLine::Span(n);
    }
    match t.parse::<i16>() {
        Ok(line) if line != 0 => GridLine::Line(line),
        _ => GridLine::Auto,
    }
}
fn apply_grid_template_shorthand(s: &mut ComputedStyle, value: &str, ctx: &LengthContext) {
    let t = value.trim();
    if t.eq_ignore_ascii_case("none") {
        s.grid_tracks = None;
        s.grid_template_areas = None;
        return;
    }
    if let Some((rows_part, cols_part)) = t.split_once('/') {
        apply_grid_template(s, rows_part.trim(), false, ctx);
        apply_grid_template(s, cols_part.trim(), true, ctx);
    }
}

fn apply_grid_line_prop(style: &mut ComputedStyle, slot: u8, v: &str) {
    let parsed = parse_grid_line(v);
    match slot {
        0 => style.grid_column.start = parsed,
        1 => style.grid_column.end = parsed,
        2 => style.grid_row.start = parsed,
        _ => style.grid_row.end = parsed,
    }
    let raw = has_grid_line_ident(v).then(|| v.trim().to_owned());
    if raw.is_some() {
        let refs = style
            .grid_named_lines
            .get_or_insert_with(|| Box::new(GridNamedLineRefs::default()));
        match slot {
            0 => refs.col_start = raw,
            1 => refs.col_end = raw,
            2 => refs.row_start = raw,
            _ => refs.row_end = raw,
        }
    } else if let Some(refs) = style.grid_named_lines.as_deref_mut() {
        match slot {
            0 => refs.col_start = None,
            1 => refs.col_end = None,
            2 => refs.row_start = None,
            _ => refs.row_end = None,
        }
        if refs.is_empty() {
            style.grid_named_lines = None;
        }
    }
}
fn apply_grid_template(s: &mut ComputedStyle, value: &str, cols: bool, ctx: &LengthContext) {
    let avail = match if cols { s.width } else { s.height } {
        Length::Px(px) if px.is_finite() && px >= 0.0 => Some(px),
        _ => None,
    };
    let gap = if cols { s.column_gap } else { s.row_gap }.max(0.0);
    let Some(tpl) = parse_grid_track_template(value, ctx) else {
        return;
    };
    if tpl.is_empty() {
        if let Some(gt) = s.grid_tracks.as_deref_mut() {
            if cols {
                gt.columns.clear();
                gt.columns_auto_repeat = None;
                gt.col_template = None;
            } else {
                gt.rows.clear();
                gt.rows_auto_repeat = None;
                gt.row_template = None;
            }
        }
    } else {
        let legacy_auto_repeat = tpl.auto_repeat.as_ref().map(|rep| {
            (
                rep.insert_at,
                super::types::GridAutoRepeat {
                    kind: if rep.is_auto_fit {
                        super::types::GridAutoRepeatKind::AutoFit
                    } else {
                        super::types::GridAutoRepeatKind::AutoFill
                    },
                    tracks: rep.tracks.clone(),
                },
            )
        });
        let tracks = if legacy_auto_repeat.is_some() {
            tpl.tracks.clone()
        } else {
            tpl.expand_for_space(avail, gap).tracks
        };
        let gt = s
            .grid_tracks
            .get_or_insert_with(|| Box::new(GridTracks::default()));
        if cols {
            gt.columns = tracks;
            gt.columns_auto_repeat = legacy_auto_repeat;
            gt.col_template = Some(tpl);
        } else {
            gt.rows = tracks;
            gt.rows_auto_repeat = legacy_auto_repeat;
            gt.row_template = Some(tpl);
        }
    }
}
fn parse_flex_direction(v: &str, fallback: FlexDirection) -> FlexDirection {
    match_kw(
        v,
        &[
            ("row", FlexDirection::Row),
            ("column", FlexDirection::Column),
            ("row-reverse", FlexDirection::RowReverse),
            ("column-reverse", FlexDirection::ColumnReverse),
        ],
    )
    .unwrap_or(fallback)
}
fn parse_flex_wrap(v: &str, fallback: FlexWrap) -> FlexWrap {
    FlexWrapMode::parse(v).map_or(fallback, FlexWrapMode::to_flex_wrap)
}
fn parse_flex_basis(value: &str, ctx: &LengthContext) -> Option<Length> {
    let t = value.trim();
    if t.eq_ignore_ascii_case("auto") || t.eq_ignore_ascii_case("content") {
        Some(Length::Auto)
    } else {
        parse_size(t, ctx)
    }
}
fn parse_flex_factor(token: &str) -> Option<f32> {
    super::units::parse_number(token.trim()).filter(|&n| n >= 0.0)
}
fn apply_flex_shorthand(s: &mut ComputedStyle, value: &str, ctx: &LengthContext) {
    let t = value.trim();
    let (g, sh, b) = if t.eq_ignore_ascii_case("none") {
        (0.0, 0.0, Length::Auto)
    } else if t.eq_ignore_ascii_case("auto") {
        (1.0, 1.0, Length::Auto)
    } else if t.eq_ignore_ascii_case("initial") {
        (0.0, 1.0, Length::Auto)
    } else {
        let (mut grow, mut shrink, mut basis, mut after_grow) = (None, None, None, false);
        for tok in split_tokens(t, false) {
            if let Some(n) = parse_flex_factor(tok) {
                if grow.is_none() {
                    (grow, after_grow) = (Some(n), true);
                } else if shrink.is_none() && after_grow {
                    shrink = Some(n);
                } else if basis.is_none() && n == 0.0 {
                    (basis, after_grow) = (Some(Length::Px(0.0)), false);
                } else {
                    return;
                }
            } else if basis.is_none()
                && let Some(len) = parse_flex_basis(tok, ctx)
            {
                (basis, after_grow) = (Some(len), false);
            } else {
                return;
            }
        }
        if grow.is_none() && basis.is_none() {
            return;
        }
        (
            grow.unwrap_or(1.0),
            shrink.unwrap_or(1.0),
            basis.unwrap_or(Length::Percent(0.0)),
        )
    };
    (s.flex_grow, s.flex_shrink, s.flex_basis) = (g, sh, b);
}

pub(super) fn split_top_level_whitespace(src: &str) -> Vec<&str> {
    split_tokens(src, false)
}
fn split_tokens(src: &str, brackets: bool) -> Vec<&str> {
    let (mut parts, mut start, mut paren, mut brk) = (Vec::new(), None, 0usize, 0usize);
    for (idx, ch) in src.char_indices() {
        match ch {
            '(' => {
                start.get_or_insert(idx);
                paren = paren.saturating_add(1);
            }
            ')' => paren = paren.saturating_sub(1),
            '[' if brackets => {
                start.get_or_insert(idx);
                brk = brk.saturating_add(1);
            }
            ']' if brackets => brk = brk.saturating_sub(1),
            c if c.is_ascii_whitespace() && paren == 0 && brk == 0 => {
                if let Some(s) = start.take() {
                    parts.push(&src[s..idx]);
                }
            }
            _ => {
                start.get_or_insert(idx);
            }
        }
    }
    if let Some(s) = start {
        parts.push(&src[s..]);
    }
    parts
}
fn parse_grid_track(token: &str, ctx: &LengthContext) -> Option<GridTrack> {
    parse_grid_track_with_kind(token, ctx).map(|(track, _)| track)
}
fn match_kw<T: Copy>(v: &str, table: &[(&str, T)]) -> Option<T> {
    let t = v.trim();
    table
        .iter()
        .find_map(|&(k, val)| t.eq_ignore_ascii_case(k).then_some(val))
}

/// Parsed CSS Grid track list supporting named lines (`[header-start]`) and `subgrid`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GridTrackList {
    /// Explicit track sizing functions (empty for `none` or `subgrid`).
    pub tracks: Vec<GridTrack>,
    /// Optional `repeat(auto-fill | auto-fit, ...)` block and its insertion index in `tracks`.
    pub auto_repeat: Option<(usize, GridAutoRepeat)>,
    /// Line-name groups (`len == tracks.len() + 1` for explicit track lists).
    pub line_names: Vec<Vec<String>>,
    /// Whether the axis uses CSS Grid Level 2 `subgrid`.
    pub is_subgrid: bool,
}
impl GridTrackList {
    /// Return the first 1-based line index matching `name`.
    #[must_use]
    pub fn resolve_line_name(&self, name: &str) -> Option<i16> {
        self.line_names
            .iter()
            .position(|g| g.iter().any(|n| n == name))
            .and_then(|i| i16::try_from(i + 1).ok())
    }
    /// Resolve a line token (`auto`, integer, `span N`, named line, or `<area>-start`/`-end`).
    #[must_use]
    pub fn resolve_grid_line(
        &self,
        tok: &str,
        areas: Option<&GridTemplateAreas>,
        row: bool,
        end: bool,
    ) -> GridLine {
        let (t, parsed) = (tok.trim(), parse_grid_line(tok));
        if parsed != GridLine::Auto || t.is_empty() || t == "auto" {
            return parsed;
        }
        if let Some(line) = self.resolve_line_name(t) {
            return GridLine::Line(line);
        }
        let name = t
            .strip_suffix(if end { "-end" } else { "-start" })
            .unwrap_or(t);
        areas
            .and_then(|a| a.resolve_area(name))
            .map_or(GridLine::Auto, |b| {
                let l = match (row, end) {
                    (true, false) => b.row_start,
                    (true, true) => b.row_end,
                    (false, false) => b.col_start,
                    (false, true) => b.col_end,
                };
                GridLine::Line(i16::try_from(l).unwrap_or(i16::MAX))
            })
    }
    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        (self.is_subgrid, &self.line_names).hash(h);
        for &t in &self.tracks {
            track_sort_key(t).hash(h);
        }
    }
    /// Compare using float bit equality for track sizes.
    #[must_use]
    pub fn eq_bits(&self, o: &Self) -> bool {
        self.is_subgrid == o.is_subgrid
            && self.line_names == o.line_names
            && self.tracks.len() == o.tracks.len()
            && self
                .tracks
                .iter()
                .zip(&o.tracks)
                .all(|(&a, &b)| track_sort_key(a) == track_sort_key(b))
    }
    /// Serialize to CSSOM form (`"none"`, `"subgrid ..."`, or `[a] 1fr [b]`).
    #[must_use]
    pub fn to_css(&self) -> String {
        if self.is_subgrid {
            if self.line_names.iter().all(Vec::is_empty) {
                return "subgrid".to_owned();
            }
            let g: Vec<String> = self
                .line_names
                .iter()
                .map(|n| format!("[{}]", n.join(" ")))
                .collect();
            return format!("subgrid {}", g.join(" "));
        }
        if self.tracks.is_empty() {
            return "none".to_owned();
        }
        let mut parts = Vec::new();
        for (i, &track) in self.tracks.iter().enumerate() {
            if let Some(n) = self.line_names.get(i).filter(|n| !n.is_empty()) {
                parts.push(format!("[{}]", n.join(" ")));
            }
            parts.push(format_grid_track_css(track));
        }
        if let Some(n) = self
            .line_names
            .get(self.tracks.len())
            .filter(|n| !n.is_empty())
        {
            parts.push(format!("[{}]", n.join(" ")));
        }
        parts.join(" ")
    }
}
pub(crate) fn parse_grid_track_list(value: &str, ctx: &LengthContext) -> Option<GridTrackList> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Some(GridTrackList::default());
    }
    let tokens = split_tokens(trimmed, true);
    if tokens
        .first()
        .is_some_and(|t| t.eq_ignore_ascii_case("subgrid"))
    {
        let mut line_names = Vec::new();
        for tok in tokens.into_iter().skip(1) {
            if let Some(inner) = tok
                .strip_prefix("repeat(")
                .and_then(|s| s.strip_suffix(')'))
            {
                let (count, pat) = parse_repeat_args(inner)?;
                let g: Vec<_> = split_tokens(pat, true)
                    .into_iter()
                    .map(parse_line_names)
                    .collect::<Option<_>>()?;
                for item in g
                    .iter()
                    .cycle()
                    .take((count * g.len()).min(MAX_GRID_TRACKS + 1))
                {
                    if line_names.len() <= MAX_GRID_TRACKS {
                        line_names.push(item.clone());
                    }
                }
            } else {
                line_names.push(parse_line_names(tok)?);
            }
        }
        return Some(GridTrackList {
            tracks: Vec::new(),
            auto_repeat: None,
            line_names,
            is_subgrid: true,
        });
    }
    let tpl = parse_explicit_track_template(&tokens, ctx)?;
    let exp = tpl.expand_for_space(None, 0.0);
    Some(GridTrackList {
        tracks: exp.tracks,
        auto_repeat: None,
        line_names: exp.line_names,
        is_subgrid: false,
    })
}
fn parse_grid_track_template(value: &str, ctx: &LengthContext) -> Option<GridTrackTemplate> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Some(GridTrackTemplate::default());
    }
    let tokens = split_tokens(trimmed, true);
    if tokens
        .first()
        .is_some_and(|t| t.eq_ignore_ascii_case("subgrid"))
    {
        return Some(GridTrackTemplate::default());
    }
    parse_explicit_track_template(&tokens, ctx)
}
fn parse_explicit_track_template(
    tokens: &[&str],
    ctx: &LengthContext,
) -> Option<GridTrackTemplate> {
    let (mut tracks, mut kinds, mut line_names) = (Vec::new(), Vec::new(), vec![Vec::new()]);
    let (mut pending, mut auto_repeat, mut after_auto): (bool, Option<GridAutoRepeat>, bool) =
        (false, None, false);
    for &tok in tokens {
        if tok.starts_with('[') {
            if pending {
                return None;
            }
            let parsed = parse_line_names(tok)?;
            if after_auto && let Some(rep) = auto_repeat.as_mut() {
                rep.trailing_line_names.extend(parsed);
            } else if let Some(last) = line_names.last_mut() {
                last.extend(parsed);
            }
            pending = true;
        } else if let Some(inner) = tok
            .strip_prefix("repeat(")
            .and_then(|s| s.strip_suffix(')'))
        {
            let (mode, pat) = parse_repeat_args_mode(inner)?;
            let sub = parse_explicit_track_template(&split_tokens(pat, true), ctx)?;
            if sub.tracks.is_empty() {
                return None;
            }
            match mode {
                RepeatMode::Fixed(count) => {
                    append_repeated_tpl(&mut tracks, &mut kinds, &mut line_names, &sub, count);
                    after_auto = false;
                }
                RepeatMode::AutoFit | RepeatMode::AutoFill => {
                    auto_repeat = Some(GridAutoRepeat {
                        insert_at: tracks.len(),
                        is_auto_fit: mode == RepeatMode::AutoFit,
                        tracks: sub.tracks,
                        kinds: sub.kinds,
                        line_names: sub.line_names,
                        trailing_line_names: Vec::new(),
                    });
                    after_auto = true;
                }
            }
            pending = false;
        } else if tracks.len() < MAX_GRID_TRACKS {
            let (track, kind) = parse_grid_track_with_kind(tok, ctx)?;
            tracks.push(track);
            kinds.push(kind);
            line_names.push(Vec::new());
            pending = false;
            after_auto = false;
        }
    }
    if tracks.is_empty() && auto_repeat.is_none() {
        return None;
    }
    if kinds.iter().all(|&k| k == GridTrackKind::Standard) {
        kinds.clear();
    }
    Some(GridTrackTemplate {
        tracks,
        kinds,
        line_names,
        auto_repeat,
    })
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum RepeatMode {
    Fixed(usize),
    AutoFit,
    AutoFill,
}
fn parse_repeat_args_mode(inner: &str) -> Option<(RepeatMode, &str)> {
    let (c, pat) = inner.split_once(',')?;
    let ct = c.trim();
    if ct.eq_ignore_ascii_case("auto-fit") {
        return Some((RepeatMode::AutoFit, pat.trim()));
    }
    if ct.eq_ignore_ascii_case("auto-fill") {
        return Some((RepeatMode::AutoFill, pat.trim()));
    }
    let count = ct.parse::<usize>().ok()?;
    (count > 0).then_some((RepeatMode::Fixed(count.min(MAX_GRID_TRACKS)), pat.trim()))
}
fn append_repeated_tpl(
    tracks: &mut Vec<GridTrack>,
    kinds: &mut Vec<GridTrackKind>,
    names: &mut Vec<Vec<String>>,
    sub: &GridTrackTemplate,
    count: usize,
) {
    let Some((first, rest)) = sub.line_names.split_first() else {
        return;
    };
    for _ in 0..count {
        if let Some(last) = names.last_mut() {
            last.extend(first.iter().cloned());
        }
        for (i, &t) in sub.tracks.iter().enumerate() {
            if tracks.len() >= MAX_GRID_TRACKS {
                return;
            }
            tracks.push(t);
            kinds.push(kind_at(&sub.kinds, i));
            names.push(rest.get(i).cloned().unwrap_or_default());
        }
    }
}
fn parse_repeat_args(inner: &str) -> Option<(usize, &str)> {
    let (c, pat) = inner.split_once(',')?;
    let count = c.trim().parse::<usize>().ok()?;
    (count > 0).then_some((count.min(MAX_GRID_TRACKS), pat.trim()))
}
fn parse_line_names(tok: &str) -> Option<Vec<String>> {
    tok.strip_prefix('[')?
        .strip_suffix(']')?
        .split_ascii_whitespace()
        .map(|n| (!n.eq_ignore_ascii_case("span") && is_css_ident(n)).then(|| n.to_owned()))
        .collect()
}
pub(super) fn parse_grid_auto_tracks(value: &str, ctx: &LengthContext) -> Option<Vec<GridTrack>> {
    let tokens = split_tokens(value.trim(), true);
    if tokens.is_empty() {
        return None;
    }
    tokens
        .into_iter()
        .take(MAX_GRID_TRACKS)
        .map(|t| {
            (!t.starts_with('[') && !t.starts_with("repeat("))
                .then(|| parse_grid_track(t, ctx))
                .flatten()
        })
        .collect()
}
/// Format explicit grid tracks (`"none"` when empty).
#[must_use]
pub fn format_grid_tracks(tracks: &[GridTrack]) -> String {
    fmt_grid_tracks(tracks, "none")
}
/// Format `grid-auto-rows` / `grid-auto-columns` (`"auto"` when empty).
#[must_use]
pub fn format_grid_auto_tracks(tracks: &[GridTrack]) -> String {
    fmt_grid_tracks(tracks, "auto")
}

/// Extended CSS `flex-wrap` keyword including `wrap-reverse`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum FlexWrapMode {
    /// Keep all flex items on one line (`nowrap`).
    #[default]
    NoWrap,
    /// Wrap flex lines from cross-start to cross-end (`wrap`).
    Wrap,
    /// Wrap flex lines from cross-end to cross-start (`wrap-reverse`).
    WrapReverse,
}
impl FlexWrapMode {
    /// Parse `nowrap`, `wrap`, or `wrap-reverse`.
    #[must_use]
    pub fn parse(v: &str) -> Option<Self> {
        match_kw(
            v,
            &[
                ("nowrap", Self::NoWrap),
                ("wrap", Self::Wrap),
                ("wrap-reverse", Self::WrapReverse),
            ],
        )
    }
    /// Return the canonical CSS keyword.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoWrap => "nowrap",
            Self::Wrap => "wrap",
            Self::WrapReverse => "wrap-reverse",
        }
    }
    /// Map onto [`FlexWrap`].
    #[must_use]
    pub const fn to_flex_wrap(self) -> FlexWrap {
        match self {
            Self::NoWrap => FlexWrap::NoWrap,
            Self::Wrap => FlexWrap::Wrap,
            Self::WrapReverse => FlexWrap::WrapReverse,
        }
    }
    /// Hash into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        (*self as u8).hash(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::GridAutoRepeatKind;

    #[test]
    fn grid_template_areas_and_resolution() {
        let areas = GridTemplateAreas::parse("\"h h\" \"s m\" \"s .\"").unwrap();
        assert_eq!(areas.resolve_area("h").unwrap().as_tuple(), (1, 1, 2, 3));
        assert_eq!(areas.resolve_area("s").unwrap().as_tuple(), (2, 1, 4, 2));
        assert_eq!(areas.resolve_area("m").unwrap().as_tuple(), (2, 2, 3, 3));
        assert_eq!(areas.resolve_area("missing"), None);
        assert_eq!(areas.to_css(), "\"h h\" \"s m\" \"s .\"");
        assert!(GridTemplateAreas::parse("\"a a\" \"a b\"").is_none());
        assert!(GridTemplateAreas::parse("\"a b\" \"c\"").is_none());
        assert!(GridTemplateAreas::parse("\"a b a\"").is_none());
        assert_eq!(GridTemplateAreas::parse("none").unwrap().to_css(), "none");
    }

    #[test]
    fn named_grid_lines_subgrid_and_auto_flow() {
        let ctx = LengthContext::default();
        let list = parse_grid_track_list(
            "[header-start] 1fr [header-end main-start] 2fr [main-end]",
            &ctx,
        )
        .unwrap();
        assert_eq!(list.tracks.len(), 2);
        assert_eq!(list.resolve_line_name("header-start"), Some(1));
        assert_eq!(list.resolve_line_name("main-start"), Some(2));
        assert_eq!(list.resolve_line_name("main-end"), Some(3));
        assert_eq!(
            list.to_css(),
            "[header-start] 1fr [header-end main-start] 2fr [main-end]"
        );
        let areas = GridTemplateAreas::parse("\"h h\" \"s m\"").unwrap();
        assert_eq!(
            list.resolve_grid_line("h-end", Some(&areas), false, true),
            GridLine::Line(3)
        );

        let rep = parse_grid_track_list("repeat(2, [a] 10px [b])", &ctx).unwrap();
        assert_eq!(rep.tracks.len(), 2);
        assert_eq!(rep.line_names[1], vec!["b", "a"]);

        let sub = parse_grid_track_list("subgrid [x] [] [y z]", &ctx).unwrap();
        assert!(sub.is_subgrid);
        assert_eq!(sub.to_css(), "subgrid [x] [] [y z]");
        assert_eq!(
            parse_grid_track_list("subgrid", &ctx).unwrap().to_css(),
            "subgrid"
        );

        assert_eq!(GridAutoFlow::parse("row").unwrap().as_str(), "row");
        assert_eq!(GridAutoFlow::parse("column").unwrap().as_str(), "column");
        assert_eq!(GridAutoFlow::parse("dense").unwrap().as_str(), "row dense");
        assert_eq!(
            GridAutoFlow::parse("dense column").unwrap().as_str(),
            "column dense"
        );
        assert!(GridAutoFlow::parse("row column").is_none());

        let auto_tracks = parse_grid_auto_tracks("100px minmax(20px, 1fr) auto", &ctx).unwrap();
        assert_eq!(
            format_grid_auto_tracks(&auto_tracks),
            "100px minmax(20px, 1fr) auto"
        );
        assert!(parse_grid_auto_tracks("repeat(2, 1fr)", &ctx).is_none());
    }

    #[test]
    fn grid_shorthand_and_auto_fit_trailing_line_names() {
        let ctx = LengthContext::default();
        let mut style = ComputedStyle::default();
        apply_flex_grid_declaration(&mut style, "grid", "150px 100px / 200px 300px", &ctx);
        assert_eq!(
            style.grid_template_rows(),
            &[GridTrack::Px(150.0), GridTrack::Px(100.0)]
        );
        assert_eq!(
            style.grid_template_columns(),
            &[GridTrack::Px(200.0), GridTrack::Px(300.0)]
        );
        apply_flex_grid_declaration(&mut style, "grid", "none", &ctx);
        assert!(style.grid_template_rows().is_empty());
        assert!(style.grid_template_columns().is_empty());

        let tpl = parse_grid_track_template(
            "repeat(auto-fit, [first] 30px [last]) [foo] minmax(60px, 80px) [bar]",
            &ctx,
        )
        .unwrap();
        let rep = tpl.auto_repeat.as_ref().unwrap();
        assert_eq!(rep.trailing_line_names, vec!["foo"]);
        let exp = tpl.expand_for_space(Some(200.0), 0.0);
        assert_eq!(exp.line_names[0], vec!["first"]);
        assert_eq!(exp.line_names[exp.tracks.len() - 1], vec!["last", "foo"]);
    }

    #[test]
    fn flex_shorthand_and_basis_parsing() {
        let ctx = LengthContext::default();
        let cases = [
            ("none", 0.0, 0.0, Length::Auto),
            ("auto", 1.0, 1.0, Length::Auto),
            ("initial", 0.0, 1.0, Length::Auto),
            ("1", 1.0, 1.0, Length::Percent(0.0)),
            ("1 1 0", 1.0, 1.0, Length::Px(0.0)),
            ("1 0 0", 1.0, 0.0, Length::Px(0.0)),
            ("0 0 0", 0.0, 0.0, Length::Px(0.0)),
            ("2 3", 2.0, 3.0, Length::Percent(0.0)),
            ("4 5 6px", 4.0, 5.0, Length::Px(6.0)),
            ("7% 8", 8.0, 1.0, Length::Percent(7.0)),
            ("8 auto", 8.0, 1.0, Length::Auto),
            ("content", 1.0, 1.0, Length::Auto),
            ("0 fit-content", 0.0, 1.0, Length::FitContent(None)),
            ("1 0 max-content", 1.0, 0.0, Length::MaxContent),
            ("auto 1 2", 1.0, 2.0, Length::Auto),
            ("20%", 1.0, 1.0, Length::Percent(20.0)),
        ];
        for (input, g, sh, b) in cases {
            let mut style = ComputedStyle::default();
            apply_flex_grid_declaration(&mut style, "flex", input, &ctx);
            assert_eq!(style.flex_grow, g, "{input}");
            assert_eq!(style.flex_shrink, sh, "{input}");
            assert_eq!(style.flex_basis, b, "{input}");
        }
        for invalid in ["", "bogus", "1 auto 2", "1 2 3", "1 2 3px 4", "10px 20px"] {
            let mut style = ComputedStyle {
                flex_grow: 3.0,
                flex_shrink: 4.0,
                flex_basis: Length::Px(12.0),
                ..ComputedStyle::default()
            };
            apply_flex_grid_declaration(&mut style, "flex", invalid, &ctx);
            assert_eq!(style.flex_grow, 3.0, "{invalid}");
            assert_eq!(style.flex_shrink, 4.0, "{invalid}");
            assert_eq!(style.flex_basis, Length::Px(12.0), "{invalid}");
        }
        let mut style = ComputedStyle {
            flex_basis: Length::Px(42.0),
            ..ComputedStyle::default()
        };
        apply_flex_grid_declaration(&mut style, "flex-basis", "bogus", &ctx);
        assert_eq!(style.flex_basis, Length::Px(42.0));
        apply_flex_grid_declaration(&mut style, "flex-basis", "min-content", &ctx);
        assert_eq!(style.flex_basis, Length::MinContent);
    }

    #[test]
    fn flex_wrap_reverse_parses_and_maps() {
        assert_eq!(
            FlexWrapMode::parse("wrap-reverse"),
            Some(FlexWrapMode::WrapReverse)
        );
        assert_eq!(FlexWrapMode::WrapReverse.as_str(), "wrap-reverse");
        assert_eq!(
            FlexWrapMode::WrapReverse.to_flex_wrap(),
            FlexWrap::WrapReverse
        );
        assert!(FlexWrapMode::parse("bogus").is_none());
    }

    #[test]
    fn grid_auto_fill_auto_fit_and_template_shorthand_parse() {
        let mut style = ComputedStyle::default();
        let ctx = LengthContext::default();
        apply_flex_grid_declaration(
            &mut style,
            "grid-template-columns",
            "repeat(auto-fill, minmax(100px, 1fr))",
            &ctx,
        );
        let gt = style.grid_tracks.as_deref().unwrap();
        assert!(gt.columns.is_empty());
        let (idx, repeat) = gt.columns_auto_repeat.as_ref().unwrap();
        assert_eq!(*idx, 0);
        assert_eq!(repeat.kind, GridAutoRepeatKind::AutoFill);
        assert_eq!(repeat.tracks.len(), 1);

        apply_flex_grid_declaration(
            &mut style,
            "grid-template",
            "min-content 1fr min-content / 100px minmax(0, 1fr)",
            &ctx,
        );
        let gt = style.grid_tracks.as_deref().unwrap();
        assert_eq!(gt.rows.len(), 3);
        assert_eq!(gt.columns.len(), 2);
        assert!(gt.columns_auto_repeat.is_none());
    }
}
