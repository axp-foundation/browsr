//! CSS-wide keyword handling (`initial`, `inherit`, `unset`, `revert`, `revert-layer`).

use std::sync::Arc;

use super::longhands::lookup_longhand;
use super::rare_style::{remove_rare_by_index, set_rare_by_index};
use super::types::{
    AlignItems, ComputedStyle, Display, FlexDirection, FlexWrap, Float, InheritedFlags,
    JustifyContent, Length, Position, TextTransform, Visibility, WhiteSpace,
};

/// Return `true` and apply the CSS-wide keyword when `normalized_value` is one of
/// `initial`, `inherit`, `unset`, `revert`, or `revert-layer`.
pub(super) fn apply_css_wide_keyword(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    normalized_value: &str,
    parent_style: &ComputedStyle,
) -> bool {
    let use_inherit = match normalized_value {
        "initial" => false,
        "inherit" => true,
        "unset" | "revert" | "revert-layer" => {
            lookup_longhand(property).is_some_and(|(_, d)| d.inherited)
        }
        _ => return false,
    };
    if apply_core_css_wide(style, flags, property, use_inherit, parent_style) {
        return true;
    }
    let Some((idx, def)) = lookup_longhand(property) else {
        return true;
    };
    let Ok(idx_u16) = u16::try_from(idx) else {
        return true;
    };
    if use_inherit {
        match parent_style
            .rare
            .as_deref()
            .and_then(|r| r.get_by_index(idx_u16))
        {
            Some(val) => set_rare_by_index(&mut style.rare, idx_u16, Arc::from(val), def),
            None => remove_rare_by_index(&mut style.rare, idx_u16),
        }
    } else {
        remove_rare_by_index(&mut style.rare, idx_u16);
    }
    true
}

fn apply_core_css_wide(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    use_inherit: bool,
    parent: &ComputedStyle,
) -> bool {
    match property {
        "display" => {
            style.display = if use_inherit {
                parent.display
            } else {
                Display::Inline
            }
        }
        "visibility" => {
            style.visibility = if use_inherit {
                parent.visibility
            } else {
                Visibility::Visible
            };
            flags.visibility_set = true;
        }
        "opacity" => style.opacity = if use_inherit { parent.opacity } else { 1.0 },
        "position" => {
            style.position = if use_inherit {
                parent.position
            } else {
                Position::Static
            }
        }
        "z-index" => style.z_index = if use_inherit { parent.z_index } else { None },
        "pointer-events" => {
            style.pointer_events_none = use_inherit && parent.pointer_events_none;
            flags.pointer_events_set = true;
        }
        "color" => {
            style.color = if use_inherit { parent.color } else { None };
            flags.color_set = true;
        }
        "background-color" => style.background = if use_inherit { parent.background } else { None },
        "font-size" => {
            style.font_size = if use_inherit { parent.font_size } else { 16.0 };
            flags.font_size_set = true;
        }
        "font-family" => {
            style.font_family = if use_inherit {
                parent.font_family.clone()
            } else {
                None
            };
        }
        "font-weight" => style.font_weight = if use_inherit { parent.font_weight } else { 400 },
        "font-style" => style.font_italic = use_inherit && parent.font_italic,
        "font-stretch" => {
            style.font_stretch = if use_inherit {
                parent.font_stretch
            } else {
                100.0
            }
        }
        "white-space" => {
            style.white_space = if use_inherit {
                parent.white_space
            } else {
                WhiteSpace::Normal
            };
            flags.white_space_set = true;
        }
        "direction" => {
            style.direction = if use_inherit { parent.direction } else { None };
            flags.direction_set = true;
        }
        "float" => {
            style.float = if use_inherit {
                parent.float
            } else {
                Float::None
            }
        }
        "text-transform" => {
            style.text_transform = if use_inherit {
                parent.text_transform
            } else {
                TextTransform::None
            };
            flags.text_transform_set = true;
        }
        "cursor" => {
            style.cursor = if use_inherit {
                parent.cursor
            } else {
                super::types::Cursor::Auto
            };
            flags.cursor_set = true;
        }
        _ => return apply_core_box_css_wide(style, property, use_inherit, parent),
    }
    true
}

fn apply_core_box_css_wide(
    style: &mut ComputedStyle,
    property: &str,
    use_inherit: bool,
    parent: &ComputedStyle,
) -> bool {
    match property {
        "width" => {
            style.width = if use_inherit {
                parent.width
            } else {
                Length::Auto
            }
        }
        "height" => {
            style.height = if use_inherit {
                parent.height
            } else {
                Length::Auto
            }
        }
        "min-width" => {
            style.min_width = if use_inherit {
                parent.min_width
            } else {
                Length::Auto
            }
        }
        "max-width" => {
            style.max_width = if use_inherit {
                parent.max_width
            } else {
                Length::Auto
            }
        }
        "min-height" => {
            style.min_height = if use_inherit {
                parent.min_height
            } else {
                Length::Auto
            }
        }
        "max-height" => {
            style.max_height = if use_inherit {
                parent.max_height
            } else {
                Length::Auto
            }
        }
        "top" => {
            style.top = if use_inherit {
                parent.top
            } else {
                Length::Auto
            }
        }
        "right" => {
            style.right = if use_inherit {
                parent.right
            } else {
                Length::Auto
            }
        }
        "bottom" => {
            style.bottom = if use_inherit {
                parent.bottom
            } else {
                Length::Auto
            }
        }
        "left" => {
            style.left = if use_inherit {
                parent.left
            } else {
                Length::Auto
            }
        }
        _ => return apply_core_edges_css_wide(style, property, use_inherit, parent),
    }
    true
}

fn apply_core_edges_css_wide(
    style: &mut ComputedStyle,
    property: &str,
    use_inherit: bool,
    parent: &ComputedStyle,
) -> bool {
    match property {
        "margin-top" => style.margin.top = if use_inherit { parent.margin.top } else { 0.0 },
        "margin-right" => {
            style.margin.right = if use_inherit {
                parent.margin.right
            } else {
                0.0
            }
        }
        "margin-bottom" => {
            style.margin.bottom = if use_inherit {
                parent.margin.bottom
            } else {
                0.0
            }
        }
        "margin-left" => style.margin.left = if use_inherit { parent.margin.left } else { 0.0 },
        "padding-top" => style.padding.top = if use_inherit { parent.padding.top } else { 0.0 },
        "padding-right" => {
            style.padding.right = if use_inherit {
                parent.padding.right
            } else {
                0.0
            }
        }
        "padding-bottom" => {
            style.padding.bottom = if use_inherit {
                parent.padding.bottom
            } else {
                0.0
            }
        }
        "padding-left" => {
            style.padding.left = if use_inherit {
                parent.padding.left
            } else {
                0.0
            }
        }
        _ => return apply_core_flex_transform_css_wide(style, property, use_inherit, parent),
    }
    true
}

fn apply_core_flex_transform_css_wide(
    style: &mut ComputedStyle,
    property: &str,
    use_inherit: bool,
    parent: &ComputedStyle,
) -> bool {
    match property {
        "flex-direction" => {
            style.flex_direction = if use_inherit {
                parent.flex_direction
            } else {
                FlexDirection::Row
            };
        }
        "flex-wrap" => {
            style.flex_wrap = if use_inherit {
                parent.flex_wrap
            } else {
                FlexWrap::NoWrap
            };
        }
        "justify-content" => {
            style.justify_content = if use_inherit {
                parent.justify_content
            } else {
                JustifyContent::FlexStart
            };
        }
        "align-items" => {
            style.align_items = if use_inherit {
                parent.align_items
            } else {
                AlignItems::Stretch
            };
        }
        "flex-grow" => style.flex_grow = if use_inherit { parent.flex_grow } else { 0.0 },
        "flex-shrink" => style.flex_shrink = if use_inherit { parent.flex_shrink } else { 1.0 },
        "flex-basis" => {
            style.flex_basis = if use_inherit {
                parent.flex_basis
            } else {
                Length::Auto
            }
        }
        "row-gap" => style.row_gap = if use_inherit { parent.row_gap } else { 0.0 },
        "column-gap" => style.column_gap = if use_inherit { parent.column_gap } else { 0.0 },
        "transform" => {
            style.has_transform = use_inherit && parent.has_transform;
            style.transform = if use_inherit {
                parent.transform
            } else {
                super::types::Transform2D::default()
            };
            if let Some((idx, def)) = lookup_longhand("transform")
                && let Ok(idx_u16) = u16::try_from(idx)
            {
                if use_inherit {
                    if let Some(val) = parent.rare.as_deref().and_then(|r| r.get_by_index(idx_u16))
                    {
                        set_rare_by_index(&mut style.rare, idx_u16, Arc::from(val), def);
                    }
                } else {
                    remove_rare_by_index(&mut style.rare, idx_u16);
                }
            }
        }
        _ => return false,
    }
    true
}
