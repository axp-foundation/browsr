//! CSS Grid track-list translation to `taffy::GridTemplateComponent`.

use taffy::prelude::{GridTemplateComponent, MaxTrackSizingFunction, MinTrackSizingFunction};
use taffy::style::{GridTemplateRepetition, RepetitionCount, TrackSizingFunction};
use taffy::style_helpers::{
    auto as taffy_auto, fr as taffy_fr, length as taffy_length, minmax as taffy_minmax,
};

use crate::css::{GridAutoRepeat, GridAutoRepeatKind, GridTrack, GridTrackBound};

pub(super) fn translate_tracks_with_repeat(
    tracks: &[GridTrack],
    auto_repeat: Option<&(usize, GridAutoRepeat)>,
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

fn translate_auto_repeat(repeat: &GridAutoRepeat) -> GridTemplateComponent<String> {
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

fn translate_track(track: GridTrack) -> TrackSizingFunction {
    match track {
        GridTrack::Px(px) => taffy_length(px.max(0.0)),
        GridTrack::Fr(fr) => taffy_fr(fr.max(0.0)),
        GridTrack::Auto => taffy_auto(),
        GridTrack::MinMax { min, max } => taffy_minmax(
            match min {
                GridTrackBound::Px(px) => MinTrackSizingFunction::length(px.max(0.0)),
                GridTrackBound::Percent(p) => MinTrackSizingFunction::percent((p / 100.0).max(0.0)),
                GridTrackBound::Fr(_) | GridTrackBound::Auto => MinTrackSizingFunction::auto(),
            },
            match max {
                GridTrackBound::Px(px) => MaxTrackSizingFunction::length(px.max(0.0)),
                GridTrackBound::Percent(p) => MaxTrackSizingFunction::percent((p / 100.0).max(0.0)),
                GridTrackBound::Fr(fr) => MaxTrackSizingFunction::fr(fr.max(0.0)),
                GridTrackBound::Auto => MaxTrackSizingFunction::auto(),
            },
        ),
    }
}
