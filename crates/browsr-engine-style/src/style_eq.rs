//! Bit-exact hashing and equality comparison for `ComputedStyle` interning.

use std::hash::{Hash, Hasher};

use super::background_props::{hash_background_layers, hash_filters};
use super::border_props::{BorderRadii, BoxShadow, box_shadows_eq_bits, hash_box_shadows};
use super::pseudo_props::{counter_ops_eq_bits, hash_counter_ops};
use super::style_map::FxHasher;
use super::text_props::{FontFeatureSetting, TextShadow};
use super::transform_props::{hash_transform_ops, transform_ops_eq_bits};
use super::transitions::{hash_transitions, transitions_eq_bits};
use super::types::{
    BoxEdges, ComputedStyle, ContainIntrinsicAxis, GradientStop, GridAutoRepeat, GridTrack,
    GridTrackBound, GridTracks, Length, LinearGradient, Transform2D,
};

pub(super) fn hash_computed_style(s: &ComputedStyle) -> u64 {
    let mut h = FxHasher::default();
    hash_box_fields(s, &mut h);
    hash_paint_and_text_fields(s, &mut h);
    hash_flex_grid_fields(s, &mut h);
    h.finish()
}

fn hash_box_fields<H: Hasher>(s: &ComputedStyle, h: &mut H) {
    s.display.hash(h);
    s.display_computed.hash(h);
    s.visibility.hash(h);
    s.opacity.to_bits().hash(h);
    s.position.hash(h);
    s.z_index.hash(h);
    s.pointer_events_none.hash(h);
    s.overflow_x.hash(h);
    s.overflow_y.hash(h);
    s.text_overflow_ellipsis.hash(h);
    hash_length(s.width, h);
    hash_length(s.height, h);
    hash_length(s.min_width, h);
    hash_length(s.max_width, h);
    hash_length(s.min_height, h);
    hash_length(s.max_height, h);
    hash_length(s.top, h);
    hash_length(s.right, h);
    hash_length(s.bottom, h);
    hash_length(s.left, h);
    hash_box_edges(s.margin, h);
    for len in s.margin_lengths {
        hash_length(len, h);
    }
    s.margin_auto.hash(h);
    hash_box_edges(s.padding, h);
    for len in s.padding_lengths {
        hash_length(len, h);
    }
}

fn hash_paint_and_text_fields<H: Hasher>(s: &ComputedStyle, h: &mut H) {
    s.background.hash(h);
    hash_opt_gradient(s.background_gradient.as_ref(), h);
    hash_background_layers(&s.background_layers, h);
    s.background_longhands.hash(h);
    s.object_fit.hash_into(h);
    s.object_position.hash_into(h);
    s.clip_path.hash_into(h);
    s.clip_rect.map(|r| r.map(|v| v.map(f32::to_bits))).hash(h);
    hash_filters(&s.filters, h);
    hash_filters(&s.backdrop_filters, h);
    s.mask_image.is_some().hash(h);
    if let Some(ref m) = s.mask_image {
        m.hash_into(h);
    }
    s.border_image.is_some().hash(h);
    if let Some(ref bi) = s.border_image {
        bi.hash_into(h);
    }
    s.list_style_image.is_some().hash(h);
    if let Some(ref lsi) = s.list_style_image {
        lsi.hash_into(h);
    }
    s.color.hash(h);
    s.computed_colors.hash(h);
    s.border_color.hash(h);
    s.border_width.to_bits().hash(h);
    s.border_sides.hash_into(h);
    s.outline.hash_into(h);
    s.border_radius.to_bits().hash(h);
    s.border_radii.hash_into(h);
    hash_opt_box_shadow(s.box_shadow, h);
    hash_box_shadows(&s.box_shadows, h);
    s.font_size.to_bits().hash(h);
    s.root_font_size.to_bits().hash(h);
    s.font_family.hash(h);
    s.font_weight.hash(h);
    s.font_italic.hash(h);
    s.font_stretch.to_bits().hash(h);
    s.font_variant.hash_into(h);
    FontFeatureSetting::hash_slice(&s.font_feature_settings, h);
    s.line_height.hash_into(h);
    s.text_align.hash_into(h);
    s.letter_spacing.to_bits().hash(h);
    s.word_spacing.to_bits().hash(h);
    hash_length(s.text_indent, h);
    s.text_decoration.hash_into(h);
    s.vertical_align.hash_into(h);
    TextShadow::hash_slice(&s.text_shadows, h);
    s.white_space.hash(h);
    s.direction.hash(h);
    s.float.hash(h);
    s.clear.hash_into(h);
    s.writing_mode.hash_into(h);
    s.unicode_bidi.hash_into(h);
    s.multicol.is_some().hash(h);
    if let Some(ref mc) = s.multicol {
        mc.hash_into(h);
    }
    s.text_transform.hash(h);
    s.cursor.hash(h);
    s.webkit_text_security.hash(h);
    s.interpolate_size_allow_keywords.hash(h);
    s.border_box_sizing.hash(h);
    s.stretch_size_flags.hash(h);
    s.intrinsic_size_flags.hash(h);
    s.after_ends_with_space.hash(h);
    s.isolation_isolate.hash(h);
    s.has_transform.hash(h);
    hash_transform(s.transform, h);
    hash_transform_ops(&s.transform_ops, h);
    s.transform_origin.hash_into(h);
    s.transform_style.hash_into(h);
    s.perspective.map(f32::to_bits).hash(h);
    s.backface_visibility.hash_into(h);
    s.mix_blend_mode.hash_into(h);
    s.isolation.hash_into(h);
    s.scroll_behavior.hash_into(h);
    s.overscroll_behavior.hash_into(h);
    s.has_filter.hash(h);
    s.has_clip_path.hash(h);
    s.contain_paint.hash(h);
    s.contain_size.hash(h);
    s.content_visibility.hash(h);
    hash_contain_axis(s.contain_intrinsic_width, h);
    hash_contain_axis(s.contain_intrinsic_height, h);
}

fn hash_flex_grid_fields<H: Hasher>(s: &ComputedStyle, h: &mut H) {
    s.flex_direction.hash(h);
    s.flex_wrap.hash(h);
    s.justify_content.hash(h);
    s.align_items.hash(h);
    s.align_content.hash(h);
    s.justify_items.hash(h);
    s.align_self.hash(h);
    s.justify_self.hash(h);
    s.order.hash(h);
    s.aspect_ratio.map(|r| (r.ratio.to_bits(), r.auto)).hash(h);
    s.flex_grow.to_bits().hash(h);
    s.flex_shrink.to_bits().hash(h);
    hash_length(s.flex_basis, h);
    s.row_gap.to_bits().hash(h);
    s.row_gap_is_normal.hash(h);
    s.column_gap.to_bits().hash(h);
    s.column_gap_is_normal.hash(h);
    hash_opt_grid_tracks(s.grid_tracks.as_deref(), h);
    hash_grid_track_slice(&s.grid_auto_rows, h);
    hash_grid_track_slice(&s.grid_auto_columns, h);
    s.grid_auto_flow.hash_into(h);
    s.grid_template_areas.is_some().hash(h);
    if let Some(ref areas) = s.grid_template_areas {
        areas.hash_into(h);
    }
    s.grid_column.hash(h);
    s.grid_row.hash(h);
    s.grid_area.hash(h);
    s.grid_named_lines.hash(h);
    s.table_props.hash_into(h);
    s.container_type.hash(h);
    s.container_name.hash(h);
    s.animation.is_some().hash(h);
    if let Some(ref anim) = s.animation {
        anim.hash_into(h);
    }
    hash_transitions(&s.transitions, h);
    s.content.hash_into(h);
    hash_counter_ops(&s.counter_reset, h);
    hash_counter_ops(&s.counter_increment, h);
    hash_counter_ops(&s.counter_set, h);
    s.list_style_type.hash_into(h);
    s.list_style_position.hash_into(h);
    s.quotes.hash_into(h);
    super::rare_style::hash_rare(s.rare.as_deref(), h);
}

fn hash_contain_axis<H: Hasher>(axis: ContainIntrinsicAxis, h: &mut H) {
    match axis {
        ContainIntrinsicAxis::None => 0u8.hash(h),
        ContainIntrinsicAxis::Px(px) => {
            1u8.hash(h);
            px.to_bits().hash(h);
        }
        ContainIntrinsicAxis::AutoPx(px) => {
            2u8.hash(h);
            px.to_bits().hash(h);
        }
    }
}

fn contain_axis_eq_bits(a: ContainIntrinsicAxis, b: ContainIntrinsicAxis) -> bool {
    match (a, b) {
        (ContainIntrinsicAxis::None, ContainIntrinsicAxis::None) => true,
        (ContainIntrinsicAxis::Px(x), ContainIntrinsicAxis::Px(y))
        | (ContainIntrinsicAxis::AutoPx(x), ContainIntrinsicAxis::AutoPx(y)) => {
            x.to_bits() == y.to_bits()
        }
        _ => false,
    }
}

fn hash_length<H: Hasher>(len: Length, h: &mut H) {
    match len {
        Length::Auto => 0u8.hash(h),
        Length::Px(px) => {
            1u8.hash(h);
            px.to_bits().hash(h);
        }
        Length::Percent(pct) => {
            2u8.hash(h);
            pct.to_bits().hash(h);
        }
        Length::Calc { px, pct } => {
            3u8.hash(h);
            px.to_bits().hash(h);
            pct.to_bits().hash(h);
        }
        Length::Vw(v) => {
            4u8.hash(h);
            v.to_bits().hash(h);
        }
        Length::Vh(v) => {
            5u8.hash(h);
            v.to_bits().hash(h);
        }
        Length::Vmin(v) => {
            6u8.hash(h);
            v.to_bits().hash(h);
        }
        Length::Vmax(v) => {
            7u8.hash(h);
            v.to_bits().hash(h);
        }
        Length::Math(id) => {
            8u8.hash(h);
            id.hash(h);
        }
        Length::MinContent => 9u8.hash(h),
        Length::MaxContent => 10u8.hash(h),
        Length::FitContent(bound) => {
            11u8.hash(h);
            bound.hash(h);
        }
    }
}

fn hash_box_edges<H: Hasher>(edges: BoxEdges, h: &mut H) {
    edges.top.to_bits().hash(h);
    edges.right.to_bits().hash(h);
    edges.bottom.to_bits().hash(h);
    edges.left.to_bits().hash(h);
}

fn hash_opt_box_shadow<H: Hasher>(shadow: Option<BoxShadow>, h: &mut H) {
    match shadow {
        None => 0u8.hash(h),
        Some(s) => {
            1u8.hash(h);
            s.hash_into(h);
        }
    }
}

fn hash_opt_gradient<H: Hasher>(grad: Option<&LinearGradient>, h: &mut H) {
    match grad {
        None => 0u8.hash(h),
        Some(g) => {
            1u8.hash(h);
            g.angle_deg.to_bits().hash(h);
            g.direction_keyword.hash(h);
            g.color_interpolation.hash(h);
            g.stops.len().hash(h);
            for stop in &g.stops {
                stop.color.hash(h);
                stop.position.to_bits().hash(h);
            }
        }
    }
}

fn hash_transform<H: Hasher>(tf: Transform2D, h: &mut H) {
    tf.translate_x.to_bits().hash(h);
    tf.translate_pct_x.to_bits().hash(h);
    tf.translate_pct_y.to_bits().hash(h);
    tf.translate_y.to_bits().hash(h);
    tf.scale_x.to_bits().hash(h);
    tf.scale_y.to_bits().hash(h);
}

fn hash_opt_grid_tracks<H: Hasher>(tracks: Option<&GridTracks>, h: &mut H) {
    match tracks {
        None => 0u8.hash(h),
        Some(gt) => {
            1u8.hash(h);
            hash_grid_track_slice(&gt.columns, h);
            hash_grid_track_slice(&gt.rows, h);
            hash_opt_auto_repeat(gt.columns_auto_repeat.as_ref(), h);
            hash_opt_auto_repeat(gt.rows_auto_repeat.as_ref(), h);
            match &gt.col_template {
                None => 0u8.hash(h),
                Some(t) => {
                    1u8.hash(h);
                    t.hash_into(h);
                }
            }
            match &gt.row_template {
                None => 0u8.hash(h),
                Some(t) => {
                    1u8.hash(h);
                    t.hash_into(h);
                }
            }
        }
    }
}

fn hash_opt_auto_repeat<H: Hasher>(rep: Option<&(usize, GridAutoRepeat)>, h: &mut H) {
    match rep {
        None => 0u8.hash(h),
        Some((idx, ar)) => {
            1u8.hash(h);
            idx.hash(h);
            ar.kind.hash(h);
            hash_grid_track_slice(&ar.tracks, h);
        }
    }
}

fn hash_grid_track_bound<H: Hasher>(bound: GridTrackBound, h: &mut H) {
    match bound {
        GridTrackBound::Px(px) => {
            0u8.hash(h);
            px.to_bits().hash(h);
        }
        GridTrackBound::Percent(pct) => {
            1u8.hash(h);
            pct.to_bits().hash(h);
        }
        GridTrackBound::Fr(fr) => {
            2u8.hash(h);
            fr.to_bits().hash(h);
        }
        GridTrackBound::Calc { px, pct } => {
            4u8.hash(h);
            px.to_bits().hash(h);
            pct.to_bits().hash(h);
        }
        GridTrackBound::Auto => 3u8.hash(h),
    }
}

fn hash_grid_track_slice<H: Hasher>(tracks: &[GridTrack], h: &mut H) {
    tracks.len().hash(h);
    for track in tracks {
        match *track {
            GridTrack::Px(px) => {
                0u8.hash(h);
                px.to_bits().hash(h);
            }
            GridTrack::Fr(fr) => {
                1u8.hash(h);
                fr.to_bits().hash(h);
            }
            GridTrack::Auto => 2u8.hash(h),
            GridTrack::MinMax { min, max } => {
                3u8.hash(h);
                hash_grid_track_bound(min, h);
                hash_grid_track_bound(max, h);
            }
        }
    }
}

/// Compare two computed styles for bitwise equality across box, paint, text, flex, and grid fields.
pub fn style_eq_bits(a: &ComputedStyle, b: &ComputedStyle) -> bool {
    box_fields_eq(a, b) && paint_and_text_fields_eq(a, b) && flex_grid_fields_eq(a, b)
}

fn box_fields_eq(a: &ComputedStyle, b: &ComputedStyle) -> bool {
    a.display == b.display
        && a.display_computed == b.display_computed
        && a.visibility == b.visibility
        && a.opacity.to_bits() == b.opacity.to_bits()
        && a.position == b.position
        && a.z_index == b.z_index
        && a.pointer_events_none == b.pointer_events_none
        && a.overflow_x == b.overflow_x
        && a.overflow_y == b.overflow_y
        && a.text_overflow_ellipsis == b.text_overflow_ellipsis
        && length_eq_bits(a.width, b.width)
        && length_eq_bits(a.height, b.height)
        && length_eq_bits(a.min_width, b.min_width)
        && length_eq_bits(a.max_width, b.max_width)
        && length_eq_bits(a.min_height, b.min_height)
        && length_eq_bits(a.max_height, b.max_height)
        && length_eq_bits(a.top, b.top)
        && length_eq_bits(a.right, b.right)
        && length_eq_bits(a.bottom, b.bottom)
        && length_eq_bits(a.left, b.left)
        && box_edges_eq_bits(a.margin, b.margin)
        && a.margin_lengths
            .iter()
            .zip(b.margin_lengths.iter())
            .all(|(&x, &y)| length_eq_bits(x, y))
        && a.margin_auto == b.margin_auto
        && box_edges_eq_bits(a.padding, b.padding)
        && a.padding_lengths
            .iter()
            .zip(b.padding_lengths.iter())
            .all(|(&x, &y)| length_eq_bits(x, y))
}

fn paint_and_text_fields_eq(a: &ComputedStyle, b: &ComputedStyle) -> bool {
    a.background == b.background
        && opt_gradient_eq_bits(
            a.background_gradient.as_ref(),
            b.background_gradient.as_ref(),
        )
        && a.background_layers == b.background_layers
        && a.background_longhands == b.background_longhands
        && a.object_fit == b.object_fit
        && a.object_position == b.object_position
        && a.clip_path == b.clip_path
        && a.clip_rect.map(|r| r.map(|v| v.map(f32::to_bits)))
            == b.clip_rect.map(|r| r.map(|v| v.map(f32::to_bits)))
        && a.filters == b.filters
        && a.backdrop_filters == b.backdrop_filters
        && a.mask_image == b.mask_image
        && a.border_image == b.border_image
        && a.list_style_image == b.list_style_image
        && a.color == b.color
        && a.computed_colors == b.computed_colors
        && a.border_color == b.border_color
        && a.border_width.to_bits() == b.border_width.to_bits()
        && a.border_sides.eq_bits(&b.border_sides)
        && a.outline.eq_bits(&b.outline)
        && a.border_radius.to_bits() == b.border_radius.to_bits()
        && border_radii_eq_bits(a.border_radii, b.border_radii)
        && opt_box_shadow_eq_bits(a.box_shadow, b.box_shadow)
        && box_shadows_eq_bits(&a.box_shadows, &b.box_shadows)
        && a.font_size.to_bits() == b.font_size.to_bits()
        && a.root_font_size.to_bits() == b.root_font_size.to_bits()
        && a.font_family == b.font_family
        && a.font_weight == b.font_weight
        && a.font_italic == b.font_italic
        && a.font_stretch.to_bits() == b.font_stretch.to_bits()
        && a.font_variant == b.font_variant
        && a.font_feature_settings == b.font_feature_settings
        && a.line_height == b.line_height
        && a.text_align == b.text_align
        && a.letter_spacing.to_bits() == b.letter_spacing.to_bits()
        && a.word_spacing.to_bits() == b.word_spacing.to_bits()
        && length_eq_bits(a.text_indent, b.text_indent)
        && a.text_decoration == b.text_decoration
        && a.vertical_align == b.vertical_align
        && a.text_shadows == b.text_shadows
        && a.white_space == b.white_space
        && a.direction == b.direction
        && a.float == b.float
        && a.clear == b.clear
        && a.writing_mode == b.writing_mode
        && a.unicode_bidi == b.unicode_bidi
        && opt_multicol_eq_bits(a.multicol.as_deref(), b.multicol.as_deref())
        && a.text_transform == b.text_transform
        && a.cursor == b.cursor
        && a.webkit_text_security == b.webkit_text_security
        && a.interpolate_size_allow_keywords == b.interpolate_size_allow_keywords
        && a.border_box_sizing == b.border_box_sizing
        && a.stretch_size_flags == b.stretch_size_flags
        && a.intrinsic_size_flags == b.intrinsic_size_flags
        && a.after_ends_with_space == b.after_ends_with_space
        && a.isolation_isolate == b.isolation_isolate
        && a.has_transform == b.has_transform
        && transform_eq_bits(a.transform, b.transform)
        && transform_ops_eq_bits(&a.transform_ops, &b.transform_ops)
        && a.transform_origin.eq_bits(&b.transform_origin)
        && a.transform_style == b.transform_style
        && a.perspective.map(f32::to_bits) == b.perspective.map(f32::to_bits)
        && a.backface_visibility == b.backface_visibility
        && a.mix_blend_mode == b.mix_blend_mode
        && a.isolation == b.isolation
        && a.scroll_behavior == b.scroll_behavior
        && a.overscroll_behavior == b.overscroll_behavior
        && a.has_filter == b.has_filter
        && a.has_clip_path == b.has_clip_path
        && a.contain_paint == b.contain_paint
        && a.contain_size == b.contain_size
        && a.content_visibility == b.content_visibility
        && contain_axis_eq_bits(a.contain_intrinsic_width, b.contain_intrinsic_width)
        && contain_axis_eq_bits(a.contain_intrinsic_height, b.contain_intrinsic_height)
}

fn flex_grid_fields_eq(a: &ComputedStyle, b: &ComputedStyle) -> bool {
    a.flex_direction == b.flex_direction
        && a.flex_wrap == b.flex_wrap
        && a.justify_content == b.justify_content
        && a.align_items == b.align_items
        && a.align_content == b.align_content
        && a.justify_items == b.justify_items
        && a.align_self == b.align_self
        && a.justify_self == b.justify_self
        && a.order == b.order
        && a.aspect_ratio == b.aspect_ratio
        && a.flex_grow.to_bits() == b.flex_grow.to_bits()
        && a.flex_shrink.to_bits() == b.flex_shrink.to_bits()
        && length_eq_bits(a.flex_basis, b.flex_basis)
        && a.row_gap.to_bits() == b.row_gap.to_bits()
        && a.row_gap_is_normal == b.row_gap_is_normal
        && a.column_gap.to_bits() == b.column_gap.to_bits()
        && a.column_gap_is_normal == b.column_gap_is_normal
        && opt_grid_tracks_eq_bits(a.grid_tracks.as_deref(), b.grid_tracks.as_deref())
        && grid_track_slice_eq_bits(&a.grid_auto_rows, &b.grid_auto_rows)
        && grid_track_slice_eq_bits(&a.grid_auto_columns, &b.grid_auto_columns)
        && a.grid_auto_flow == b.grid_auto_flow
        && a.grid_template_areas == b.grid_template_areas
        && a.grid_column == b.grid_column
        && a.grid_row == b.grid_row
        && a.grid_area == b.grid_area
        && a.grid_named_lines == b.grid_named_lines
        && a.table_props.eq_bits(&b.table_props)
        && a.container_type == b.container_type
        && a.container_name == b.container_name
        && match (a.animation.as_deref(), b.animation.as_deref()) {
            (None, None) => true,
            (Some(x), Some(y)) => x.eq_bits(y),
            _ => false,
        }
        && transitions_eq_bits(&a.transitions, &b.transitions)
        && a.content.eq_bits(&b.content)
        && counter_ops_eq_bits(&a.counter_reset, &b.counter_reset)
        && counter_ops_eq_bits(&a.counter_increment, &b.counter_increment)
        && counter_ops_eq_bits(&a.counter_set, &b.counter_set)
        && a.list_style_type.eq_bits(&b.list_style_type)
        && super::rare_style::rare_eq_bits(a.rare.as_ref(), b.rare.as_ref())
        && a.list_style_position.eq_bits(&b.list_style_position)
        && a.quotes.eq_bits(&b.quotes)
}

fn length_eq_bits(a: Length, b: Length) -> bool {
    match (a, b) {
        (Length::Auto, Length::Auto) => true,
        (Length::Px(x), Length::Px(y))
        | (Length::Percent(x), Length::Percent(y))
        | (Length::Vw(x), Length::Vw(y))
        | (Length::Vh(x), Length::Vh(y))
        | (Length::Vmin(x), Length::Vmin(y))
        | (Length::Vmax(x), Length::Vmax(y)) => x.to_bits() == y.to_bits(),
        (Length::Calc { px: ax, pct: ap }, Length::Calc { px: bx, pct: bp }) => {
            ax.to_bits() == bx.to_bits() && ap.to_bits() == bp.to_bits()
        }
        (Length::Math(a), Length::Math(b)) => a == b,
        (Length::MinContent, Length::MinContent) | (Length::MaxContent, Length::MaxContent) => true,
        (Length::FitContent(a), Length::FitContent(b)) => a == b,
        _ => false,
    }
}

fn box_edges_eq_bits(a: BoxEdges, b: BoxEdges) -> bool {
    a.top.to_bits() == b.top.to_bits()
        && a.right.to_bits() == b.right.to_bits()
        && a.bottom.to_bits() == b.bottom.to_bits()
        && a.left.to_bits() == b.left.to_bits()
}

fn border_radii_eq_bits(a: BorderRadii, b: BorderRadii) -> bool {
    a.eq_bits(&b)
}

fn opt_box_shadow_eq_bits(a: Option<BoxShadow>, b: Option<BoxShadow>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => x.eq_bits(&y),
        _ => false,
    }
}

fn opt_gradient_eq_bits(a: Option<&LinearGradient>, b: Option<&LinearGradient>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => {
            x.angle_deg.to_bits() == y.angle_deg.to_bits()
                && x.direction_keyword == y.direction_keyword
                && x.color_interpolation == y.color_interpolation
                && x.stops.len() == y.stops.len()
                && x.stops
                    .iter()
                    .zip(&y.stops)
                    .all(|(s1, s2)| gradient_stop_eq_bits(*s1, *s2))
        }
        _ => false,
    }
}

fn gradient_stop_eq_bits(a: GradientStop, b: GradientStop) -> bool {
    a.color == b.color && a.position.to_bits() == b.position.to_bits()
}

fn transform_eq_bits(a: Transform2D, b: Transform2D) -> bool {
    a.translate_x.to_bits() == b.translate_x.to_bits()
        && a.translate_pct_x.to_bits() == b.translate_pct_x.to_bits()
        && a.translate_pct_y.to_bits() == b.translate_pct_y.to_bits()
        && a.translate_y.to_bits() == b.translate_y.to_bits()
        && a.scale_x.to_bits() == b.scale_x.to_bits()
        && a.scale_y.to_bits() == b.scale_y.to_bits()
}

fn opt_multicol_eq_bits(
    a: Option<&super::writing_bidi::MulticolSpec>,
    b: Option<&super::writing_bidi::MulticolSpec>,
) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => x.eq_bits(y),
        _ => false,
    }
}

fn opt_grid_tracks_eq_bits(a: Option<&GridTracks>, b: Option<&GridTracks>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => {
            grid_track_slice_eq_bits(&x.columns, &y.columns)
                && grid_track_slice_eq_bits(&x.rows, &y.rows)
                && opt_auto_repeat_eq_bits(
                    x.columns_auto_repeat.as_ref(),
                    y.columns_auto_repeat.as_ref(),
                )
                && opt_auto_repeat_eq_bits(x.rows_auto_repeat.as_ref(), y.rows_auto_repeat.as_ref())
                && match (&x.col_template, &y.col_template) {
                    (None, None) => true,
                    (Some(a), Some(b)) => a.eq_bits(b),
                    _ => false,
                }
                && match (&x.row_template, &y.row_template) {
                    (None, None) => true,
                    (Some(a), Some(b)) => a.eq_bits(b),
                    _ => false,
                }
        }
        _ => false,
    }
}

fn opt_auto_repeat_eq_bits(
    a: Option<&(usize, GridAutoRepeat)>,
    b: Option<&(usize, GridAutoRepeat)>,
) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some((ai, aa)), Some((bi, bb))) => {
            ai == bi && aa.kind == bb.kind && grid_track_slice_eq_bits(&aa.tracks, &bb.tracks)
        }
        _ => false,
    }
}

fn grid_track_bound_eq_bits(a: GridTrackBound, b: GridTrackBound) -> bool {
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

fn grid_track_slice_eq_bits(a: &[GridTrack], b: &[GridTrack]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| match (*x, *y) {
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
            ) => grid_track_bound_eq_bits(amin, bmin) && grid_track_bound_eq_bits(amax, bmax),
            _ => false,
        })
}
