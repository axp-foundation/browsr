//! Pure-Rust single-page PDF 1.4 encoder and [`PdfBackend`] wrapper.

use std::io::Write;
#[cfg(feature = "cpu")]
use std::sync::Arc;

use flate2::Compression;
use flate2::write::ZlibEncoder;

#[cfg(feature = "cpu")]
use crate::cpu_backend::VelloCpuBackend;
#[cfg(feature = "cpu")]
use crate::display_list::DisplayList;
use crate::error::RastrError;

/// PDF backend rendering a [`DisplayList`] through [`VelloCpuBackend`] into a single-page PDF 1.4
/// document with a `FlateDecode` RGB image XObject.
#[cfg(feature = "cpu")]
#[derive(Debug, Default)]
pub struct PdfBackend {
    cpu: VelloCpuBackend,
}

#[cfg(feature = "cpu")]
impl PdfBackend {
    /// Construct a new PDF backend.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register raw SFNT font bytes under `font_id` for [`crate::DisplayOp::DrawGlyphRun`].
    pub fn register_font(&mut self, font_id: u64, bytes: Arc<[u8]>) {
        self.cpu.register_font(font_id, bytes);
    }

    /// Render `list` at `width x height` and encode the resulting frame as a single-page PDF 1.4
    /// document.
    pub fn render_pdf(
        &self,
        list: &DisplayList,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, RastrError> {
        let rgba = self.cpu.render_list(list, (width, height), 1.0)?;
        encode_rgb_pdf_page(width, height, &rgba)
    }
}

/// Encode an RGBA8 frame into a valid single-page PDF 1.4 document with
/// a `FlateDecode` RGB image XObject.
pub fn encode_rgb_pdf_page(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, RastrError> {
    if width == 0 || height == 0 {
        return Err(RastrError::InvalidDimensions { width, height });
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or(RastrError::SizeOverflow)?;
    if rgba.len() != expected {
        return Err(RastrError::BufferSizeMismatch {
            expected,
            actual: rgba.len(),
        });
    }

    let rgb_len = (rgba.len() / 4).saturating_mul(3);
    let mut rgb = Vec::with_capacity(rgb_len);
    for px in rgba.as_chunks::<4>().0 {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder
        .write_all(&rgb)
        .map_err(|err| RastrError::PdfEncode(err.to_string()))?;
    let compressed = encoder
        .finish()
        .map_err(|err| RastrError::PdfEncode(err.to_string()))?;

    let content = format!("q\n{width} 0 0 {height} 0 0 cm\n/Im0 Do\nQ\n");
    let mut out = Vec::with_capacity(compressed.len().saturating_add(1024));
    out.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    let mut offsets: Vec<usize> = Vec::with_capacity(6);
    offsets.push(0);

    offsets.push(out.len());
    out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    offsets.push(out.len());
    out.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");

    offsets.push(out.len());
    let page_obj = format!(
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] /Resources << /XObject << /Im0 5 0 R >> >> /Contents 4 0 R >>\nendobj\n"
    );
    out.extend_from_slice(page_obj.as_bytes());

    offsets.push(out.len());
    let content_header = format!("4 0 obj\n<< /Length {} >>\nstream\n", content.len());
    out.extend_from_slice(content_header.as_bytes());
    out.extend_from_slice(content.as_bytes());
    out.extend_from_slice(b"endstream\nendobj\n");

    offsets.push(out.len());
    let img_header = format!(
        "5 0 obj\n<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /Length {} >>\nstream\n",
        compressed.len()
    );
    out.extend_from_slice(img_header.as_bytes());
    out.extend_from_slice(&compressed);
    out.extend_from_slice(b"\nendstream\nendobj\n");

    let xref_offset = out.len();
    let obj_count = offsets.len();
    let xref_header = format!("xref\n0 {obj_count}\n0000000000 65535 f \n");
    out.extend_from_slice(xref_header.as_bytes());
    for offset in offsets.iter().skip(1) {
        let line = format!("{offset:010} 00000 n \n");
        out.extend_from_slice(line.as_bytes());
    }
    let trailer =
        format!("trailer\n<< /Size {obj_count} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n");
    out.extend_from_slice(trailer.as_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_valid_pdf_header_and_eof() {
        let rgba = vec![0xAAu8; 2 * 2 * 4];
        let pdf = encode_rgb_pdf_page(2, 2, &rgba).expect("encode pdf");
        assert!(pdf.starts_with(b"%PDF-1.4\n"));
        assert!(pdf.ends_with(b"%%EOF\n"));
    }

    #[test]
    fn rejects_zero_dimensions_and_size_mismatch() {
        assert_eq!(
            encode_rgb_pdf_page(0, 4, &[]),
            Err(RastrError::InvalidDimensions {
                width: 0,
                height: 4
            })
        );
        assert_eq!(
            encode_rgb_pdf_page(2, 2, &[0u8; 4]),
            Err(RastrError::BufferSizeMismatch {
                expected: 16,
                actual: 4
            })
        );
    }
}
