//! Typed CSS text, decoration, shadow, variant, feature, and `font` shorthand values.

mod font;
mod text;

pub use font::{FontFeatureSetting, FontShorthand, FontVariant};
pub use text::{
    LineHeight, TextAlign, TextDecoration, TextDecorationLine, TextDecorationStyle, TextShadow,
    VerticalAlign, apply_text_transform, chrome_normal_line_height, parse_spacing,
    parse_text_indent,
};
