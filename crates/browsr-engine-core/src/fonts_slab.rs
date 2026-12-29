//! Linux `SharedFontSlab` builders backed by `shapr`'s bundled font faces.

#[cfg(target_os = "linux")]
use browsr_ipc::{IpcError, SharedFontSlab, SharedFontSlabBuilder};
#[cfg(target_os = "linux")]
use shapr::fonts::{BUNDLED_LIBERATION_FONTS, BUNDLED_ORLO_FONTS};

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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use shapr::fonts::resolve_bundled_web_font;

    #[test]
    fn build_bundled_orlo_font_slab_packs_all_faces() {
        let slab = build_bundled_orlo_font_slab().expect("build bundled orlo slab");
        assert_eq!(slab.entries().len(), 8);
        assert_eq!(
            slab.find_font("Orlo Sans", 400, false),
            Some(resolve_bundled_web_font(Some("Orlo Sans"), 400, false))
        );
        assert_eq!(
            slab.find_font("Orlo Sans", 700, true),
            Some(resolve_bundled_web_font(Some("Orlo Sans"), 700, true))
        );
        assert_eq!(
            slab.find_font("Orlo Mono", 400, false),
            Some(resolve_bundled_web_font(Some("Orlo Mono"), 400, false))
        );
        assert_eq!(
            slab.find_font("Orlo Mono", 700, false),
            Some(resolve_bundled_web_font(Some("Orlo Mono"), 700, false))
        );
        assert_eq!(
            slab.find_font("Orlo Mono", 400, true),
            Some(resolve_bundled_web_font(Some("Orlo Mono"), 400, true))
        );
        assert_eq!(
            slab.find_font("Orlo Mono", 700, true),
            Some(resolve_bundled_web_font(Some("Orlo Mono"), 700, true))
        );
    }

    #[test]
    fn build_bundled_web_font_slab_packs_all_twenty_faces() {
        let slab = build_bundled_web_font_slab().expect("build bundled web slab");
        assert_eq!(slab.entries().len(), 20);
        assert_eq!(
            slab.find_font("Liberation Sans", 400, false),
            Some(resolve_bundled_web_font(
                Some("Liberation Sans"),
                400,
                false
            ))
        );
        assert_eq!(
            slab.find_font("Liberation Serif", 400, false),
            Some(resolve_bundled_web_font(
                Some("Liberation Serif"),
                400,
                false
            ))
        );
        assert_eq!(
            slab.find_font("Liberation Mono", 700, true),
            Some(resolve_bundled_web_font(Some("Liberation Mono"), 700, true))
        );
        assert_eq!(
            slab.find_font("Orlo Sans", 400, false),
            Some(resolve_bundled_web_font(Some("Orlo Sans"), 400, false))
        );
    }
}
