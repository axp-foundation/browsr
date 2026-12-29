//! Lightweight HTML5/DOM core renderer backend (`R1` Candidate B) for `browsr`.

pub use browsr_engine_dom::{
    attachments, dom, dom_changes, dom_mutate, dom_offsets, dom_ops, dom_predicates, dom_reactions,
    dom_readiness, dom_scroll, dom_simple_fragment, dom_style_dirty, dom_top_layer, dom_tree_sink,
    dom_user_state, field_undo, geom, hash,
};

pub use browsr_engine_paint::canvas2d;
pub use browsr_engine_style as css;
mod engine;
mod error;
mod font_fallback_cache;
mod fonts;
mod fonts_slab;
mod frame_tree;
pub use browsr_engine_layout::inner_text;
pub use browsr_engine_paint::images;
mod js;
pub use browsr_engine_layout as layout;
mod multipart;
mod page_text;
mod pdf_viewer;
mod project;
mod project_budget;
pub use browsr_engine_layout::selection;
pub use browsr_engine_paint::raster;
mod storage_engine;
mod subresource;
pub use browsr_engine_paint::svg;
mod url_pattern;
mod webgl2;
mod webgl2_commands;
mod webgl2_raster;

#[cfg(test)]
mod layout_basics_tests;
#[cfg(test)]
mod layout_integration_tests;

pub(crate) use shapr::{
    font_decode, font_face, font_fallback, line_break, opentype_cache, opentype_shaper,
    shaping_metrics, text_shaping,
};

#[cfg(test)]
mod opentype_cache_tests;

pub use canvas2d::{
    Canvas2D, CanvasCompositeOp, CanvasGradient, CanvasImageData, CanvasPaintStyle, CanvasPattern,
    CanvasPatternRepeat, CanvasTextMetrics, ClipRect, GradientStop, IDENTITY_TRANSFORM,
    MAX_CANVAS_BYTES, MAX_CANVAS_DIM, MAX_TOTAL_CANVAS_BYTES,
};
pub use css::{
    AlignKeyword, Alignment, AnPlusB, AnimationDirection, AnimationFillMode,
    AnimationIterationCount, AnimationPlayState, AnimationSpec, AspectRatio, BoxEdges, Color,
    ColorInterpolationSpace, ColorParseContext, ColorScheme, CompiledStylesheet, ComputedStyle,
    ContainerQuery, ContainerSize, ContentItem, ContentValue, CounterOp, CounterScope, Cursor,
    Display, FlexDirection, FlexWrap, Float, GridLine, GridPlacement, GridTrack, GridTrackBound,
    GridTracks, HueInterpolation, ImageSetCandidate, ImportRule, Length, ListStylePosition,
    ListStyleType, MAX_GRID_TRACKS, MediaEnv, NthExpr, Overflow, ParsedListStyle, Position,
    PropertyRegistry, PropertySyntax, PseudoElementKind, QuotesSpec, RegisteredProperty,
    SafeAreaInsets, ScopeRule, StepPosition, StyleMap, TextTransform, TimingFunction,
    TransitionBehavior, TransitionSpec, Visibility, WhiteSpace, compute_single_element_style,
    compute_styles, compute_styles_with_cosmetic, compute_styles_with_media, eval_container_query,
    eval_cubic_bezier, eval_steps, eval_supports_query, eval_timing_function, evaluate_content,
    evaluate_content_with_quotes, format_counter_value, format_css_string, hwb_to_srgb_u8,
    interpolate_box_shadows, interpolate_color, interpolate_filters, interpolate_length,
    interpolate_length_with_viewport, interpolate_number, interpolate_transform_ops,
    lab_to_srgb_u8, lch_to_srgb_u8, mix_colors, oklab_to_srgb_u8, oklch_to_srgb_u8,
    parse_an_plus_b, parse_color_ext_with_context, parse_container_prelude, parse_image_set,
    parse_import_rule, parse_lang_ranges, parse_scope_prelude, resolve_env_references,
    resolve_image_set, solve_cubic_bezier, srgb_to_hwb, srgb_to_lab, srgb_to_oklab,
    validate_syntax_value,
};
pub use dom::{
    HTML_CHUNK_BYTES, NO_NODE, NodeKind, NodeSlot, ShadowMode, ShadowRootMeta, SlabDom,
    parse_html_chunked, utf8_to_utf16_offset, utf16_to_utf8_offset,
};
pub use engine::{
    ConsoleEvalResult, CoreRenderer, EngineFrameTree, FindInPageResult, FrameTreeNode,
    FrameTreeSnapshot, ImeTraceEvent, MAX_REPL_EXPR_BYTES, MAX_REPL_RESULT_BYTES,
};
pub use error::CoreEngineError;
pub use font_decode::{FontDecodeError, decode_web_font};
pub use font_face::{
    FontFaceLoadState, FontFaceRegistry, FontFaceRule, FontFaceSrc, UnicodeRange,
    parse_font_face_rule, parse_unicode_range,
};
pub use font_fallback::{GenericFontFamily, SystemFontEntry, SystemFontFallback};
#[cfg(unix)]
pub use font_fallback_cache::preload_system_fonts;
pub use fonts::{
    BUNDLED_LIBERATION_FONTS, BUNDLED_ORLO_FONTS, BundledFontFace, FontId,
    resolve_bundled_orlo_font, resolve_bundled_web_font,
};
#[cfg(target_os = "linux")]
pub use fonts::{build_bundled_orlo_font_slab, build_bundled_web_font_slab};
pub use images::{
    DEFAULT_IMAGE_CACHE_BYTES, DecodedImage, DecodedImageCache, ImageDimensions, MAX_IMAGE_DIM,
    decode_image_rgba, is_svg_bytes, probe_image_dimensions,
};
#[cfg(feature = "bench-cpu-clock")]
pub use js::set_performance_cpu_clock_enabled;
#[cfg(feature = "site-replay")]
pub use js::set_replay_env;
pub use js::{
    AutoplayDecision, AutoplayState, EcmarDomOutcome, EcmarEvalReport, FarblingSeed, FrameJsRealm,
    ImportMap, IsolatedWorldOutcome, JsEngineKind, JsLimits, JsPendingFetch, JsRunOutcome,
    MAX_BLOCKED_NOTICES, MAX_DOM_MUTATIONS, MAX_GEOLOCATION_WATCHES, MAX_MODULES, MAX_TEXT_BYTES,
    MapModuleFetcher, ModuleFetchResponse, ModuleFetcher, RafMode, USER_ACTIVATION_WINDOW_MS,
    WatchdogTimer, eval_with_ecmar, evaluate_autoplay, execute_document_scripts,
    execute_document_scripts_with_modules, execute_dom_script_with_ecmar,
    execute_isolated_content_scripts, has_transient_user_activation, same_origin_or_cors,
};
pub use js::{ComputedStyleSummary, CoordinatorLayoutQueries, HostLayoutQueries, WebApiError};
pub use layout::{
    AvailableSize, BoxId, BoxKind, BoxPaintEffects, BoxTree, CachedBoxTree, CachedFragment,
    ClientMetrics, ConstraintSpace, FloatRect, FloatSide, FloatSpace, FontContext,
    FormattingContext, Fragment, FragmentCache, HitLayer, HitTestOutcome, InlineRun, LayoutBox,
    LayoutBoxNode, LayoutFontResolver, LayoutTree, OffsetMetrics, PlacedChild, PseudoKind,
    PseudoStyleMap, Rect, ScrollMetrics, SizingMode, StyleDamage, Viewport, build_box_tree,
    build_box_tree_with_pseudos, compute_layout, compute_layout_with_fonts,
    compute_layout_with_images, compute_layout_with_resources, compute_style_damage,
    fragment_to_layout_tree, is_relayout_boundary, layout_block_box, layout_block_box_cached,
    layout_box_tree, layout_box_tree_cached, layout_inline_box, mark_box_dirty, measure_text_block,
    render_wrapped_line, wrap_text_lines, wrap_text_lines_with_mode,
};
pub use line_break::{BreakOpportunity, WhiteSpaceMode, find_line_breaks, wrap_with_uax14};
pub use multipart::{
    MultipartPart, MultipartPayload, encode_multipart, escape_header_param, generate_boundary,
};
pub use opentype_shaper::{PositionedGlyph, shape_run_opentype, shape_run_opentype_with_features};
pub use pdf_viewer::{
    MAX_PDF_BYTES, MAX_PDF_PAGES, PdfDocumentSummary, PdfPageSummary, is_pdf_bytes,
    parse_pdf_document, render_pdf_viewer_html,
};
pub use project::{
    FindPage, FindQuery, NodeSlotRef, find_nodes, find_wire_refs, find_wire_refs_with_layout,
    project_snapshot, project_snapshot_with_layout, project_snapshot_with_layout_and_focus,
};
pub use project_budget::apply_head_tail_budget;
pub use raster::{
    MAX_CAPTURE_BYTES, MAX_CAPTURE_DIM, PaintContext, RasterFrame, render_layout_rgba,
    render_rgba_with_resources, render_rgba_with_resources_scaled,
};
pub use shaping_metrics::{
    ShapedCluster, VariableAxisConfig, measure_shaped_width, shape_clusters,
};
pub use storage_engine::{
    DEFAULT_IDB_QUOTA_BYTES, DEFAULT_OPFS_QUOTA_BYTES, IdbCursorDirection, IdbCursorEntry,
    IdbIndexSpec, IdbKey, IdbKeyRange, IdbRecord, IndexedDbEngine, OpfsDirectory, OpfsRoot,
    OpfsSyncAccessHandle, StorageError,
};
pub use svg::{
    build_svg_display_list, compute_svg_bbox, compute_viewbox_transform, parse_svg_path,
    parse_svg_transform, parse_viewbox, rasterize_svg_display_list_cpu,
};
pub use text_shaping::{
    ScriptKind, ShapedRun, TextDirection, detect_base_direction, group_devanagari_clusters,
    mirror_paired_bracket, needs_shaping, shape_paragraph,
};
pub use url_pattern::{
    UrlPattern, UrlPatternComponentResult, UrlPatternError, UrlPatternInit, UrlPatternResult,
};
pub use webgl2::{
    ALWAYS, ARRAY_BUFFER, BLEND, COLOR_ATTACHMENT0, COLOR_BUFFER_BIT, COMPILE_STATUS,
    DEPTH_BUFFER_BIT, DEPTH_TEST, DYNAMIC_DRAW, ELEMENT_ARRAY_BUFFER, EQUAL, FLOAT,
    FRAGMENT_SHADER, FRAMEBUFFER, LEQUAL, LESS, LINK_STATUS, MAX_BUFFERS, MAX_FRAMEBUFFERS,
    MAX_PROGRAMS, MAX_SHADERS, MAX_TEXTURES, MAX_VERTEX_ARRAYS, MAX_VERTICES, MAX_WEBGL_BYTES,
    MAX_WEBGL_DIM, ONE_MINUS_SRC_ALPHA, RGBA, SCISSOR_TEST, SRC_ALPHA, STATIC_DRAW,
    STENCIL_BUFFER_BIT, STENCIL_TEST, TEXTURE_2D, TRIANGLES, UNSIGNED_BYTE, UNSIGNED_INT,
    UNSIGNED_SHORT, VERTEX_SHADER, WebGl2Command, WebGl2Context,
};
