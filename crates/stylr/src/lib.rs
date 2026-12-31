//! Standalone pure CSS syntax, color spaces, math/`calc()`, and value primitives.

pub mod calc_expr;
pub mod color;
mod color_convert;
pub mod color_spaces;
mod color_types;
pub mod color_value;
pub mod color_value_calc;
mod color_value_deferred;
pub mod color_value_parse;
pub mod length;
pub mod transform;

pub use calc_expr::{CalcId, CalcOp, eval_calc, format_calc, get_calc, intern_calc};
pub use color::{
    canonicalize_inline_color, is_system_color, parse_color_base, parse_color_with_current,
    parse_system_color,
};
pub use color_convert::{
    XYZ65_TO_SRGB_LIN, convert_with_powerless, from_xyz65, hsl_to_srgb, hwb_to_srgb, interp_hue,
    lin_to_srgb, mul3, oklab_to_srgb, oklab_to_srgb_u8, srgb_to_lin, srgb_to_oklab, to_xyz65,
};
pub use color_spaces::{
    ColorInterpolationSpace, ColorParseContext, HueInterpolation, hwb_to_srgb_u8, lab_to_srgb_u8,
    lch_to_srgb_u8, mix_colors, oklch_to_srgb_u8, parse_color_ext_with_context,
    parse_extended_color_fn, srgb_to_hwb, srgb_to_lab, to_u8,
};
pub use color_types::{Color, format_color_css, split_top_level_commas};
pub use color_value::{
    ColorSpace, ComputedColor, format_computed_color_with_font_size, parse_computed_color,
    parse_computed_color_with_container,
};
pub use color_value_calc::eval_color_calc;
pub use color_value_deferred::{format_deferred_hsl, has_deferred_color_calc};
pub use color_value_parse::{has_top_level_comma, parse_computed_color_depth};
pub use length::{
    CssLength, LengthContext, LengthUnit, format_css_length, parse_css_length, resolve_px,
};
pub use transform::{
    CssTransformOp, compose_affine_2d, format_transform_list, parse_transform_list,
};
