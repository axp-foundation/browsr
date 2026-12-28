//! Public entry points dispatching layout exclusively through the unified [`super::BoxTree`] engine.

use crate::css::{ComputedStyle, InteractionState, MediaEnv, StyleMap, compute_pseudo_styles};
use crate::dom::SlabDom;
use crate::font_face::FontFaceRegistry;
use crate::fonts::FontId;
use crate::images::DecodedImageCache;

use super::box_tree::{
    ConstraintSpace, FontContext, build_box_tree_with_resources, fragment_to_layout_tree,
    layout_box_tree_with_fonts,
};
use super::tree::{LayoutTree, Viewport};

pub(super) const DEFAULT_VIDEO_WIDTH: f32 = 300.0;
pub(super) const DEFAULT_VIDEO_HEIGHT: f32 = 150.0;
pub(super) const DEFAULT_IFRAME_WIDTH: f32 = 300.0;
pub(super) const DEFAULT_IFRAME_HEIGHT: f32 = 150.0;
pub(super) const DEFAULT_AUDIO_WIDTH: f32 = 300.0;
pub(super) const DEFAULT_AUDIO_HEIGHT: f32 = 24.0;

/// Optional callback resolving `(FontId, sfnt bytes)` for a styled text node during layout.
pub type LayoutFontResolver<'a, 'f> =
    &'a dyn Fn(&ComputedStyle, &str) -> Option<(FontId, &'f [u8])>;

/// Return `v` when finite, or `fallback` otherwise.
#[inline]
pub(super) fn finite_or(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

/// Sanitize a [`Viewport`] so dimensions are finite and at least `1.0` CSS pixel.
#[inline]
pub(super) fn sanitize_viewport(viewport: Viewport) -> Viewport {
    Viewport {
        width: finite_or(viewport.width, 1.0).max(1.0),
        height: finite_or(viewport.height, 1.0).max(1.0),
        scroll_x: finite_or(viewport.scroll_x, 0.0),
        scroll_y: finite_or(viewport.scroll_y, 0.0),
    }
}

/// Compute a paint-ordered [`LayoutTree`] over `dom` using the unified [`super::BoxTree`] engine.
#[must_use]
pub fn compute_layout(dom: &SlabDom, styles: &StyleMap, viewport: Viewport) -> LayoutTree {
    compute_layout_with_resources(dom, styles, viewport, None, None, None)
}

/// Compute a paint-ordered [`LayoutTree`] over `dom`, resolving loaded `@font-face` entries
/// from `font_faces` during text measurement.
#[must_use]
pub fn compute_layout_with_fonts(
    dom: &SlabDom,
    styles: &StyleMap,
    viewport: Viewport,
    font_faces: &FontFaceRegistry,
) -> LayoutTree {
    if font_faces.faces().is_empty() {
        return compute_layout_with_resources(dom, styles, viewport, None, None, None);
    }
    let resolver = |style: &ComputedStyle, text: &str| {
        let fam = style.font_family.as_deref()?;
        font_faces.resolve_family_list_identified_for_text(
            fam,
            style.font_weight,
            style.font_italic,
            Some(text),
        )
    };
    compute_layout_with_resources(dom, styles, viewport, None, None, Some(&resolver))
}

/// Compute a paint-ordered [`LayoutTree`] over `dom`, resolving intrinsic `<img>` dimensions
/// from `images` when `width`/`height` HTML attributes are omitted.
#[must_use]
pub fn compute_layout_with_images(
    dom: &SlabDom,
    styles: &StyleMap,
    viewport: Viewport,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
) -> LayoutTree {
    compute_layout_with_resources(dom, styles, viewport, images, base_url, None)
}

/// Compute a paint-ordered [`LayoutTree`] over `dom` using the unified [`super::BoxTree`] engine.
#[must_use]
pub fn compute_layout_with_resources<'f>(
    dom: &SlabDom,
    styles: &StyleMap,
    viewport: Viewport,
    images: Option<&DecodedImageCache>,
    base_url: Option<&str>,
    resolve_font: Option<LayoutFontResolver<'_, 'f>>,
) -> LayoutTree {
    let safe_viewport = sanitize_viewport(viewport);
    let media_env = MediaEnv {
        viewport_width: safe_viewport.width,
        viewport_height: safe_viewport.height,
        ..MediaEnv::default()
    };
    let pseudo_styles =
        compute_pseudo_styles(dom, styles, &media_env, &InteractionState::default());
    let pseudos = (!pseudo_styles.is_empty()).then_some(&pseudo_styles);
    let cis_styles = super::cis_cache::prepare_cis_styles(dom, styles);
    let effective_styles = cis_styles.as_ref().unwrap_or(styles);
    let tree = build_box_tree_with_resources(dom, effective_styles, pseudos, images, base_url);
    let space = ConstraintSpace::from_viewport(safe_viewport);
    let wrapped_resolver = |style: &ComputedStyle, text: &str| {
        let resolver = resolve_font?;
        resolver(style, text)
    };
    let fonts = FontContext {
        font: None,
        font_id: None,
        resolve_font: resolve_font.is_some().then_some(&wrapped_resolver),
    };
    let Some(placed) = layout_box_tree_with_fonts(&tree, effective_styles, space, fonts) else {
        return LayoutTree::new(safe_viewport, Vec::new(), dom.slot_capacity());
    };
    let layout = fragment_to_layout_tree(&tree, &placed, dom, effective_styles, safe_viewport);
    super::cis_cache::record_cis_from_layout(dom, styles, &layout);
    layout
}
