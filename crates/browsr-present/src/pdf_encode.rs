//! Single-page PDF 1.4 encoder wrapper delegating to `rastr::encode_rgb_pdf_page`.

/// Encode a redacted RGBA8 frame into a valid single-page PDF 1.4 document with
/// a `FlateDecode` RGB image XObject.
pub fn encode_rgba_pdf(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    rastr::encode_rgb_pdf_page(width, height, rgba).map_err(|err| err.to_string())
}
