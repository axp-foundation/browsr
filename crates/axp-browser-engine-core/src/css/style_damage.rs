//! Box-tree invalidation checks for incremental CSS restyle and layout reuse.

use super::StyleMap;
use super::incremental::needs_reposition_damage;
use super::pseudo_cascade::PseudoStyleMap;
use super::pseudo_props::PseudoElementKind;
use super::types::{ComputedStyle, Overflow};

/// Return `true` when every property that decides box-tree structure is unchanged
/// between `old` and `new`.
///
/// Properties checked:
/// - `display` (`display`, `display_computed`)
/// - `position`
/// - `float`
/// - `column-*` (`multicol`)
/// - `writing-mode` (`writing_mode`)
/// - `list-style` (`list_style_type`, `list_style_position`, `list_style_image`)
/// - `content`
#[must_use]
pub(crate) fn box_tree_properties_unchanged(old: &ComputedStyle, new: &ComputedStyle) -> bool {
    if std::ptr::eq(old, new) {
        return true;
    }
    // display
    old.display == new.display
        && old.display_computed == new.display_computed
        // position
        && old.position == new.position
        // float
        && old.float == new.float
        // column-*
        && old.multicol == new.multicol
        // writing-mode
        && old.writing_mode == new.writing_mode
        // list-style
        && old.list_style_type == new.list_style_type
        && old.list_style_position == new.list_style_position
        && old.list_style_image == new.list_style_image
        // content
        && old.content == new.content
        // overflow BFC state (`classify_element` sets `is_bfc` for non-visible overflow)
        && ((old.overflow_x != Overflow::Visible || old.overflow_y != Overflow::Visible)
            == (new.overflow_x != Overflow::Visible || new.overflow_y != Overflow::Visible))
}

/// Add the elements of `new` that need a new place or size after `old` to `dirty`.
///
/// Return whether the boxes themselves differ.
pub(crate) fn damage_between(old: &StyleMap, new: &StyleMap, dirty: &mut Vec<u32>) -> bool {
    let mut is_changed = old.len() != new.len();
    for (slot, style) in new.iter() {
        let Some(before) = old.get(&slot) else {
            is_changed = true;
            dirty.push(slot);
            continue;
        };
        if needs_reposition_damage(Some(before), style) {
            dirty.push(slot);
        }
        is_changed |= !box_tree_properties_unchanged(before, style);
    }
    is_changed
}

#[inline]
const fn is_box_tree_pseudo(kind: PseudoElementKind) -> bool {
    matches!(
        kind,
        PseudoElementKind::Before | PseudoElementKind::After | PseudoElementKind::Marker
    )
}

/// Return `true` when `::before`, `::after`, and `::marker` pseudo-elements in `old` and `new`
/// have identical presence, `content`, and box-tree properties.
#[must_use]
pub(crate) fn pseudo_styles_box_tree_unchanged(old: &PseudoStyleMap, new: &PseudoStyleMap) -> bool {
    if old.is_empty() && new.is_empty() {
        return true;
    }
    for (key, old_style) in old {
        if !is_box_tree_pseudo(key.1) {
            continue;
        }
        let Some(new_style) = new.get(key) else {
            return false;
        };
        if !box_tree_properties_unchanged(old_style, new_style) {
            return false;
        }
    }
    for key in new.keys() {
        if is_box_tree_pseudo(key.1) && !old.contains_key(key) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::writing_bidi::WritingMode;
    use crate::css::{
        BackgroundImage, Color, ContentItem, ContentValue, Display, Float, ListStylePosition,
        ListStyleType, MulticolSpec, Position,
    };

    #[test]
    fn box_tree_properties_detect_each_structural_property() {
        let base = ComputedStyle::default();
        assert!(box_tree_properties_unchanged(&base, &base));

        let mut color_only = base.clone();
        color_only.color = Some(Color {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        });
        assert!(box_tree_properties_unchanged(&base, &color_only));

        let mut display = base.clone();
        display.display = Display::Grid;
        assert!(!box_tree_properties_unchanged(&base, &display));

        let mut display_computed = base.clone();
        display_computed.display_computed = Some("inline-flex".into());
        assert!(!box_tree_properties_unchanged(&base, &display_computed));

        let mut position = base.clone();
        position.position = Position::Fixed;
        assert!(!box_tree_properties_unchanged(&base, &position));

        let mut float = base.clone();
        float.float = Float::Right;
        assert!(!box_tree_properties_unchanged(&base, &float));

        let mut multicol = base.clone();
        multicol.multicol = Some(Box::new(MulticolSpec {
            column_count: Some(2),
            ..MulticolSpec::default()
        }));
        assert!(!box_tree_properties_unchanged(&base, &multicol));

        let mut writing_mode = base.clone();
        writing_mode.writing_mode = WritingMode::VerticalRl;
        assert!(!box_tree_properties_unchanged(&base, &writing_mode));

        let mut list_type = base.clone();
        list_type.list_style_type = ListStyleType::Square;
        assert!(!box_tree_properties_unchanged(&base, &list_type));

        let mut list_pos = base.clone();
        list_pos.list_style_position = ListStylePosition::Inside;
        assert!(!box_tree_properties_unchanged(&base, &list_pos));

        let mut list_img = base.clone();
        list_img.list_style_image = Some(Box::new(BackgroundImage::Url("a.png".to_owned())));
        assert!(!box_tree_properties_unchanged(&base, &list_img));

        let mut content = base.clone();
        content.content = ContentValue::Items(vec![ContentItem::String("x".to_owned())]);
        assert!(!box_tree_properties_unchanged(&base, &content));
    }

    #[test]
    fn pseudo_styles_box_tree_checks_presence_content_and_box_props() {
        let mut a = PseudoStyleMap::new();
        let mut b = PseudoStyleMap::new();
        assert!(pseudo_styles_box_tree_unchanged(&a, &b));

        let s1 = ComputedStyle {
            content: ContentValue::Items(vec![ContentItem::String("old".to_owned())]),
            ..ComputedStyle::default()
        };
        a.insert((7, PseudoElementKind::Before), s1.clone());
        assert!(!pseudo_styles_box_tree_unchanged(&a, &b));

        let mut s2 = s1.clone();
        s2.color = Some(Color {
            r: 0,
            g: 0,
            b: 255,
            a: 255,
        });
        b.insert((7, PseudoElementKind::Before), s2.clone());
        assert!(pseudo_styles_box_tree_unchanged(&a, &b));

        s2.content = ContentValue::Items(vec![ContentItem::String("new".to_owned())]);
        b.insert((7, PseudoElementKind::Before), s2.clone());
        assert!(!pseudo_styles_box_tree_unchanged(&a, &b));

        s2.content = s1.content.clone();
        s2.display = Display::Inline;
        b.insert((7, PseudoElementKind::Before), s2);
        assert!(!pseudo_styles_box_tree_unchanged(&a, &b));

        // Non-box-tree pseudos do not force a box-tree rebuild.
        let mut c = a.clone();
        c.insert((7, PseudoElementKind::Selection), ComputedStyle::default());
        assert!(pseudo_styles_box_tree_unchanged(&a, &c));
    }
}
