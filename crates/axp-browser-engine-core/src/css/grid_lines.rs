//! CSS Grid deferred `auto-fit`/`auto-fill` track templates and named line placement resolution.

use std::hash::{Hash, Hasher};

use super::grid_areas::{GridTemplateAreas, is_css_ident};
use super::grid_track_kind::{GridTrackKind, hash_track_kinds, kind_at, track_kinds_eq_bits};
use super::types::GridLine;
use super::types::{GridTrack, GridTrackBound, MAX_GRID_TRACKS};

/// Unexpanded `repeat(auto-fit | auto-fill, ...)` segment inside a grid track template.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GridAutoRepeat {
    /// Track index in the explicit list where the repeated segment is inserted.
    pub insert_at: usize,
    /// `true` for `auto-fit`, `false` for `auto-fill`.
    pub is_auto_fit: bool,
    /// Repeated track sizing functions.
    pub tracks: Vec<GridTrack>,
    /// Optional intrinsic/`fit-content()` metadata parallel to `tracks`.
    pub kinds: Vec<GridTrackKind>,
    /// Line-name groups (`len == tracks.len() + 1`).
    pub line_names: Vec<Vec<String>>,
    /// Line names written immediately after the `repeat(...)` token before the next track.
    pub trailing_line_names: Vec<String>,
}

impl GridAutoRepeat {
    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        (
            self.insert_at,
            self.is_auto_fit,
            &self.line_names,
            &self.trailing_line_names,
        )
            .hash(h);
        for &t in &self.tracks {
            hash_track(t, h);
        }
        hash_track_kinds(&self.kinds, self.tracks.len(), h);
    }

    /// Compare using float bit equality for track sizes.
    #[must_use]
    pub fn eq_bits(&self, other: &Self) -> bool {
        self.insert_at == other.insert_at
            && self.is_auto_fit == other.is_auto_fit
            && self.line_names == other.line_names
            && self.trailing_line_names == other.trailing_line_names
            && tracks_eq_bits(&self.tracks, &other.tracks)
            && track_kinds_eq_bits(&self.kinds, &other.kinds)
    }
}

/// Expanded explicit grid track list with line names and `auto-fit` origin flags.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExpandedGridTracks {
    /// Track sizing functions in order.
    pub tracks: Vec<GridTrack>,
    /// Optional intrinsic/`fit-content()` metadata parallel to `tracks`.
    pub kinds: Vec<GridTrackKind>,
    /// Line-name groups (`len == tracks.len() + 1`).
    pub line_names: Vec<Vec<String>>,
    /// Per-track flag marking tracks emitted by an `auto-fit` repeat.
    pub auto_fit_flags: Vec<bool>,
}

/// Full explicit CSS Grid track template preserving line names and deferred auto-repeat.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GridTrackTemplate {
    /// Non-repeated tracks (with any `auto-repeat` segment omitted).
    pub tracks: Vec<GridTrack>,
    /// Optional intrinsic/`fit-content()` metadata parallel to `tracks`.
    pub kinds: Vec<GridTrackKind>,
    /// Line-name groups (`len == tracks.len() + 1`).
    pub line_names: Vec<Vec<String>>,
    /// Optional `repeat(auto-fit | auto-fill, ...)` expanded once container size and gap are known.
    pub auto_repeat: Option<GridAutoRepeat>,
}

impl GridTrackTemplate {
    /// Return `true` when this template defines no tracks and no auto-repeat.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty() && self.auto_repeat.is_none()
    }

    /// Expand any deferred `auto-fit`/`auto-fill` repeat against `avail` and `gap`.
    #[must_use]
    pub fn expand_for_space(&self, avail: Option<f32>, gap: f32) -> ExpandedGridTracks {
        let Some(ref rep) = self.auto_repeat else {
            return ExpandedGridTracks {
                auto_fit_flags: vec![false; self.tracks.len()],
                tracks: self.tracks.clone(),
                kinds: self.kinds.clone(),
                line_names: self.line_names.clone(),
            };
        };
        let count = compute_auto_repeat_count(&self.tracks, &rep.tracks, avail, gap);
        let insert_at = rep.insert_at.min(self.tracks.len());
        let cap = self.tracks.len() + count * rep.tracks.len();
        let track_kinds = !self.kinds.is_empty() || !rep.kinds.is_empty();
        let mut tracks = Vec::with_capacity(cap);
        let mut kinds = Vec::with_capacity(if track_kinds { cap } else { 0 });
        let mut auto_fit_flags = Vec::with_capacity(cap);
        let mut line_names: Vec<Vec<String>> = vec![Vec::new()];

        for i in 0..insert_at {
            if let Some(names) = self.line_names.get(i)
                && let Some(last) = line_names.last_mut()
            {
                last.extend(names.iter().cloned());
            }
            tracks.push(self.tracks[i]);
            if track_kinds {
                kinds.push(kind_at(&self.kinds, i));
            }
            auto_fit_flags.push(false);
            line_names.push(Vec::new());
        }
        if let Some(names) = self.line_names.get(insert_at)
            && let Some(last) = line_names.last_mut()
        {
            last.extend(names.iter().cloned());
        }
        if let Some((first, rest)) = rep.line_names.split_first() {
            for _ in 0..count {
                if let Some(last) = line_names.last_mut() {
                    last.extend(first.iter().cloned());
                }
                for (j, &t) in rep.tracks.iter().enumerate() {
                    if tracks.len() >= MAX_GRID_TRACKS {
                        break;
                    }
                    tracks.push(t);
                    if track_kinds {
                        kinds.push(kind_at(&rep.kinds, j));
                    }
                    auto_fit_flags.push(rep.is_auto_fit);
                    line_names.push(rest.get(j).cloned().unwrap_or_default());
                }
            }
        }
        if !rep.trailing_line_names.is_empty()
            && let Some(last) = line_names.last_mut()
        {
            last.extend(rep.trailing_line_names.iter().cloned());
        }
        for i in insert_at..self.tracks.len() {
            if tracks.len() >= MAX_GRID_TRACKS {
                break;
            }
            tracks.push(self.tracks[i]);
            if track_kinds {
                kinds.push(kind_at(&self.kinds, i));
            }
            auto_fit_flags.push(false);
            line_names.push(self.line_names.get(i + 1).cloned().unwrap_or_default());
        }
        ExpandedGridTracks {
            tracks,
            kinds,
            line_names,
            auto_fit_flags,
        }
    }

    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.line_names.hash(h);
        for &t in &self.tracks {
            hash_track(t, h);
        }
        hash_track_kinds(&self.kinds, self.tracks.len(), h);
        match &self.auto_repeat {
            None => 0u8.hash(h),
            Some(rep) => {
                1u8.hash(h);
                rep.hash_into(h);
            }
        }
    }

    /// Compare using float bit equality for track sizes.
    #[must_use]
    pub fn eq_bits(&self, other: &Self) -> bool {
        self.line_names == other.line_names
            && tracks_eq_bits(&self.tracks, &other.tracks)
            && track_kinds_eq_bits(&self.kinds, &other.kinds)
            && match (&self.auto_repeat, &other.auto_repeat) {
                (None, None) => true,
                (Some(a), Some(b)) => a.eq_bits(b),
                _ => false,
            }
    }
}

/// Optional raw `<grid-line>` strings for placements that reference named lines.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct GridNamedLineRefs {
    /// Raw `grid-column-start` token when it contains a `<custom-ident>`.
    pub col_start: Option<String>,
    /// Raw `grid-column-end` token when it contains a `<custom-ident>`.
    pub col_end: Option<String>,
    /// Raw `grid-row-start` token when it contains a `<custom-ident>`.
    pub row_start: Option<String>,
    /// Raw `grid-row-end` token when it contains a `<custom-ident>`.
    pub row_end: Option<String>,
}

impl GridNamedLineRefs {
    /// Return `true` when all four slots are empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.col_start.is_none()
            && self.col_end.is_none()
            && self.row_start.is_none()
            && self.row_end.is_none()
    }

    /// Return the raw line token for `slot` (`0=col-start, 1=col-end, 2=row-start, 3=row-end`).
    #[must_use]
    pub fn get_slot(&self, slot: u8) -> Option<&str> {
        match slot {
            0 => self.col_start.as_deref(),
            1 => self.col_end.as_deref(),
            2 => self.row_start.as_deref(),
            _ => self.row_end.as_deref(),
        }
    }

    /// Copy `slot` from `src` into `dst`, allocating or clearing `dst` lazily.
    pub fn copy_slot(dst: &mut Option<Box<Self>>, src: &Option<Box<Self>>, slot: u8) {
        let val = src
            .as_deref()
            .and_then(|r| r.get_slot(slot))
            .map(str::to_owned);
        if val.is_some() {
            let r = dst.get_or_insert_with(|| Box::new(Self::default()));
            match slot {
                0 => r.col_start = val,
                1 => r.col_end = val,
                2 => r.row_start = val,
                _ => r.row_end = val,
            }
        } else if let Some(r) = dst.as_deref_mut() {
            match slot {
                0 => r.col_start = None,
                1 => r.col_end = None,
                2 => r.row_start = None,
                _ => r.row_end = None,
            }
            if r.is_empty() {
                *dst = None;
            }
        }
    }
}

/// Return `true` when `token` is a non-trivial `<grid-line>` referencing a `<custom-ident>`.
#[must_use]
pub fn has_grid_line_ident(token: &str) -> bool {
    let t = token.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("auto") {
        return false;
    }
    if t.parse::<i16>().is_ok() {
        return false;
    }
    if let Some(rest) = t.strip_prefix("span")
        && rest.trim().parse::<u16>().is_ok()
    {
        return false;
    }
    true
}

/// Compute the repetition count for `repeat(auto-fit | auto-fill, ...)` per CSS Grid §7.2.3.2.
#[must_use]
pub fn compute_auto_repeat_count(
    fixed: &[GridTrack],
    rep: &[GridTrack],
    avail: Option<f32>,
    gap: f32,
) -> usize {
    let Some(space) = avail.filter(|&s| s.is_finite() && s >= 0.0) else {
        return 1;
    };
    let fixed_sum: f32 = fixed
        .iter()
        .map(|&t| auto_repeat_track_size(t, space))
        .sum();
    let rep_sum: f32 = rep.iter().map(|&t| auto_repeat_track_size(t, space)).sum();
    let g = if gap.is_finite() { gap.max(0.0) } else { 0.0 };
    if rep.is_empty() || (rep_sum <= 0.0 && g <= 0.0) {
        return 1;
    }
    let mut best = 1usize;
    for k in 1..=MAX_GRID_TRACKS {
        let total_tracks = fixed.len().saturating_add(k.saturating_mul(rep.len()));
        if total_tracks > MAX_GRID_TRACKS
            || fixed_sum + (k as f32) * rep_sum + total_tracks.saturating_sub(1) as f32 * g
                > space + 0.01
        {
            break;
        }
        best = k;
    }
    best
}

fn auto_repeat_track_size(track: GridTrack, avail: f32) -> f32 {
    let eval = |b: GridTrackBound| match b {
        GridTrackBound::Px(px) => Some(px.max(0.0)),
        GridTrackBound::Percent(p) => Some((avail * p / 100.0).max(0.0)),
        GridTrackBound::Calc { px, pct } => Some((avail * pct / 100.0 + px).max(0.0)),
        GridTrackBound::Auto | GridTrackBound::Fr(_) => None,
    };
    match track {
        GridTrack::Px(px) => px.max(0.0),
        GridTrack::MinMax { min, max } => {
            let mn = eval(min).unwrap_or(0.0);
            eval(max).map_or(mn, |mx| mn.max(mx))
        }
        GridTrack::Auto | GridTrack::Fr(_) => 0.0,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ParsedGridLine<'a> {
    Auto,
    Line(i16),
    Span(u16),
    NamedLine { count: i16, ident: &'a str },
    NamedSpan { count: u16, ident: &'a str },
}

fn parse_line_spec(tok: &str) -> ParsedGridLine<'_> {
    let t = tok.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("auto") {
        return ParsedGridLine::Auto;
    }
    let parts: Vec<&str> = t.split_ascii_whitespace().collect();
    if parts
        .first()
        .is_some_and(|p| p.eq_ignore_ascii_case("span"))
    {
        let mut count: Option<u16> = None;
        let mut ident: Option<&str> = None;
        for &p in parts.iter().skip(1) {
            if let Ok(n) = p.parse::<u16>()
                && n > 0
                && count.is_none()
            {
                count = Some(n);
            } else if is_css_ident(p) && ident.is_none() {
                ident = Some(p);
            }
        }
        return match (count, ident) {
            (Some(n), Some(id)) => ParsedGridLine::NamedSpan {
                count: n,
                ident: id,
            },
            (None, Some(id)) => ParsedGridLine::NamedSpan {
                count: 1,
                ident: id,
            },
            (Some(n), None) => ParsedGridLine::Span(n),
            (None, None) => ParsedGridLine::Auto,
        };
    }
    let mut integer: Option<i16> = None;
    let mut ident: Option<&str> = None;
    for &p in &parts {
        if let Ok(n) = p.parse::<i16>()
            && n != 0
            && integer.is_none()
        {
            integer = Some(n);
        } else if is_css_ident(p) && ident.is_none() {
            ident = Some(p);
        }
    }
    match (integer, ident) {
        (Some(n), Some(id)) => ParsedGridLine::NamedLine {
            count: n,
            ident: id,
        },
        (None, Some(id)) => ParsedGridLine::NamedLine {
            count: 1,
            ident: id,
        },
        (Some(n), None) => ParsedGridLine::Line(n),
        (None, None) => ParsedGridLine::Auto,
    }
}

fn line_has_name(
    line_names: &[Vec<String>],
    idx: usize,
    ident: &str,
    areas: Option<&GridTemplateAreas>,
    is_row: bool,
) -> bool {
    if line_names
        .get(idx)
        .is_some_and(|g| g.iter().any(|n| n == ident))
    {
        return true;
    }
    if let Some(a) = areas {
        let line_no = idx + 1;
        if let Some(base) = ident.strip_suffix("-start") {
            if let Some(b) = a.resolve_area(base) {
                let target = if is_row { b.row_start } else { b.col_start };
                return usize::from(target) == line_no;
            }
        } else if let Some(base) = ident.strip_suffix("-end")
            && let Some(b) = a.resolve_area(base)
        {
            let target = if is_row { b.row_end } else { b.col_end };
            return usize::from(target) == line_no;
        }
    }
    false
}

fn resolve_named_line_index(
    count: i16,
    ident: &str,
    line_names: &[Vec<String>],
    explicit_lines: usize,
    areas: Option<&GridTemplateAreas>,
    is_row: bool,
) -> i16 {
    let lines = explicit_lines.max(1);
    if count > 0 {
        let mut found = 0usize;
        let target = usize::try_from(count).unwrap_or(1);
        for idx in 0..lines {
            if line_has_name(line_names, idx, ident, areas, is_row) {
                found += 1;
                if found == target {
                    return i16::try_from(idx + 1).unwrap_or(i16::MAX);
                }
            }
        }
        let extra = target.saturating_sub(found);
        return i16::try_from(lines.saturating_add(extra)).unwrap_or(i16::MAX);
    }
    let target = usize::from(count.unsigned_abs());
    let mut found = 0usize;
    for idx in (0..lines).rev() {
        if line_has_name(line_names, idx, ident, areas, is_row) {
            found += 1;
            if found == target {
                return i16::try_from(idx + 1).unwrap_or(1);
            }
        }
    }
    let extra = target.saturating_sub(found);
    -i16::try_from(lines.saturating_add(extra)).unwrap_or(i16::MAX)
}

fn normalize_definite_line(line: i16, explicit_lines: usize) -> Option<usize> {
    let lines = explicit_lines.max(1);
    if line > 0 {
        Some(usize::try_from(line).ok()?)
    } else if line < 0 {
        let abs = usize::from(line.unsigned_abs());
        lines.checked_add(1)?.checked_sub(abs).filter(|&l| l >= 1)
    } else {
        None
    }
}

fn resolve_named_span_forward(
    start_line: usize,
    count: u16,
    ident: &str,
    line_names: &[Vec<String>],
    explicit_lines: usize,
    areas: Option<&GridTemplateAreas>,
    is_row: bool,
) -> GridLine {
    let lines = explicit_lines.max(1);
    let target = usize::from(count.max(1));
    let mut found = 0usize;
    for idx in start_line..lines {
        if line_has_name(line_names, idx, ident, areas, is_row) {
            found += 1;
            if found == target {
                let end_line = idx + 1;
                return GridLine::Line(i16::try_from(end_line).unwrap_or(i16::MAX));
            }
        }
    }
    let extra = target.saturating_sub(found);
    let end_line = lines.saturating_add(extra);
    GridLine::Line(i16::try_from(end_line).unwrap_or(i16::MAX))
}

fn resolve_named_span_backward(
    end_line: usize,
    count: u16,
    ident: &str,
    line_names: &[Vec<String>],
    areas: Option<&GridTemplateAreas>,
    is_row: bool,
) -> GridLine {
    let target = usize::from(count.max(1));
    let mut found = 0usize;
    if end_line >= 2 {
        for idx in (0..=(end_line - 2)).rev() {
            if line_has_name(line_names, idx, ident, areas, is_row) {
                found += 1;
                if found == target {
                    return GridLine::Line(i16::try_from(idx + 1).unwrap_or(1));
                }
            }
        }
    }
    GridLine::Line(1)
}

/// Resolve a `(start, end)` placement pair against expanded grid line names per CSS Grid §8.3.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn resolve_named_grid_placement(
    start_raw: Option<&str>,
    end_raw: Option<&str>,
    start_fallback: GridLine,
    end_fallback: GridLine,
    line_names: &[Vec<String>],
    track_count: usize,
    areas: Option<&GridTemplateAreas>,
    is_row: bool,
) -> (GridLine, GridLine) {
    let explicit_lines = track_count.saturating_add(1).max(line_names.len()).max(1);
    let s_spec = start_raw
        .map(parse_line_spec)
        .unwrap_or(match start_fallback {
            GridLine::Auto => ParsedGridLine::Auto,
            GridLine::Line(n) => ParsedGridLine::Line(n),
            GridLine::Span(n) => ParsedGridLine::Span(n),
        });
    let e_spec = end_raw.map(parse_line_spec).unwrap_or(match end_fallback {
        GridLine::Auto => ParsedGridLine::Auto,
        GridLine::Line(n) => ParsedGridLine::Line(n),
        GridLine::Span(n) => ParsedGridLine::Span(n),
    });

    let mut start = match &s_spec {
        ParsedGridLine::Auto => GridLine::Auto,
        ParsedGridLine::Line(n) => GridLine::Line(*n),
        ParsedGridLine::Span(n) => GridLine::Span(*n),
        ParsedGridLine::NamedLine { count, ident } => GridLine::Line(resolve_named_line_index(
            *count,
            ident,
            line_names,
            explicit_lines,
            areas,
            is_row,
        )),
        ParsedGridLine::NamedSpan { count, .. } => GridLine::Span(*count),
    };
    let mut end = match &e_spec {
        ParsedGridLine::Auto => GridLine::Auto,
        ParsedGridLine::Line(n) => GridLine::Line(*n),
        ParsedGridLine::Span(n) => GridLine::Span(*n),
        ParsedGridLine::NamedLine { count, ident } => GridLine::Line(resolve_named_line_index(
            *count,
            ident,
            line_names,
            explicit_lines,
            areas,
            is_row,
        )),
        ParsedGridLine::NamedSpan { count, .. } => GridLine::Span(*count),
    };

    if let (GridLine::Line(s_line), ParsedGridLine::NamedSpan { count, ident }) = (start, &e_spec)
        && let Some(sl) = normalize_definite_line(s_line, explicit_lines)
    {
        end = resolve_named_span_forward(
            sl,
            *count,
            ident,
            line_names,
            explicit_lines,
            areas,
            is_row,
        );
    }
    if let (ParsedGridLine::NamedSpan { count, ident }, GridLine::Line(e_line)) = (&s_spec, end)
        && let Some(el) = normalize_definite_line(e_line, explicit_lines)
    {
        start = resolve_named_span_backward(el, *count, ident, line_names, areas, is_row);
    }

    if let (GridLine::Line(s_line), GridLine::Line(e_line)) = (start, end)
        && let (Some(sl), Some(el)) = (
            normalize_definite_line(s_line, explicit_lines),
            normalize_definite_line(e_line, explicit_lines),
        )
        && sl == el
    {
        end = GridLine::Auto;
    }

    (start, end)
}

fn hash_track<H: Hasher>(t: GridTrack, h: &mut H) {
    let bk = |b: GridTrackBound| match b {
        GridTrackBound::Auto => (0u8, 0u32, 0u32),
        GridTrackBound::Px(v) => (1u8, v.to_bits(), 0u32),
        GridTrackBound::Percent(v) => (2u8, v.to_bits(), 0u32),
        GridTrackBound::Fr(v) => (3u8, v.to_bits(), 0u32),
        GridTrackBound::Calc { px, pct } => (4u8, px.to_bits(), pct.to_bits()),
    };
    match t {
        GridTrack::Auto => (0u8, (0u8, 0u32, 0u32), (0u8, 0u32, 0u32)).hash(h),
        GridTrack::Px(v) => (1u8, (1u8, v.to_bits(), 0u32), (0u8, 0u32, 0u32)).hash(h),
        GridTrack::Fr(v) => (2u8, (3u8, v.to_bits(), 0u32), (0u8, 0u32, 0u32)).hash(h),
        GridTrack::MinMax { min, max } => (3u8, bk(min), bk(max)).hash(h),
    }
}

fn tracks_eq_bits(a: &[GridTrack], b: &[GridTrack]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(&x, &y)| match (x, y) {
            (GridTrack::Auto, GridTrack::Auto) => true,
            (GridTrack::Px(ax), GridTrack::Px(bx)) | (GridTrack::Fr(ax), GridTrack::Fr(bx)) => {
                ax.to_bits() == bx.to_bits()
            }
            (
                GridTrack::MinMax {
                    min: amin,
                    max: amax,
                },
                GridTrack::MinMax {
                    min: bmin,
                    max: bmax,
                },
            ) => bound_eq_bits(amin, bmin) && bound_eq_bits(amax, bmax),
            _ => false,
        })
}

fn bound_eq_bits(a: GridTrackBound, b: GridTrackBound) -> bool {
    match (a, b) {
        (GridTrackBound::Auto, GridTrackBound::Auto) => true,
        (GridTrackBound::Px(ax), GridTrackBound::Px(bx))
        | (GridTrackBound::Percent(ax), GridTrackBound::Percent(bx))
        | (GridTrackBound::Fr(ax), GridTrackBound::Fr(bx)) => ax.to_bits() == bx.to_bits(),
        (
            GridTrackBound::Calc { px: apx, pct: apct },
            GridTrackBound::Calc { px: bpx, pct: bpct },
        ) => apx.to_bits() == bpx.to_bits() && apct.to_bits() == bpct.to_bits(),
        _ => false,
    }
}

/// Split a shorthand value on a single top-level `/` outside parentheses and brackets.
pub(super) fn split_top_level_slash(src: &str) -> Option<(&str, &str)> {
    let (mut paren, mut brk, mut slash) = (0usize, 0usize, None);
    for (i, ch) in src.char_indices() {
        match ch {
            '(' => paren = paren.saturating_add(1),
            ')' => paren = paren.saturating_sub(1),
            '[' => brk = brk.saturating_add(1),
            ']' => brk = brk.saturating_sub(1),
            '/' if paren == 0 && brk == 0 => {
                if slash.is_some() {
                    return None;
                }
                slash = Some(i);
            }
            _ => {}
        }
    }
    let idx = slash?;
    Some((src[..idx].trim(), src[idx + 1..].trim()))
}

pub(super) fn fmt_grid_tracks(tracks: &[GridTrack], empty: &str) -> String {
    if tracks.is_empty() {
        empty.to_owned()
    } else {
        tracks
            .iter()
            .copied()
            .map(format_grid_track_css)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

pub(super) fn format_grid_track_css(track: GridTrack) -> String {
    let fb = |b: GridTrackBound| match b {
        GridTrackBound::Auto => "auto".to_owned(),
        GridTrackBound::Px(v) => format!("{}px", fmt_num(v)),
        GridTrackBound::Percent(v) => format!("{}%", fmt_num(v)),
        GridTrackBound::Fr(v) => format!("{}fr", fmt_num(v)),
        GridTrackBound::Calc { px, pct } => format!("calc({}% + {}px)", fmt_num(pct), fmt_num(px)),
    };
    match track {
        GridTrack::Auto => "auto".to_owned(),
        GridTrack::Px(px) => format!("{}px", fmt_num(px)),
        GridTrack::Fr(fr) => format!("{}fr", fmt_num(fr)),
        GridTrack::MinMax { min, max } => format!("minmax({}, {})", fb(min), fb(max)),
    }
}

pub(super) fn track_sort_key(t: GridTrack) -> (u8, (u8, u32, u32), (u8, u32, u32)) {
    let bk = |b: GridTrackBound| match b {
        GridTrackBound::Auto => (0, 0, 0),
        GridTrackBound::Px(v) => (1, v.to_bits(), 0),
        GridTrackBound::Percent(v) => (2, v.to_bits(), 0),
        GridTrackBound::Fr(v) => (3, v.to_bits(), 0),
        GridTrackBound::Calc { px, pct } => (4, px.to_bits(), pct.to_bits()),
    };
    match t {
        GridTrack::Auto => (0, (0, 0, 0), (0, 0, 0)),
        GridTrack::Px(v) => (1, (1, v.to_bits(), 0), (0, 0, 0)),
        GridTrack::Fr(v) => (2, (3, v.to_bits(), 0), (0, 0, 0)),
        GridTrack::MinMax { min, max } => (3, bk(min), bk(max)),
    }
}

fn fmt_num(n: f32) -> String {
    if !n.is_finite() {
        return "0".to_owned();
    }
    let r = (n * 1000.0).round() / 1000.0;
    if (r - r.trunc()).abs() < 1e-6 {
        format!("{}", r as i64)
    } else {
        format!("{r:.3}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(groups: &[&[&str]]) -> Vec<Vec<String>> {
        groups
            .iter()
            .map(|g| g.iter().map(|s| (*s).to_owned()).collect())
            .collect()
    }

    #[test]
    fn auto_repeat_expands_with_deferred_gap_and_space() {
        let tpl = GridTrackTemplate {
            tracks: Vec::new(),
            kinds: Vec::new(),
            line_names: vec![Vec::new()],
            auto_repeat: Some(GridAutoRepeat {
                insert_at: 0,
                is_auto_fit: true,
                tracks: vec![GridTrack::Px(30.0)],
                kinds: vec![GridTrackKind::MinContent],
                line_names: names(&[&[], &["autobar"]]),
                trailing_line_names: Vec::new(),
            }),
        };
        let exp_no_gap = tpl.expand_for_space(Some(200.0), 0.0);
        assert_eq!(exp_no_gap.tracks.len(), 6);
        assert_eq!(exp_no_gap.kinds, vec![GridTrackKind::MinContent; 6]);
        assert_eq!(exp_no_gap.line_names[6], vec!["autobar"]);

        let exp_gap = tpl.expand_for_space(Some(200.0), 20.0);
        assert_eq!(exp_gap.tracks.len(), 4);
        assert!(exp_gap.auto_fit_flags.iter().all(|&f| f));
    }

    #[test]
    fn trailing_line_names_stay_after_auto_repeat_tracks() {
        let tpl = GridTrackTemplate {
            tracks: vec![GridTrack::Px(20.0), GridTrack::Fr(1.0)],
            kinds: Vec::new(),
            line_names: names(&[&["start"], &[], &["last"]]),
            auto_repeat: Some(GridAutoRepeat {
                insert_at: 1,
                is_auto_fit: true,
                tracks: vec![GridTrack::Px(32.0), GridTrack::Px(20.0)],
                kinds: Vec::new(),
                line_names: names(&[&["a"], &["b", "c"], &["d"]]),
                trailing_line_names: vec!["e".to_owned()],
            }),
        };
        let exp = tpl.expand_for_space(Some(200.0), 0.0);
        // Available 200px - 20px explicit = 180px; floor(180 / 52) = 3 repeats -> 2 + 6 = 8 tracks.
        assert_eq!(exp.tracks.len(), 8);
        assert_eq!(exp.line_names[0], vec!["start"]);
        assert_eq!(exp.line_names[1], vec!["a"]);
        assert_eq!(exp.line_names[7], vec!["d", "e"]);
        assert_eq!(exp.line_names[8], vec!["last"]);
    }

    #[test]
    fn named_grid_line_and_span_resolution_matches_css_grid() {
        let ln = names(&[&[], &["foo"], &["bar", "autofoo"], &["autofoo"], &[]]);
        // foo / autofoo -> line 2 / line 3
        let (s, e) = resolve_named_grid_placement(
            Some("foo"),
            Some("autofoo"),
            GridLine::Auto,
            GridLine::Auto,
            &ln,
            4,
            None,
            true,
        );
        assert_eq!((s, e), (GridLine::Line(2), GridLine::Line(3)));

        // notPresent / 3 autofoo -> both resolve to implicit line 6 -> end becomes Auto
        let (s2, e2) = resolve_named_grid_placement(
            Some("notPresent"),
            Some("3 autofoo"),
            GridLine::Auto,
            GridLine::Auto,
            &ln,
            4,
            None,
            true,
        );
        assert_eq!((s2, e2), (GridLine::Line(6), GridLine::Auto));

        // 3 / span 1 bar -> searches past line 3, no bar found -> implicit line 5
        let ln_after = names(&[&["first"], &["last", "foo"], &["bar"], &[]]);
        let (s3, e3) = resolve_named_grid_placement(
            None,
            Some("span 1 bar"),
            GridLine::Line(3),
            GridLine::Auto,
            &ln_after,
            3,
            None,
            true,
        );
        assert_eq!((s3, e3), (GridLine::Line(3), GridLine::Line(5)));
    }
}
