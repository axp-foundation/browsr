//! CSS Grid track-list translation to `taffy::GridTemplateComponent`, deferred auto-repeat
//! expansion, and named grid line placement resolution.

use taffy::prelude::{
    GridTemplateComponent, MaxTrackSizingFunction, MinTrackSizingFunction, RepetitionCount,
};
use taffy::style::{GridTemplateRepetition, TrackSizingFunction};
use taffy::style_helpers::{
    auto as taffy_auto, fr as taffy_fr, length as taffy_length, minmax as taffy_minmax,
};

use crate::css::{
    ComputedStyle, ExpandedGridTracks, GridAutoRepeatKind, GridBoundKeyword, GridTrack,
    GridTrackBound, GridTrackKind, GridTrackTemplate, Length, kind_at,
};

pub(super) fn translate_tracks_with_repeat(
    tracks: &[GridTrack],
    auto_repeat: Option<&(usize, crate::css::GridAutoRepeat)>,
) -> Vec<GridTemplateComponent<String>> {
    let mut out = Vec::with_capacity(tracks.len() + usize::from(auto_repeat.is_some()));
    for (idx, track) in tracks.iter().enumerate() {
        if let Some((insert_idx, repeat)) = auto_repeat
            && idx == *insert_idx
        {
            out.push(translate_auto_repeat(repeat));
        }
        out.push(GridTemplateComponent::Single(translate_track(*track)));
    }
    if let Some((insert_idx, repeat)) = auto_repeat
        && *insert_idx >= tracks.len()
    {
        out.push(translate_auto_repeat(repeat));
    }
    out
}

fn translate_auto_repeat(repeat: &crate::css::GridAutoRepeat) -> GridTemplateComponent<String> {
    let count = match repeat.kind {
        GridAutoRepeatKind::AutoFill => RepetitionCount::AutoFill,
        GridAutoRepeatKind::AutoFit => RepetitionCount::AutoFit,
    };
    let tracks = repeat.tracks.iter().copied().map(translate_track).collect();
    GridTemplateComponent::Repeat(GridTemplateRepetition {
        count,
        tracks,
        line_names: Vec::new(),
    })
}

/// Expand a grid container's explicit track template against its final cascaded size and gap.
#[allow(dead_code)]
pub(super) fn expand_grid_axis(style: &ComputedStyle, is_col: bool) -> ExpandedGridTracks {
    let tpl = style.grid_tracks.as_deref().and_then(|gt| {
        if is_col {
            gt.col_template.as_ref()
        } else {
            gt.row_template.as_ref()
        }
    });
    let avail = match if is_col { style.width } else { style.height } {
        Length::Px(px) if px.is_finite() && px >= 0.0 => Some(px),
        _ => None,
    };
    let gap = if is_col {
        style.column_gap
    } else {
        style.row_gap
    }
    .max(0.0);
    if let Some(template) = tpl {
        return template.expand_for_space(avail, gap);
    }
    let tracks = if is_col {
        style.grid_template_columns()
    } else {
        style.grid_template_rows()
    };
    ExpandedGridTracks {
        auto_fit_flags: vec![false; tracks.len()],
        kinds: Vec::new(),
        line_names: vec![Vec::new(); tracks.len().saturating_add(1)],
        tracks: tracks.to_vec(),
    }
}

#[allow(dead_code)]
fn translate_template(tpl: &GridTrackTemplate) -> Vec<GridTemplateComponent<String>> {
    let Some(rep) = tpl.auto_repeat.as_ref() else {
        return translate_tracks_with_kinds(&tpl.tracks, &tpl.kinds);
    };
    let insert_at = rep.insert_at.min(tpl.tracks.len());
    let mut out = translate_tracks_with_kinds(
        &tpl.tracks[..insert_at],
        &tpl.kinds[..tpl.kinds.len().min(insert_at)],
    );
    out.push(GridTemplateComponent::Repeat(GridTemplateRepetition {
        count: if rep.is_auto_fit {
            RepetitionCount::AutoFit
        } else {
            RepetitionCount::AutoFill
        },
        tracks: rep
            .tracks
            .iter()
            .copied()
            .enumerate()
            .map(|(i, t)| translate_track_with_kind(t, kind_at(&rep.kinds, i)))
            .collect(),
        line_names: Vec::new(),
    }));
    let tail_kinds = tpl.kinds.get(insert_at..).unwrap_or(&[]);
    out.extend(translate_tracks_with_kinds(
        &tpl.tracks[insert_at..],
        tail_kinds,
    ));
    out
}

/// Return whether `style` is a floated or inline grid container with automatic width.
#[allow(dead_code)]
pub(super) fn is_shrink_to_fit_grid(style: &ComputedStyle) -> bool {
    style.display == crate::css::Display::Grid
        && (style.float != crate::css::Float::None
            || style.display_computed.as_deref() == Some("inline-grid"))
        && style.width == Length::Auto
        && style.intrinsic_size_for(0) == ComputedStyle::INTRINSIC_NONE
}

#[allow(dead_code)]
pub(super) fn translate_tracks(tracks: &[GridTrack]) -> Vec<GridTemplateComponent<String>> {
    translate_tracks_with_kinds(tracks, &[])
}

#[allow(dead_code)]
pub(super) fn translate_tracks_with_kinds(
    tracks: &[GridTrack],
    kinds: &[GridTrackKind],
) -> Vec<GridTemplateComponent<String>> {
    tracks
        .iter()
        .copied()
        .enumerate()
        .map(|(i, track)| {
            GridTemplateComponent::Single(translate_track_with_kind(track, kind_at(kinds, i)))
        })
        .collect()
}

pub(super) fn translate_track(track: GridTrack) -> TrackSizingFunction {
    match track {
        GridTrack::Px(px) => taffy_length(px.max(0.0)),
        GridTrack::Fr(fr) => taffy_fr(fr.max(0.0)),
        GridTrack::Auto => taffy_auto(),
        GridTrack::MinMax { min, max } => {
            taffy_minmax(translate_min_bound(min), translate_max_bound(max))
        }
    }
}

fn translate_track_with_kind(track: GridTrack, kind: GridTrackKind) -> TrackSizingFunction {
    match kind {
        GridTrackKind::Standard => translate_track(track),
        GridTrackKind::MinContent => taffy_minmax(
            MinTrackSizingFunction::min_content(),
            MaxTrackSizingFunction::min_content(),
        ),
        GridTrackKind::MaxContent => taffy_minmax(
            MinTrackSizingFunction::max_content(),
            MaxTrackSizingFunction::max_content(),
        ),
        GridTrackKind::FitContentPx(px) => taffy_minmax(
            MinTrackSizingFunction::auto(),
            MaxTrackSizingFunction::fit_content_px(px.max(0.0)),
        ),
        GridTrackKind::FitContentPercent(p) => taffy_minmax(
            MinTrackSizingFunction::auto(),
            MaxTrackSizingFunction::fit_content_percent((p / 100.0).max(0.0)),
        ),
        GridTrackKind::MinMaxIntrinsic { min, max } => match track {
            GridTrack::MinMax {
                min: min_b,
                max: max_b,
            } => taffy_minmax(
                match min {
                    Some(GridBoundKeyword::MinContent) => MinTrackSizingFunction::min_content(),
                    Some(GridBoundKeyword::MaxContent) => MinTrackSizingFunction::max_content(),
                    None => translate_min_bound(min_b),
                },
                match max {
                    Some(GridBoundKeyword::MinContent) => MaxTrackSizingFunction::min_content(),
                    Some(GridBoundKeyword::MaxContent) => MaxTrackSizingFunction::max_content(),
                    None => translate_max_bound(max_b),
                },
            ),
            other => translate_track(other),
        },
    }
}

fn translate_min_bound(min: GridTrackBound) -> MinTrackSizingFunction {
    match min {
        GridTrackBound::Px(px) => MinTrackSizingFunction::length(px.max(0.0)),
        GridTrackBound::Percent(p) => MinTrackSizingFunction::percent((p / 100.0).max(0.0)),
        GridTrackBound::Fr(_) | GridTrackBound::Auto => MinTrackSizingFunction::auto(),
    }
}

fn translate_max_bound(max: GridTrackBound) -> MaxTrackSizingFunction {
    match max {
        GridTrackBound::Px(px) => MaxTrackSizingFunction::length(px.max(0.0)),
        GridTrackBound::Percent(p) => MaxTrackSizingFunction::percent((p / 100.0).max(0.0)),
        GridTrackBound::Fr(fr) => MaxTrackSizingFunction::fr(fr.max(0.0)),
        GridTrackBound::Auto => MaxTrackSizingFunction::auto(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::TestGridAutoRepeat as GridAutoRepeat;

    #[test]
    fn translate_template_emits_native_auto_fit_repeat() {
        let tpl = GridTrackTemplate {
            tracks: vec![GridTrack::Px(10.0), GridTrack::Fr(1.0)],
            kinds: Vec::new(),
            line_names: vec![Vec::new(); 3],
            auto_repeat: Some(GridAutoRepeat {
                insert_at: 1,
                is_auto_fit: true,
                tracks: vec![GridTrack::Px(30.0)],
                kinds: Vec::new(),
                line_names: vec![Vec::new(); 2],
                trailing_line_names: Vec::new(),
            }),
        };
        let translated = translate_template(&tpl);
        assert_eq!(translated.len(), 3);
        assert!(matches!(translated[0], GridTemplateComponent::Single(_)));
        assert!(matches!(
            &translated[1],
            GridTemplateComponent::Repeat(r) if r.count == RepetitionCount::AutoFit && r.tracks.len() == 1
        ));
        assert!(matches!(translated[2], GridTemplateComponent::Single(_)));
    }

    #[test]
    fn translate_tracks_with_kinds_preserves_intrinsic_and_fit_content() {
        let tracks = [
            GridTrack::Auto,
            GridTrack::Auto,
            GridTrack::Auto,
            GridTrack::Auto,
            GridTrack::MinMax {
                min: GridTrackBound::Auto,
                max: GridTrackBound::Fr(1.0),
            },
        ];
        let kinds = [
            GridTrackKind::MinContent,
            GridTrackKind::MaxContent,
            GridTrackKind::FitContentPx(120.0),
            GridTrackKind::FitContentPercent(40.0),
            GridTrackKind::MinMaxIntrinsic {
                min: Some(GridBoundKeyword::MinContent),
                max: None,
            },
        ];
        let out = translate_tracks_with_kinds(&tracks, &kinds);
        assert_eq!(out.len(), 5);
        assert_eq!(
            out[0],
            GridTemplateComponent::Single(taffy_minmax(
                MinTrackSizingFunction::min_content(),
                MaxTrackSizingFunction::min_content(),
            ))
        );
        assert_eq!(
            out[1],
            GridTemplateComponent::Single(taffy_minmax(
                MinTrackSizingFunction::max_content(),
                MaxTrackSizingFunction::max_content(),
            ))
        );
        assert_eq!(
            out[2],
            GridTemplateComponent::Single(taffy_minmax(
                MinTrackSizingFunction::auto(),
                MaxTrackSizingFunction::fit_content_px(120.0),
            ))
        );
        assert_eq!(
            out[3],
            GridTemplateComponent::Single(taffy_minmax(
                MinTrackSizingFunction::auto(),
                MaxTrackSizingFunction::fit_content_percent(0.4),
            ))
        );
        assert_eq!(
            out[4],
            GridTemplateComponent::Single(taffy_minmax(
                MinTrackSizingFunction::min_content(),
                MaxTrackSizingFunction::fr(1.0),
            ))
        );
    }
}
