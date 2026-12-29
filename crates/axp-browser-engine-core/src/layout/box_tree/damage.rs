//! Style-change impact classification for incremental layout invalidation.

use std::sync::Arc;

use crate::css::{BorderSide, BorderSideStyle, BorderSides, ComputedStyle, Position};

/// Impact level of a [`ComputedStyle`] transition.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StyleDamage {
    /// Identical styles; no layout, positioning, or paint work required.
    #[default]
    None,
    /// Visual-only change (`color`, `background`, `opacity`, `box-shadow`, etc.).
    ///
    /// Layout geometry is preserved and no box needs to be marked dirty.
    PaintOnly,
    /// Transform or relative offset change that repositions without re-measuring.
    PositionOnly,
    /// Geometry, sizing, flow, font, or box-structure change requiring relayout.
    Layout,
}

impl StyleDamage {
    /// Return `true` when this damage invalidates layout geometry.
    #[must_use]
    pub const fn needs_layout(self) -> bool {
        matches!(self, Self::Layout)
    }

    /// Return `true` when this damage requires repositioning or relayout.
    #[must_use]
    pub const fn needs_reposition(self) -> bool {
        matches!(self, Self::PositionOnly | Self::Layout)
    }

    /// Return `true` when this damage requires repainting.
    #[must_use]
    pub const fn needs_paint(self) -> bool {
        !matches!(self, Self::None)
    }

    /// Combine two damage levels, returning the stronger requirement.
    #[must_use]
    pub const fn merge(self, other: Self) -> Self {
        if (self as u8) >= (other as u8) {
            self
        } else {
            other
        }
    }
}

/// Classify the impact of transitioning a DOM node from `old` to `new` computed style.
///
/// Short-circuits immediately when `old` and `new` point to the same allocation.
#[must_use]
pub fn compute_style_damage(old: &ComputedStyle, new: &ComputedStyle) -> StyleDamage {
    if std::ptr::eq(old, new) {
        return StyleDamage::None;
    }
    if layout_fields_differ(old, new) {
        return StyleDamage::Layout;
    }
    if let Some(inset_damage) = inset_fields_damage(old, new) {
        return inset_damage;
    }
    if transform_fields_differ(old, new) {
        return StyleDamage::PositionOnly;
    }
    if paint_fields_differ(old, new) {
        return StyleDamage::PaintOnly;
    }
    StyleDamage::None
}

fn layout_fields_differ(old: &ComputedStyle, new: &ComputedStyle) -> bool {
    box_model_fields_differ(old, new)
        || typography_layout_fields_differ(old, new)
        || flow_fields_differ(old, new)
        || flex_grid_fields_differ(old, new)
        || rare_fields_differ(old, new)
        || fixed_cb_effect_differs(old, new)
        || calc_size_colors_differ(old, new)
}

fn calc_size_colors_differ(old: &ComputedStyle, new: &ComputedStyle) -> bool {
    const KEYS: &[&str] = &[
        "width",
        "height",
        "min-width",
        "max-width",
        "min-height",
        "max-height",
        "inline-size",
        "block-size",
        "min-inline-size",
        "max-inline-size",
        "min-block-size",
        "max-block-size",
    ];
    let old_m = old.computed_colors.as_deref();
    let new_m = new.computed_colors.as_deref();
    if old_m.is_none() && new_m.is_none() {
        return false;
    }
    KEYS.iter()
        .any(|k| old_m.and_then(|m| m.get(*k)) != new_m.and_then(|m| m.get(*k)))
}

fn fixed_cb_effect_differs(old: &ComputedStyle, new: &ComputedStyle) -> bool {
    let old_cb = old.perspective.is_some()
        || old.has_filter
        || !old.filters.is_empty()
        || !old.backdrop_filters.is_empty()
        || old.contain_paint;
    let new_cb = new.perspective.is_some()
        || new.has_filter
        || !new.filters.is_empty()
        || !new.backdrop_filters.is_empty()
        || new.contain_paint;
    old_cb != new_cb
}

fn box_model_fields_differ(old: &ComputedStyle, new: &ComputedStyle) -> bool {
    old.display != new.display
        || old.display_computed != new.display_computed
        || old.position != new.position
        || old.overflow_x != new.overflow_x
        || old.overflow_y != new.overflow_y
        || old.text_overflow_ellipsis != new.text_overflow_ellipsis
        || old.width != new.width
        || old.height != new.height
        || old.min_width != new.min_width
        || old.max_width != new.max_width
        || old.min_height != new.min_height
        || old.max_height != new.max_height
        || old.margin != new.margin
        || old.margin_lengths != new.margin_lengths
        || old.margin_auto != new.margin_auto
        || old.padding != new.padding
        || old.padding_lengths != new.padding_lengths
        || old.border_width.to_bits() != new.border_width.to_bits()
        || border_sides_layout_differ(&old.border_sides, &new.border_sides)
        || old.border_box_sizing != new.border_box_sizing
        || old.aspect_ratio != new.aspect_ratio
}

fn border_sides_layout_differ(a: &BorderSides, b: &BorderSides) -> bool {
    border_side_layout_differs(&a.top, &b.top)
        || border_side_layout_differs(&a.right, &b.right)
        || border_side_layout_differs(&a.bottom, &b.bottom)
        || border_side_layout_differs(&a.left, &b.left)
}

fn border_side_layout_differs(a: &BorderSide, b: &BorderSide) -> bool {
    let a_collapsed = matches!(a.style, BorderSideStyle::None | BorderSideStyle::Hidden);
    let b_collapsed = matches!(b.style, BorderSideStyle::None | BorderSideStyle::Hidden);
    if a_collapsed != b_collapsed {
        return true;
    }
    if a_collapsed {
        return false;
    }
    a.width.to_bits() != b.width.to_bits()
}

fn typography_layout_fields_differ(old: &ComputedStyle, new: &ComputedStyle) -> bool {
    old.font_size.to_bits() != new.font_size.to_bits()
        || old.root_font_size.to_bits() != new.root_font_size.to_bits()
        || old.font_family != new.font_family
        || old.font_weight != new.font_weight
        || old.font_italic != new.font_italic
        || old.font_stretch.to_bits() != new.font_stretch.to_bits()
        || old.font_variant != new.font_variant
        || old.font_feature_settings != new.font_feature_settings
        || old.line_height != new.line_height
        || old.text_align != new.text_align
        || old.letter_spacing.to_bits() != new.letter_spacing.to_bits()
        || old.word_spacing.to_bits() != new.word_spacing.to_bits()
        || old.text_indent != new.text_indent
        || old.vertical_align != new.vertical_align
        || old.white_space != new.white_space
        || old.text_transform != new.text_transform
        || old.direction != new.direction
        || old.after_ends_with_space != new.after_ends_with_space
}

fn flow_fields_differ(old: &ComputedStyle, new: &ComputedStyle) -> bool {
    old.float != new.float
        || old.clear != new.clear
        || old.writing_mode != new.writing_mode
        || old.unicode_bidi != new.unicode_bidi
        || old.multicol != new.multicol
        || old.table_props != new.table_props
        || old.object_fit != new.object_fit
        || old.object_position != new.object_position
        || old.container_type != new.container_type
        || old.content != new.content
        || old.counter_reset != new.counter_reset
        || old.counter_increment != new.counter_increment
        || old.counter_set != new.counter_set
        || old.list_style_type != new.list_style_type
        || old.list_style_position != new.list_style_position
        || old.quotes != new.quotes
}

fn flex_grid_fields_differ(old: &ComputedStyle, new: &ComputedStyle) -> bool {
    old.flex_direction != new.flex_direction
        || old.flex_wrap != new.flex_wrap
        || old.justify_content != new.justify_content
        || old.align_content != new.align_content
        || old.align_items != new.align_items
        || old.justify_items != new.justify_items
        || old.align_self != new.align_self
        || old.justify_self != new.justify_self
        || old.order != new.order
        || old.flex_grow.to_bits() != new.flex_grow.to_bits()
        || old.flex_shrink.to_bits() != new.flex_shrink.to_bits()
        || old.flex_basis != new.flex_basis
        || old.row_gap.to_bits() != new.row_gap.to_bits()
        || old.column_gap.to_bits() != new.column_gap.to_bits()
        || old.grid_tracks != new.grid_tracks
        || old.grid_auto_rows != new.grid_auto_rows
        || old.grid_auto_columns != new.grid_auto_columns
        || old.grid_auto_flow != new.grid_auto_flow
        || old.grid_template_areas != new.grid_template_areas
        || old.grid_column != new.grid_column
        || old.grid_row != new.grid_row
        || old.grid_area != new.grid_area
}

fn rare_fields_differ(old: &ComputedStyle, new: &ComputedStyle) -> bool {
    match (&old.rare, &new.rare) {
        (None, None) => false,
        (Some(x), Some(y)) => !Arc::ptr_eq(x, y) && x != y,
        _ => true,
    }
}

fn inset_fields_damage(old: &ComputedStyle, new: &ComputedStyle) -> Option<StyleDamage> {
    let changed = old.top != new.top
        || old.right != new.right
        || old.bottom != new.bottom
        || old.left != new.left;
    if !changed {
        return None;
    }
    match old.position {
        Position::Static => None,
        Position::Relative => Some(StyleDamage::PositionOnly),
        Position::Absolute | Position::Fixed | Position::Sticky => Some(StyleDamage::Layout),
    }
}

fn transform_fields_differ(old: &ComputedStyle, new: &ComputedStyle) -> bool {
    old.has_transform != new.has_transform
        || old.transform != new.transform
        || old.transform_ops != new.transform_ops
        || old.transform_origin != new.transform_origin
        || old.transform_style != new.transform_style
}

fn paint_fields_differ(old: &ComputedStyle, new: &ComputedStyle) -> bool {
    old.color != new.color
        || old.background != new.background
        || old.background_gradient != new.background_gradient
        || old.background_layers != new.background_layers
        || old.border_color != new.border_color
        || border_sides_paint_differ(&old.border_sides, &new.border_sides)
        || old.border_radius.to_bits() != new.border_radius.to_bits()
        || old.border_radii != new.border_radii
        || old.outline != new.outline
        || old.opacity.to_bits() != new.opacity.to_bits()
        || old.box_shadow != new.box_shadow
        || old.box_shadows != new.box_shadows
        || old.text_decoration != new.text_decoration
        || old.text_shadows != new.text_shadows
        || old.visibility != new.visibility
        || old.cursor != new.cursor
        || old.z_index != new.z_index
        || paint_effects_differ(old, new)
}

fn border_sides_paint_differ(a: &BorderSides, b: &BorderSides) -> bool {
    a.top.color != b.top.color
        || a.right.color != b.right.color
        || a.bottom.color != b.bottom.color
        || a.left.color != b.left.color
        || a.top.style != b.top.style
        || a.right.style != b.right.style
        || a.bottom.style != b.bottom.style
        || a.left.style != b.left.style
}

fn paint_effects_differ(old: &ComputedStyle, new: &ComputedStyle) -> bool {
    old.pointer_events_none != new.pointer_events_none
        || old.clip_path != new.clip_path
        || old.clip_rect != new.clip_rect
        || old.has_clip_path != new.has_clip_path
        || old.filters != new.filters
        || old.has_filter != new.has_filter
        || old.backdrop_filters != new.backdrop_filters
        || old.mask_image != new.mask_image
        || old.border_image != new.border_image
        || old.list_style_image != new.list_style_image
        || old.computed_colors != new.computed_colors
        || old.webkit_text_security != new.webkit_text_security
        || old.isolation_isolate != new.isolation_isolate
        || old.isolation != new.isolation
        || old.backface_visibility != new.backface_visibility
        || old.mix_blend_mode != new.mix_blend_mode
        || old.scroll_behavior != new.scroll_behavior
        || old.overscroll_behavior != new.overscroll_behavior
        || old.contain_paint != new.contain_paint
        || old.container_name != new.container_name
        || old.animation != new.animation
        || old.transitions != new.transitions
}
