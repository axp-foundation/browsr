//! Pure SVG 2 geometry parsers and clip-path compilation without rasterizer dependencies.

mod clip_path;
pub mod path_parser;
pub mod transform_parser;

pub use clip_path::{
    SvgClipChild, SvgClipRegion, compile_svg_clip_paths, extract_svg_clip_id,
    resolve_svg_clip_region,
};
pub use path_parser::parse_svg_path;
pub use transform_parser::{
    compute_viewbox_transform, parse_number_list, parse_svg_length_px, parse_svg_transform,
    parse_viewbox,
};
