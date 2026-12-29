//! Pure-Rust SVG 2 parser, display list builder, bounding box solver, and CPU fallback rasterizer.

mod builder;
mod clip_path;
mod cpu_raster;
mod image_raster;
mod path_parser;
mod raster_cache;
mod transform_parser;

pub use builder::{build_svg_display_list, build_svg_display_list_with_color, compute_svg_bbox};
pub use clip_path::{
    SvgClipChild, SvgClipRegion, compile_svg_clip_paths, extract_svg_clip_id,
    resolve_svg_clip_region,
};
pub use cpu_raster::rasterize_svg_display_list_cpu;
pub use image_raster::composite_svg_images_cpu;
pub(crate) use image_raster::decode_base64;
pub use path_parser::parse_svg_path;
pub use transform_parser::{
    compute_viewbox_transform, parse_svg_length_px, parse_svg_transform, parse_viewbox,
};
