//! Standalone typography, BiDi, line-break, WOFF1/WOFF2 decode, and OpenType shaping library.

pub mod font_decode;
#[cfg(feature = "woff2")]
mod font_decode_woff2;
pub mod font_face;
pub mod font_fallback;
pub mod font_record;
pub mod font_weight;
pub mod fonts;
pub mod line_break;
pub mod opentype_cache;
pub mod opentype_font_meta;
pub mod opentype_gpos;
pub mod opentype_gsub;
pub mod opentype_shaper;
pub mod shaping_metrics;
pub mod text_bidi;
mod text_bidi_classify;
pub mod text_shaping;

pub use font_decode::{FontDecodeError, decode_web_font};
pub use font_face::{
    FontFaceLoadState, FontFaceRegistry, FontFaceRule, FontFaceSrc, UnicodeRange,
    is_generic_font_family_keyword, parse_font_face_rule, parse_unicode_range,
};
pub use font_fallback::{GenericFontFamily, SystemFontEntry, SystemFontFallback};
pub use font_record::{
    DEFAULT_MAX_FONT_RUN_RECORDS, FontResolutionLog, FontRunRecord, record_shaped_run,
    resolve_run_record,
};
pub use font_weight::{parse_font_weight_range, parse_single_font_weight};
pub use fonts::{
    BUNDLED_LIBERATION_FONTS, BUNDLED_ORLO_FONTS, BundledFontFace, FontId,
    bundled_font_id_for_bytes, resolve_bundled_orlo_font, resolve_bundled_web_font,
    web_font_slab_candidates,
};
pub use line_break::{
    BreakOpportunity, WhiteSpaceMode, find_line_breaks, is_prohibited_break, wrap_with_uax14,
};
pub use opentype_cache::{
    CoverageFilter, MAX_WIDTH_CACHE_ENTRIES, PreparedLookup, PreparedScriptTables,
    build_script_tables_uncached, font_ref_cache_key, get_cached_width, insert_cached_width,
    prepared_font_meta, prepared_font_meta_for_ref, prepared_script_tables,
};
pub use opentype_font_meta::{FxHashMap, FxHasher, PreparedFontMeta};
pub use opentype_gpos::{HoistedGdef, apply_gpos, apply_gpos_prepared};
pub use opentype_gsub::{apply_gsub, apply_gsub_prepared};
pub use opentype_shaper::{
    ActiveLookup, DetailedShapedRun, FEAT_FINA, FEAT_GLOBAL, FEAT_INIT, FEAT_ISOL, FEAT_MEDI,
    GlyphSlot, MAX_GLYPH_BUFFER, MAX_LOOKUP_STEPS, PositionedGlyph, assign_arabic_joining_masks,
    collect_active_lookups, feature_mask_for_tag, feature_tags_for_script,
    measure_run_width_opentype_cached, shape_run_opentype, shape_run_opentype_detailed_identified,
    shape_run_opentype_with_features, upem_scale,
};
pub use shaping_metrics::{
    DefaultFontMetrics, ShapedCluster, VariableAxisConfig, cached_default_font_metrics,
    default_metrics_for, for_each_ascii_cluster, measure_clusters_width, measure_shaped_width,
    measure_shaped_width_identified, read_kern_pair_px, shape_clusters,
};
pub use text_bidi::{
    BidiClass, RawRun, detect_paragraph_direction, group_runs, reorder_visual, resolve_levels,
};
pub use text_shaping::{
    ScriptKind, ShapedRun, TextDirection, detect_base_direction, estimate_char_advance,
    group_devanagari_clusters, is_combining_mark, mirror_paired_bracket, needs_shaping,
    shape_paragraph, unshape_arabic_to_base,
};
