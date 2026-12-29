//! Intrinsic and `fit-content()` CSS Grid track sizing metadata and parsing helpers.

use std::hash::{Hash, Hasher};

use super::types::{GridTrack, GridTrackBound, Length};
use super::units::{LengthContext, parse_length_percentage};

/// Intrinsic keyword bound inside a CSS Grid `minmax(min, max)` function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GridBoundKeyword {
    /// `min-content` track bound.
    MinContent,
    /// `max-content` track bound.
    MaxContent,
}

/// Intrinsic or `fit-content()` track sizing override paired with a [`GridTrack`] entry.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum GridTrackKind {
    /// Use the paired [`GridTrack`] directly (`px`, `fr`, `auto`, `minmax(...)`).
    #[default]
    Standard,
    /// `min-content` track sizing function.
    MinContent,
    /// `max-content` track sizing function.
    MaxContent,
    /// `fit-content(<px>)` track sizing function with non-negative pixel limit.
    FitContentPx(f32),
    /// `fit-content(<percent>)` track sizing function (`0.0..=100.0`).
    FitContentPercent(f32),
    /// `minmax(min, max)` where one or both bounds use `min-content` or `max-content`.
    MinMaxIntrinsic {
        /// Optional intrinsic override for the `min` bound.
        min: Option<GridBoundKeyword>,
        /// Optional intrinsic override for the `max` bound.
        max: Option<GridBoundKeyword>,
    },
}

impl GridTrackKind {
    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(self, h: &mut H) {
        let kw = |k: Option<GridBoundKeyword>| match k {
            None => 0u8,
            Some(GridBoundKeyword::MinContent) => 1u8,
            Some(GridBoundKeyword::MaxContent) => 2u8,
        };
        match self {
            Self::Standard => 0u8.hash(h),
            Self::MinContent => 1u8.hash(h),
            Self::MaxContent => 2u8.hash(h),
            Self::FitContentPx(v) => (3u8, v.to_bits()).hash(h),
            Self::FitContentPercent(v) => (4u8, v.to_bits()).hash(h),
            Self::MinMaxIntrinsic { min, max } => (5u8, kw(min), kw(max)).hash(h),
        }
    }

    /// Compare using float bit equality for `fit-content()` limits.
    #[must_use]
    pub fn eq_bits(self, other: Self) -> bool {
        match (self, other) {
            (Self::Standard, Self::Standard)
            | (Self::MinContent, Self::MinContent)
            | (Self::MaxContent, Self::MaxContent) => true,
            (Self::FitContentPx(a), Self::FitContentPx(b))
            | (Self::FitContentPercent(a), Self::FitContentPercent(b)) => {
                a.to_bits() == b.to_bits()
            }
            (
                Self::MinMaxIntrinsic {
                    min: amin,
                    max: amax,
                },
                Self::MinMaxIntrinsic {
                    min: bmin,
                    max: bmax,
                },
            ) => amin == bmin && amax == bmax,
            _ => false,
        }
    }
}

/// Return the [`GridTrackKind`] at `idx`, defaulting to [`GridTrackKind::Standard`].
#[must_use]
pub fn kind_at(kinds: &[GridTrackKind], idx: usize) -> GridTrackKind {
    kinds.get(idx).copied().unwrap_or(GridTrackKind::Standard)
}

/// Hash a slice of [`GridTrackKind`], treating an empty slice and all-`Standard` as equal.
pub fn hash_track_kinds<H: Hasher>(kinds: &[GridTrackKind], track_len: usize, h: &mut H) {
    let all_standard = kinds.iter().all(|&k| k == GridTrackKind::Standard);
    if all_standard {
        0u8.hash(h);
        return;
    }
    1u8.hash(h);
    track_len.hash(h);
    for idx in 0..track_len {
        kind_at(kinds, idx).hash_into(h);
    }
}

/// Compare two [`GridTrackKind`] slices using float bit equality.
#[must_use]
pub fn track_kinds_eq_bits(a: &[GridTrackKind], b: &[GridTrackKind]) -> bool {
    let max_len = a.len().max(b.len());
    (0..max_len).all(|i| kind_at(a, i).eq_bits(kind_at(b, i)))
}

/// Parse a CSS Grid track sizing token, preserving `min-content`, `max-content`, and
/// `fit-content(<length-percentage>)` metadata in [`GridTrackKind`].
pub(super) fn parse_grid_track_with_kind(
    token: &str,
    ctx: &LengthContext,
) -> Option<(GridTrack, GridTrackKind)> {
    let t = token.trim();
    if let Some(inner) = strip_func_ci(t, "minmax(") {
        let args = super::values::split_top_level_commas(inner);
        if args.len() != 2 {
            return None;
        }
        let (min, min_kw) = parse_bound_with_kw(args[0], false, ctx)?;
        let (max, max_kw) = parse_bound_with_kw(args[1], true, ctx)?;
        let kind = if min_kw.is_some() || max_kw.is_some() {
            GridTrackKind::MinMaxIntrinsic {
                min: min_kw,
                max: max_kw,
            }
        } else {
            GridTrackKind::Standard
        };
        return Some((GridTrack::MinMax { min, max }, kind));
    }
    if let Some(inner) = strip_func_ci(t, "fit-content(") {
        return parse_fit_content(inner, ctx);
    }
    if t.eq_ignore_ascii_case("auto") {
        return Some((GridTrack::Auto, GridTrackKind::Standard));
    }
    if t.eq_ignore_ascii_case("min-content") {
        return Some((GridTrack::Auto, GridTrackKind::MinContent));
    }
    if t.eq_ignore_ascii_case("max-content") {
        return Some((GridTrack::Auto, GridTrackKind::MaxContent));
    }
    if let Some(fr) = t.strip_suffix("fr") {
        let n = fr.trim().parse::<f32>().ok()?;
        return n
            .is_finite()
            .then_some((GridTrack::Fr(n.max(0.0)), GridTrackKind::Standard));
    }
    let track = match resolve_vp(parse_length_percentage(t, ctx)?, ctx) {
        Length::Px(px) if px.is_finite() => GridTrack::Px(px.max(0.0)),
        Length::Percent(p) if p.is_finite() => {
            let bound = GridTrackBound::Percent(p.max(0.0));
            GridTrack::MinMax {
                min: bound,
                max: bound,
            }
        }
        Length::Calc { px, pct } if px.is_finite() && pct.is_finite() => {
            if pct == 0.0 {
                GridTrack::Px(px.max(0.0))
            } else if px == 0.0 {
                let bound = GridTrackBound::Percent(pct.max(0.0));
                GridTrack::MinMax {
                    min: bound,
                    max: bound,
                }
            } else {
                let bound = GridTrackBound::Calc { px, pct };
                GridTrack::MinMax {
                    min: bound,
                    max: bound,
                }
            }
        }
        Length::Auto => GridTrack::Auto,
        _ => return None,
    };
    Some((track, GridTrackKind::Standard))
}

fn parse_fit_content(inner: &str, ctx: &LengthContext) -> Option<(GridTrack, GridTrackKind)> {
    let resolved = resolve_vp(parse_length_percentage(inner.trim(), ctx)?, ctx);
    match resolved {
        Length::Px(px) if px.is_finite() && px >= 0.0 => {
            Some((GridTrack::Auto, GridTrackKind::FitContentPx(px)))
        }
        Length::Percent(p) if p.is_finite() && p >= 0.0 => {
            Some((GridTrack::Auto, GridTrackKind::FitContentPercent(p)))
        }
        Length::Calc { px, pct } if px.is_finite() && pct.is_finite() => {
            if pct == 0.0 && px >= 0.0 {
                Some((GridTrack::Auto, GridTrackKind::FitContentPx(px)))
            } else if px == 0.0 && pct >= 0.0 {
                Some((GridTrack::Auto, GridTrackKind::FitContentPercent(pct)))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn parse_bound_with_kw(
    tok: &str,
    allow_fr: bool,
    ctx: &LengthContext,
) -> Option<(GridTrackBound, Option<GridBoundKeyword>)> {
    let t = tok.trim();
    if t.eq_ignore_ascii_case("auto") {
        return Some((GridTrackBound::Auto, None));
    }
    if t.eq_ignore_ascii_case("min-content") {
        return Some((GridTrackBound::Auto, Some(GridBoundKeyword::MinContent)));
    }
    if t.eq_ignore_ascii_case("max-content") {
        return Some((GridTrackBound::Auto, Some(GridBoundKeyword::MaxContent)));
    }
    if let Some(fr) = t.strip_suffix("fr") {
        let n = allow_fr.then(|| fr.trim().parse::<f32>().ok())??;
        return n
            .is_finite()
            .then_some((GridTrackBound::Fr(n.max(0.0)), None));
    }
    let bound = match resolve_vp(parse_length_percentage(t, ctx)?, ctx) {
        Length::Px(px) if px.is_finite() => GridTrackBound::Px(px.max(0.0)),
        Length::Percent(p) if p.is_finite() => GridTrackBound::Percent(p.max(0.0)),
        Length::Calc { px, pct } if px.is_finite() && pct.is_finite() => {
            if pct == 0.0 {
                GridTrackBound::Px(px.max(0.0))
            } else if px == 0.0 {
                GridTrackBound::Percent(pct.max(0.0))
            } else {
                GridTrackBound::Calc { px, pct }
            }
        }
        Length::Auto => GridTrackBound::Auto,
        _ => return None,
    };
    Some((bound, None))
}

fn strip_func_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let body = s.strip_suffix(')')?;
    let head = body.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &body[prefix.len()..])
}

fn resolve_vp(len: Length, ctx: &LengthContext) -> Length {
    len.resolve_viewport_px(ctx.viewport_width, ctx.viewport_height)
        .map_or(len, Length::Px)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_intrinsic_and_fit_content_tracks() {
        let ctx = LengthContext::default();
        assert_eq!(
            parse_grid_track_with_kind("min-content", &ctx),
            Some((GridTrack::Auto, GridTrackKind::MinContent))
        );
        assert_eq!(
            parse_grid_track_with_kind("MAX-CONTENT", &ctx),
            Some((GridTrack::Auto, GridTrackKind::MaxContent))
        );
        assert_eq!(
            parse_grid_track_with_kind("fit-content(120px)", &ctx),
            Some((GridTrack::Auto, GridTrackKind::FitContentPx(120.0)))
        );
        assert_eq!(
            parse_grid_track_with_kind("fit-content(40%)", &ctx),
            Some((GridTrack::Auto, GridTrackKind::FitContentPercent(40.0)))
        );
        assert_eq!(parse_grid_track_with_kind("fit-content", &ctx), None);
        assert_eq!(parse_grid_track_with_kind("fit-content(-10px)", &ctx), None);
        assert_eq!(
            parse_grid_track_with_kind("minmax(min-content, max-content)", &ctx),
            Some((
                GridTrack::MinMax {
                    min: GridTrackBound::Auto,
                    max: GridTrackBound::Auto,
                },
                GridTrackKind::MinMaxIntrinsic {
                    min: Some(GridBoundKeyword::MinContent),
                    max: Some(GridBoundKeyword::MaxContent),
                },
            ))
        );
        assert_eq!(
            parse_grid_track_with_kind("minmax(10px, min-content)", &ctx),
            Some((
                GridTrack::MinMax {
                    min: GridTrackBound::Px(10.0),
                    max: GridTrackBound::Auto,
                },
                GridTrackKind::MinMaxIntrinsic {
                    min: None,
                    max: Some(GridBoundKeyword::MinContent),
                },
            ))
        );
    }

    #[test]
    fn kind_slice_equality_treats_empty_and_standard_as_equal() {
        assert!(track_kinds_eq_bits(&[], &[GridTrackKind::Standard]));
        assert!(!track_kinds_eq_bits(&[], &[GridTrackKind::MinContent]));
        assert!(GridTrackKind::FitContentPx(12.0).eq_bits(GridTrackKind::FitContentPx(12.0)));
        assert!(!GridTrackKind::FitContentPx(12.0).eq_bits(GridTrackKind::FitContentPx(13.0)));
    }

    #[test]
    fn parses_calc_track_and_minmax_bound() {
        let ctx = LengthContext::default();
        assert_eq!(
            parse_grid_track_with_kind("minmax(0, calc(100% - 320px))", &ctx),
            Some((
                GridTrack::MinMax {
                    min: GridTrackBound::Px(0.0),
                    max: GridTrackBound::Calc {
                        px: -320.0,
                        pct: 100.0,
                    },
                },
                GridTrackKind::Standard,
            ))
        );
        assert_eq!(
            parse_grid_track_with_kind("calc(100% - 320px)", &ctx),
            Some((
                GridTrack::MinMax {
                    min: GridTrackBound::Calc {
                        px: -320.0,
                        pct: 100.0,
                    },
                    max: GridTrackBound::Calc {
                        px: -320.0,
                        pct: 100.0,
                    },
                },
                GridTrackKind::Standard,
            ))
        );
    }
}
