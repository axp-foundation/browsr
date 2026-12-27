//! Typed CSS text, decoration, shadow, variant, feature, and `font` shorthand values.

mod emphasis;
mod font;
mod text;

pub(in crate::css) use emphasis::{
    apply_text_decor_extra, is_valid_text_emphasis_color, is_valid_text_emphasis_shorthand,
    set_computed_decor_length,
};
pub use font::{FontFeatureSetting, FontShorthand, FontVariant};
pub use text::{
    LineHeight, TextAlign, TextDecoration, TextDecorationLine, TextDecorationStyle, TextShadow,
    VerticalAlign, apply_text_transform, chrome_normal_line_height, parse_spacing,
    parse_text_indent,
};
