//! Pure-Rust SVG 2 parser, display list builder, bounding box solver, and CPU fallback rasterizer.

mod builder;
mod cpu_raster;
mod image_raster;
mod raster_cache;

pub use browsr_engine_layout::svg_geom::{
    compute_viewbox_transform, parse_svg_path, parse_svg_transform, parse_viewbox, path_parser,
    transform_parser,
};
pub use builder::{build_svg_display_list, build_svg_display_list_with_color, compute_svg_bbox};
pub use cpu_raster::rasterize_svg_display_list_cpu;
pub use image_raster::composite_svg_images_cpu;
pub(crate) use image_raster::decode_base64;
