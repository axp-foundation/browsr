//! Bundled Liberation and Orlo font assets and deterministic CSS font-family resolution.

#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(target_os = "linux")]
use axp_browser_ipc::{IpcError, SharedFontSlab, SharedFontSlabBuilder};

/// Unique monotonic identifier assigned once when a font is loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FontId(u64);

const BUNDLED_FONT_ID_BASE: u64 = 1;
const ORLO_FONT_COUNT: usize = 8;
const LIBERATION_FONT_COUNT: usize = 12;
const NEXT_DYNAMIC_FONT_ID: u64 =
    BUNDLED_FONT_ID_BASE + (ORLO_FONT_COUNT + LIBERATION_FONT_COUNT) as u64;

static NEXT_FONT_ID: AtomicU64 = AtomicU64::new(NEXT_DYNAMIC_FONT_ID);
#[cfg(test)]
static FONT_ID_ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

impl FontId {
    /// Allocate a fresh monotonic identifier for a newly loaded dynamic, web, or system font.
    #[must_use]
    pub fn next() -> Self {
        #[cfg(test)]
        FONT_ID_ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        Self(NEXT_FONT_ID.fetch_add(1, Ordering::Relaxed))
    }

    /// Return the reserved constant identifier for the bundled font at `index` (`0..20`).
    #[must_use]
    pub(crate) const fn bundled(index: usize) -> Self {
        Self(BUNDLED_FONT_ID_BASE + index as u64)
    }

    /// Return the raw numeric identifier.
    #[inline]
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

#[cfg(test)]
pub(crate) fn reset_font_id_alloc_count() {
    FONT_ID_ALLOC_COUNT.store(0, Ordering::Relaxed);
}

#[cfg(test)]
pub(crate) fn font_id_alloc_count() -> usize {
    FONT_ID_ALLOC_COUNT.load(Ordering::Relaxed)
}

/// Return the reserved constant [`FontId`] when `bytes` points to one of the static
/// [`BUNDLED_ORLO_FONTS`] or [`BUNDLED_LIBERATION_FONTS`] faces.
#[inline]
#[must_use]
pub(crate) fn bundled_font_id_for_bytes(bytes: &[u8]) -> Option<FontId> {
    let ptr = bytes.as_ptr();
    let len = bytes.len();
    for (idx, face) in BUNDLED_ORLO_FONTS.iter().enumerate() {
        if face.bytes.len() == len && std::ptr::eq(face.bytes.as_ptr(), ptr) {
            return Some(FontId::bundled(idx));
        }
    }
    for (idx, face) in BUNDLED_LIBERATION_FONTS.iter().enumerate() {
        if face.bytes.len() == len && std::ptr::eq(face.bytes.as_ptr(), ptr) {
            return Some(FontId::bundled(ORLO_FONT_COUNT + idx));
        }
    }
    None
}

// Fonts are `static` because glyph caches compare them by address, and a `const` has no fixed one.
static ORLO_SANS_REGULAR: &[u8] = include_bytes!("../assets/fonts/orlo/OrloSans-Regular.ttf");
static ORLO_SANS_BOLD: &[u8] = include_bytes!("../assets/fonts/orlo/OrloSans-Bold.ttf");
static ORLO_SANS_ITALIC: &[u8] = include_bytes!("../assets/fonts/orlo/OrloSans-Italic.ttf");
static ORLO_SANS_BOLD_ITALIC: &[u8] =
    include_bytes!("../assets/fonts/orlo/OrloSans-BoldItalic.ttf");
static ORLO_MONO_REGULAR: &[u8] = include_bytes!("../assets/fonts/orlo/OrloMono-Regular.ttf");
static ORLO_MONO_BOLD: &[u8] = include_bytes!("../assets/fonts/orlo/OrloMono-Bold.ttf");
static ORLO_MONO_ITALIC: &[u8] = include_bytes!("../assets/fonts/orlo/OrloMono-Italic.ttf");
static ORLO_MONO_BOLD_ITALIC: &[u8] =
    include_bytes!("../assets/fonts/orlo/OrloMono-BoldItalic.ttf");

static LIBERATION_SANS_REGULAR: &[u8] =
    include_bytes!("../assets/fonts/liberation/LiberationSans-Regular.ttf");
static LIBERATION_SANS_BOLD: &[u8] =
    include_bytes!("../assets/fonts/liberation/LiberationSans-Bold.ttf");
static LIBERATION_SANS_ITALIC: &[u8] =
    include_bytes!("../assets/fonts/liberation/LiberationSans-Italic.ttf");
static LIBERATION_SANS_BOLD_ITALIC: &[u8] =
    include_bytes!("../assets/fonts/liberation/LiberationSans-BoldItalic.ttf");
static LIBERATION_SERIF_REGULAR: &[u8] =
    include_bytes!("../assets/fonts/liberation/LiberationSerif-Regular.ttf");
static LIBERATION_SERIF_BOLD: &[u8] =
    include_bytes!("../assets/fonts/liberation/LiberationSerif-Bold.ttf");
static LIBERATION_SERIF_ITALIC: &[u8] =
    include_bytes!("../assets/fonts/liberation/LiberationSerif-Italic.ttf");
static LIBERATION_SERIF_BOLD_ITALIC: &[u8] =
    include_bytes!("../assets/fonts/liberation/LiberationSerif-BoldItalic.ttf");
static LIBERATION_MONO_REGULAR: &[u8] =
    include_bytes!("../assets/fonts/liberation/LiberationMono-Regular.ttf");
static LIBERATION_MONO_BOLD: &[u8] =
    include_bytes!("../assets/fonts/liberation/LiberationMono-Bold.ttf");
static LIBERATION_MONO_ITALIC: &[u8] =
    include_bytes!("../assets/fonts/liberation/LiberationMono-Italic.ttf");
static LIBERATION_MONO_BOLD_ITALIC: &[u8] =
    include_bytes!("../assets/fonts/liberation/LiberationMono-BoldItalic.ttf");

/// Static metadata and embedded TrueType bytes for one bundled font face.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BundledFontFace {
    /// CSS font family name (for example `"Orlo Sans"` or `"Orlo Mono"`).
    pub family: &'static str,
    /// Numeric CSS font weight (`400` regular, `700` bold).
    pub weight: u16,
    /// Whether the face is italic.
    pub italic: bool,
    /// Raw TrueType font payload embedded in the binary.
    pub bytes: &'static [u8],
}

/// Complete set of bundled Orlo Sans and Orlo Mono font faces embedded in the renderer.
pub static BUNDLED_ORLO_FONTS: &[BundledFontFace] = &[
    BundledFontFace {
        family: "Orlo Sans",
        weight: 400,
        italic: false,
        bytes: ORLO_SANS_REGULAR,
    },
    BundledFontFace {
        family: "Orlo Sans",
        weight: 700,
        italic: false,
        bytes: ORLO_SANS_BOLD,
    },
    BundledFontFace {
        family: "Orlo Sans",
        weight: 400,
        italic: true,
        bytes: ORLO_SANS_ITALIC,
    },
    BundledFontFace {
        family: "Orlo Sans",
        weight: 700,
        italic: true,
        bytes: ORLO_SANS_BOLD_ITALIC,
    },
    BundledFontFace {
        family: "Orlo Mono",
        weight: 400,
        italic: false,
        bytes: ORLO_MONO_REGULAR,
    },
    BundledFontFace {
        family: "Orlo Mono",
        weight: 700,
        italic: false,
        bytes: ORLO_MONO_BOLD,
    },
    BundledFontFace {
        family: "Orlo Mono",
        weight: 400,
        italic: true,
        bytes: ORLO_MONO_ITALIC,
    },
    BundledFontFace {
        family: "Orlo Mono",
        weight: 700,
        italic: true,
        bytes: ORLO_MONO_BOLD_ITALIC,
    },
];

/// Complete set of bundled Liberation Sans, Serif, and Mono faces for web page rendering.
pub static BUNDLED_LIBERATION_FONTS: &[BundledFontFace] = &[
    BundledFontFace {
        family: "Liberation Sans",
        weight: 400,
        italic: false,
        bytes: LIBERATION_SANS_REGULAR,
    },
    BundledFontFace {
        family: "Liberation Sans",
        weight: 700,
        italic: false,
        bytes: LIBERATION_SANS_BOLD,
    },
    BundledFontFace {
        family: "Liberation Sans",
        weight: 400,
        italic: true,
        bytes: LIBERATION_SANS_ITALIC,
    },
    BundledFontFace {
        family: "Liberation Sans",
        weight: 700,
        italic: true,
        bytes: LIBERATION_SANS_BOLD_ITALIC,
    },
    BundledFontFace {
        family: "Liberation Serif",
        weight: 400,
        italic: false,
        bytes: LIBERATION_SERIF_REGULAR,
    },
    BundledFontFace {
        family: "Liberation Serif",
        weight: 700,
        italic: false,
        bytes: LIBERATION_SERIF_BOLD,
    },
    BundledFontFace {
        family: "Liberation Serif",
        weight: 400,
        italic: true,
        bytes: LIBERATION_SERIF_ITALIC,
    },
    BundledFontFace {
        family: "Liberation Serif",
        weight: 700,
        italic: true,
        bytes: LIBERATION_SERIF_BOLD_ITALIC,
    },
    BundledFontFace {
        family: "Liberation Mono",
        weight: 400,
        italic: false,
        bytes: LIBERATION_MONO_REGULAR,
    },
    BundledFontFace {
        family: "Liberation Mono",
        weight: 700,
        italic: false,
        bytes: LIBERATION_MONO_BOLD,
    },
    BundledFontFace {
        family: "Liberation Mono",
        weight: 400,
        italic: true,
        bytes: LIBERATION_MONO_ITALIC,
    },
    BundledFontFace {
        family: "Liberation Mono",
        weight: 700,
        italic: true,
        bytes: LIBERATION_MONO_BOLD_ITALIC,
    },
];

/// Resolve deterministic bundled Orlo TrueType bytes for an optional CSS family list and style.
///
/// Inspects comma-separated family candidates in order, mapping monospace keywords
/// (`monospace`, `ui-monospace`, `courier`, `orlo mono`) to Orlo Mono and sans-serif/serif
/// keywords (`sans-serif`, `system-ui`, `ui-sans-serif`, `serif`, `orlo sans`) or any
/// unmatched/absent family to Orlo Sans matching `weight >= 600` and `italic`.
#[must_use]
pub fn resolve_bundled_orlo_font(family: Option<&str>, weight: u16, italic: bool) -> &'static [u8] {
    let bold = weight >= 600;
    if let Some(family_list) = family {
        for raw_candidate in family_list.split(',') {
            let candidate = unquote_css_family(raw_candidate);
            if candidate.is_empty() {
                continue;
            }
            if is_orlo_mono_candidate(candidate) {
                return select_orlo_mono(bold, italic);
            }
            if is_orlo_sans_candidate(candidate) {
                return select_orlo_sans(bold, italic);
            }
        }
    }
    select_orlo_sans(bold, italic)
}

/// Map a generic or alias CSS font family name to ordered slab fallback family names for web pages.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn web_font_slab_candidates(candidate: &str) -> &'static [&'static str] {
    if candidate.eq_ignore_ascii_case("arial")
        || candidate.eq_ignore_ascii_case("helvetica")
        || candidate.eq_ignore_ascii_case("helvetica neue")
        || candidate.eq_ignore_ascii_case("sans-serif")
        || candidate.eq_ignore_ascii_case("ui-sans-serif")
        || candidate.eq_ignore_ascii_case("liberation sans")
    {
        return &["Liberation Sans"];
    }
    if candidate.eq_ignore_ascii_case("times new roman")
        || candidate.eq_ignore_ascii_case("times")
        || candidate.eq_ignore_ascii_case("georgia")
        || candidate.eq_ignore_ascii_case("serif")
        || candidate.eq_ignore_ascii_case("ui-serif")
        || candidate.eq_ignore_ascii_case("liberation serif")
    {
        return &["Liberation Serif"];
    }
    if candidate.eq_ignore_ascii_case("courier new")
        || candidate.eq_ignore_ascii_case("courier")
        || candidate.eq_ignore_ascii_case("liberation mono")
    {
        return &["Liberation Mono"];
    }
    if candidate.eq_ignore_ascii_case("monospace") || candidate.eq_ignore_ascii_case("ui-monospace")
    {
        return &["DejaVu Sans Mono", "Liberation Mono"];
    }
    if candidate.eq_ignore_ascii_case("system-ui")
        || candidate.eq_ignore_ascii_case("-apple-system")
        || candidate.eq_ignore_ascii_case("blinkmacsystemfont")
    {
        return &["DejaVu Sans", "Liberation Sans"];
    }
    &[]
}

/// Resolve deterministic bundled TrueType bytes for web page CSS family lists.
///
/// Maps standard web aliases to Liberation Sans, Serif, or Mono, honors explicit
/// `"Orlo"` / `"Orlo Sans"` / `"Orlo Mono"` requests, skips unknown candidates to try
/// the next family in the list, and defaults unmatched/absent lists to Liberation Serif.
#[must_use]
pub fn resolve_bundled_web_font(family: Option<&str>, weight: u16, italic: bool) -> &'static [u8] {
    let bold = weight >= 600;
    if let Some(family_list) = family {
        for raw_candidate in family_list.split(',') {
            let candidate = unquote_css_family(raw_candidate);
            if candidate.is_empty() {
                continue;
            }
            if candidate.eq_ignore_ascii_case("orlo mono") {
                return select_orlo_mono(bold, italic);
            }
            if candidate.eq_ignore_ascii_case("orlo") || candidate.eq_ignore_ascii_case("orlo sans")
            {
                return select_orlo_sans(bold, italic);
            }
            if is_liberation_sans_candidate(candidate) {
                return select_liberation_sans(bold, italic);
            }
            if is_liberation_serif_candidate(candidate) {
                return select_liberation_serif(bold, italic);
            }
            if is_liberation_mono_candidate(candidate) {
                return select_liberation_mono(bold, italic);
            }
        }
    }
    select_liberation_serif(bold, italic)
}

/// Pack [`BUNDLED_ORLO_FONTS`] into a sealed read-only Linux [`SharedFontSlab`].
#[cfg(target_os = "linux")]
pub fn build_bundled_orlo_font_slab() -> Result<SharedFontSlab, IpcError> {
    let mut builder = SharedFontSlabBuilder::new();
    for face in BUNDLED_ORLO_FONTS {
        builder
            .add_font(face.family, face.weight, face.italic, face.bytes)
            .map_err(|err| IpcError::Io(err.to_string()))?;
    }
    let fd = builder
        .seal_to_memfd()
        .map_err(|err| IpcError::Io(err.to_string()))?;
    SharedFontSlab::from_fd(fd).map_err(|err| IpcError::Io(err.to_string()))
}

/// Pack [`BUNDLED_LIBERATION_FONTS`] and [`BUNDLED_ORLO_FONTS`] into a sealed read-only Linux
/// [`SharedFontSlab`] for web page rendering and explicit Orlo requests.
#[cfg(target_os = "linux")]
pub fn build_bundled_web_font_slab() -> Result<SharedFontSlab, IpcError> {
    let mut builder = SharedFontSlabBuilder::new();
    for face in BUNDLED_LIBERATION_FONTS.iter().chain(BUNDLED_ORLO_FONTS) {
        builder
            .add_font(face.family, face.weight, face.italic, face.bytes)
            .map_err(|err| IpcError::Io(err.to_string()))?;
    }
    let fd = builder
        .seal_to_memfd()
        .map_err(|err| IpcError::Io(err.to_string()))?;
    SharedFontSlab::from_fd(fd).map_err(|err| IpcError::Io(err.to_string()))
}

fn unquote_css_family(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })
        .unwrap_or(trimmed)
        .trim()
}

fn is_orlo_mono_candidate(candidate: &str) -> bool {
    candidate.eq_ignore_ascii_case("monospace")
        || candidate.eq_ignore_ascii_case("ui-monospace")
        || candidate.eq_ignore_ascii_case("courier")
        || candidate.eq_ignore_ascii_case("courier new")
        || candidate.eq_ignore_ascii_case("liberation mono")
        || candidate.eq_ignore_ascii_case("dejavu sans mono")
        || candidate.eq_ignore_ascii_case("consolas")
        || candidate.eq_ignore_ascii_case("menlo")
        || candidate.eq_ignore_ascii_case("monaco")
        || candidate.eq_ignore_ascii_case("orlo mono")
}

fn is_orlo_sans_candidate(candidate: &str) -> bool {
    candidate.eq_ignore_ascii_case("sans-serif")
        || candidate.eq_ignore_ascii_case("system-ui")
        || candidate.eq_ignore_ascii_case("ui-sans-serif")
        || candidate.eq_ignore_ascii_case("serif")
        || candidate.eq_ignore_ascii_case("arial")
        || candidate.eq_ignore_ascii_case("helvetica")
        || candidate.eq_ignore_ascii_case("helvetica neue")
        || candidate.eq_ignore_ascii_case("liberation sans")
        || candidate.eq_ignore_ascii_case("dejavu sans")
        || candidate.eq_ignore_ascii_case("times new roman")
        || candidate.eq_ignore_ascii_case("times")
        || candidate.eq_ignore_ascii_case("georgia")
        || candidate.eq_ignore_ascii_case("liberation serif")
        || candidate.eq_ignore_ascii_case("dejavu serif")
        || candidate.eq_ignore_ascii_case("orlo sans")
}

fn select_orlo_sans(bold: bool, italic: bool) -> &'static [u8] {
    match (bold, italic) {
        (true, true) => ORLO_SANS_BOLD_ITALIC,
        (true, false) => ORLO_SANS_BOLD,
        (false, true) => ORLO_SANS_ITALIC,
        (false, false) => ORLO_SANS_REGULAR,
    }
}

fn select_orlo_mono(bold: bool, italic: bool) -> &'static [u8] {
    match (bold, italic) {
        (true, true) => ORLO_MONO_BOLD_ITALIC,
        (true, false) => ORLO_MONO_BOLD,
        (false, true) => ORLO_MONO_ITALIC,
        (false, false) => ORLO_MONO_REGULAR,
    }
}

fn is_liberation_sans_candidate(candidate: &str) -> bool {
    candidate.eq_ignore_ascii_case("arial")
        || candidate.eq_ignore_ascii_case("helvetica")
        || candidate.eq_ignore_ascii_case("helvetica neue")
        || candidate.eq_ignore_ascii_case("sans-serif")
        || candidate.eq_ignore_ascii_case("ui-sans-serif")
        || candidate.eq_ignore_ascii_case("system-ui")
        || candidate.eq_ignore_ascii_case("-apple-system")
        || candidate.eq_ignore_ascii_case("blinkmacsystemfont")
        || candidate.eq_ignore_ascii_case("liberation sans")
}

fn is_liberation_serif_candidate(candidate: &str) -> bool {
    candidate.eq_ignore_ascii_case("times new roman")
        || candidate.eq_ignore_ascii_case("times")
        || candidate.eq_ignore_ascii_case("georgia")
        || candidate.eq_ignore_ascii_case("serif")
        || candidate.eq_ignore_ascii_case("ui-serif")
        || candidate.eq_ignore_ascii_case("liberation serif")
}

fn is_liberation_mono_candidate(candidate: &str) -> bool {
    candidate.eq_ignore_ascii_case("courier new")
        || candidate.eq_ignore_ascii_case("courier")
        || candidate.eq_ignore_ascii_case("monospace")
        || candidate.eq_ignore_ascii_case("ui-monospace")
        || candidate.eq_ignore_ascii_case("liberation mono")
}

fn select_liberation_sans(bold: bool, italic: bool) -> &'static [u8] {
    match (bold, italic) {
        (true, true) => LIBERATION_SANS_BOLD_ITALIC,
        (true, false) => LIBERATION_SANS_BOLD,
        (false, true) => LIBERATION_SANS_ITALIC,
        (false, false) => LIBERATION_SANS_REGULAR,
    }
}

fn select_liberation_serif(bold: bool, italic: bool) -> &'static [u8] {
    match (bold, italic) {
        (true, true) => LIBERATION_SERIF_BOLD_ITALIC,
        (true, false) => LIBERATION_SERIF_BOLD,
        (false, true) => LIBERATION_SERIF_ITALIC,
        (false, false) => LIBERATION_SERIF_REGULAR,
    }
}

fn select_liberation_mono(bold: bool, italic: bool) -> &'static [u8] {
    match (bold, italic) {
        (true, true) => LIBERATION_MONO_BOLD_ITALIC,
        (true, false) => LIBERATION_MONO_BOLD,
        (false, true) => LIBERATION_MONO_ITALIC,
        (false, false) => LIBERATION_MONO_REGULAR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_orlo_fonts_embeds_all_eight_valid_ttf_faces() {
        assert_eq!(BUNDLED_ORLO_FONTS.len(), 8);
        for face in BUNDLED_ORLO_FONTS {
            assert!(!face.bytes.is_empty(), "empty bytes for {}", face.family);
            let magic = face.bytes.get(..4).expect("4-byte sfnt header");
            assert!(
                magic == [0x00, 0x01, 0x00, 0x00] || magic == b"OTTO" || magic == b"true",
                "unexpected sfnt header {magic:?} for {}",
                face.family
            );
        }
        assert_eq!(BUNDLED_ORLO_FONTS[0].family, "Orlo Sans");
        assert_eq!(BUNDLED_ORLO_FONTS[4].family, "Orlo Mono");
        assert_eq!(BUNDLED_ORLO_FONTS[6].family, "Orlo Mono");
        assert!(BUNDLED_ORLO_FONTS[6].italic);
        assert_eq!(BUNDLED_ORLO_FONTS[7].weight, 700);
        assert!(BUNDLED_ORLO_FONTS[7].italic);
    }

    #[test]
    fn resolve_bundled_orlo_font_maps_generic_and_named_families() {
        assert_eq!(
            resolve_bundled_orlo_font(None, 400, false),
            ORLO_SANS_REGULAR
        );
        assert_eq!(resolve_bundled_orlo_font(None, 600, false), ORLO_SANS_BOLD);
        assert_eq!(resolve_bundled_orlo_font(None, 400, true), ORLO_SANS_ITALIC);
        assert_eq!(
            resolve_bundled_orlo_font(None, 700, true),
            ORLO_SANS_BOLD_ITALIC
        );

        assert_eq!(
            resolve_bundled_orlo_font(Some("sans-serif"), 400, false),
            ORLO_SANS_REGULAR
        );
        assert_eq!(
            resolve_bundled_orlo_font(Some("system-ui"), 700, false),
            ORLO_SANS_BOLD
        );
        assert_eq!(
            resolve_bundled_orlo_font(Some("ui-sans-serif"), 400, true),
            ORLO_SANS_ITALIC
        );
        assert_eq!(
            resolve_bundled_orlo_font(Some("serif"), 700, true),
            ORLO_SANS_BOLD_ITALIC
        );
        assert_eq!(
            resolve_bundled_orlo_font(Some("'Orlo Sans'"), 400, false),
            ORLO_SANS_REGULAR
        );

        assert_eq!(
            resolve_bundled_orlo_font(Some("monospace"), 400, false),
            ORLO_MONO_REGULAR
        );
        assert_eq!(
            resolve_bundled_orlo_font(Some("monospace"), 400, true),
            ORLO_MONO_ITALIC
        );
        assert_eq!(
            resolve_bundled_orlo_font(Some("ui-monospace"), 700, true),
            ORLO_MONO_BOLD_ITALIC
        );
        assert_eq!(
            resolve_bundled_orlo_font(Some("Unknown, 'Courier', sans-serif"), 400, false),
            ORLO_MONO_REGULAR
        );
        assert_eq!(
            resolve_bundled_orlo_font(Some("\"Orlo Mono\""), 600, false),
            ORLO_MONO_BOLD
        );
        assert_eq!(
            resolve_bundled_orlo_font(Some("\"Orlo Mono\""), 400, true),
            ORLO_MONO_ITALIC
        );
        assert_eq!(
            resolve_bundled_orlo_font(Some("\"Orlo Mono\""), 600, true),
            ORLO_MONO_BOLD_ITALIC
        );
        assert_eq!(
            resolve_bundled_orlo_font(Some("Arial, monospace"), 400, false),
            ORLO_SANS_REGULAR
        );
        assert_eq!(
            resolve_bundled_orlo_font(Some("'Times New Roman', monospace"), 400, false),
            ORLO_SANS_REGULAR
        );
        assert_eq!(
            resolve_bundled_orlo_font(Some("'Liberation Mono', sans-serif"), 400, false),
            ORLO_MONO_REGULAR
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn build_bundled_orlo_font_slab_packs_all_faces() {
        let slab = build_bundled_orlo_font_slab().expect("build bundled orlo slab");
        assert_eq!(slab.entries().len(), 8);
        assert_eq!(
            slab.find_font("Orlo Sans", 400, false),
            Some(ORLO_SANS_REGULAR)
        );
        assert_eq!(
            slab.find_font("Orlo Sans", 700, true),
            Some(ORLO_SANS_BOLD_ITALIC)
        );
        assert_eq!(
            slab.find_font("Orlo Mono", 400, false),
            Some(ORLO_MONO_REGULAR)
        );
        assert_eq!(
            slab.find_font("Orlo Mono", 700, false),
            Some(ORLO_MONO_BOLD)
        );
        assert_eq!(
            slab.find_font("Orlo Mono", 400, true),
            Some(ORLO_MONO_ITALIC)
        );
        assert_eq!(
            slab.find_font("Orlo Mono", 700, true),
            Some(ORLO_MONO_BOLD_ITALIC)
        );
    }

    #[test]
    fn bundled_liberation_fonts_embeds_all_twelve_valid_ttf_faces() {
        assert_eq!(BUNDLED_LIBERATION_FONTS.len(), 12);
        for (idx, face) in BUNDLED_LIBERATION_FONTS.iter().enumerate() {
            assert!(!face.bytes.is_empty(), "empty bytes for {}", face.family);
            let magic = face.bytes.get(..4).expect("4-byte sfnt header");
            assert!(
                magic == [0x00, 0x01, 0x00, 0x00] || magic == b"OTTO" || magic == b"true",
                "unexpected sfnt header {magic:?} for {}",
                face.family
            );
            assert_eq!(
                bundled_font_id_for_bytes(face.bytes),
                Some(FontId::bundled(ORLO_FONT_COUNT + idx))
            );
        }
        assert!(FontId::next().as_u64() >= NEXT_DYNAMIC_FONT_ID);
    }

    #[test]
    fn resolve_bundled_web_font_uses_liberation_and_explicit_orlo_only() {
        // Default (no CSS font-family) matches Chrome serif default.
        assert_eq!(
            resolve_bundled_web_font(None, 400, false),
            LIBERATION_SERIF_REGULAR
        );
        assert_eq!(
            resolve_bundled_web_font(None, 700, false),
            LIBERATION_SERIF_BOLD
        );
        assert_eq!(
            resolve_bundled_web_font(None, 400, true),
            LIBERATION_SERIF_ITALIC
        );
        assert_eq!(
            resolve_bundled_web_font(None, 700, true),
            LIBERATION_SERIF_BOLD_ITALIC
        );

        // Sans aliases -> Liberation Sans.
        for fam in ["Arial", "Helvetica", "sans-serif", "system-ui"] {
            assert_eq!(
                resolve_bundled_web_font(Some(fam), 400, false),
                LIBERATION_SANS_REGULAR,
                "{fam}"
            );
            assert_eq!(
                resolve_bundled_web_font(Some(fam), 600, false),
                LIBERATION_SANS_BOLD,
                "{fam} bold"
            );
            assert_eq!(
                resolve_bundled_web_font(Some(fam), 400, true),
                LIBERATION_SANS_ITALIC,
                "{fam} italic"
            );
            assert_eq!(
                resolve_bundled_web_font(Some(fam), 700, true),
                LIBERATION_SANS_BOLD_ITALIC,
                "{fam} bold italic"
            );
        }

        // Serif aliases -> Liberation Serif.
        for fam in ["Times New Roman", "Times", "Georgia", "serif"] {
            assert_eq!(
                resolve_bundled_web_font(Some(fam), 400, false),
                LIBERATION_SERIF_REGULAR,
                "{fam}"
            );
            assert_eq!(
                resolve_bundled_web_font(Some(fam), 700, true),
                LIBERATION_SERIF_BOLD_ITALIC,
                "{fam} bold italic"
            );
        }

        // Mono aliases -> Liberation Mono.
        for fam in ["Courier New", "Courier", "monospace"] {
            assert_eq!(
                resolve_bundled_web_font(Some(fam), 400, false),
                LIBERATION_MONO_REGULAR,
                "{fam}"
            );
        }

        // Unknown candidate skipped in fallback list.
        assert_eq!(
            resolve_bundled_web_font(Some("DoesNotExist, Arial"), 400, false),
            LIBERATION_SANS_REGULAR
        );
        assert_eq!(
            resolve_bundled_web_font(Some("DoesNotExist, 'Courier New'"), 400, false),
            LIBERATION_MONO_REGULAR
        );
        assert_eq!(
            resolve_bundled_web_font(Some("DoesNotExist"), 400, false),
            LIBERATION_SERIF_REGULAR
        );

        // Explicit Orlo requests still honored.
        assert_eq!(
            resolve_bundled_web_font(Some("Orlo"), 400, false),
            ORLO_SANS_REGULAR
        );
        assert_eq!(
            resolve_bundled_web_font(Some("Orlo Sans"), 700, false),
            ORLO_SANS_BOLD
        );
        assert_eq!(
            resolve_bundled_web_font(Some("Orlo Mono"), 400, false),
            ORLO_MONO_REGULAR
        );
    }

    #[test]
    fn liberation_sans_create_account_width_matches_metric_target() {
        use skrifa::FontRef;

        let lib_font = FontRef::new(LIBERATION_SANS_REGULAR).expect("liberation sans");
        let orlo_font = FontRef::new(ORLO_SANS_REGULAR).expect("orlo sans");
        let lib_w = crate::shaping_metrics::measure_shaped_width(
            "Create account",
            Some(&lib_font),
            14.0,
            crate::shaping_metrics::VariableAxisConfig::default(),
        );
        let orlo_w = crate::shaping_metrics::measure_shaped_width(
            "Create account",
            Some(&orlo_font),
            14.0,
            crate::shaping_metrics::VariableAxisConfig::default(),
        );
        assert!(
            lib_w < orlo_w,
            "expected Liberation Sans ({lib_w:.2}px) narrower than Orlo Sans ({orlo_w:.2}px)"
        );
        assert!(
            (lib_w - 94.0..=108.0).contains(&lib_w),
            "unexpected Liberation Sans width for 'Create account' at 14px: {lib_w:.2}px"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn build_bundled_web_font_slab_packs_all_twenty_faces() {
        let slab = build_bundled_web_font_slab().expect("build bundled web slab");
        assert_eq!(slab.entries().len(), 20);
        assert_eq!(
            slab.find_font("Liberation Sans", 400, false),
            Some(LIBERATION_SANS_REGULAR)
        );
        assert_eq!(
            slab.find_font("Liberation Serif", 400, false),
            Some(LIBERATION_SERIF_REGULAR)
        );
        assert_eq!(
            slab.find_font("Liberation Mono", 700, true),
            Some(LIBERATION_MONO_BOLD_ITALIC)
        );
        assert_eq!(
            slab.find_font("Orlo Sans", 400, false),
            Some(ORLO_SANS_REGULAR)
        );
    }
}
