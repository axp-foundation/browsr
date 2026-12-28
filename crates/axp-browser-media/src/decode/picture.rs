//! Conversion of decoded YUV pictures into scaled RGBA images.

use std::borrow::Cow;

use crate::error::MediaError;
use crate::video_frame::{ColorMatrix, MAX_RGBA_OUTPUT_BYTES};

/// Tallest picture that a file without colour data stores as BT.601.
const MAX_BT601_HEIGHT: usize = 719;
/// Fixed-point one in the colour and scaling arithmetic.
const ONE: i32 = 1 << 16;

/// One decoded picture as three 8-bit planes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YuvPicture {
    /// Width in pixels.
    pub width: usize,
    /// Height in pixels.
    pub height: usize,
    /// Luma plane.
    pub y: Vec<u8>,
    /// Bytes from one luma row to the next.
    pub y_stride: usize,
    /// Blue-difference plane.
    pub u: Vec<u8>,
    /// Red-difference plane.
    pub v: Vec<u8>,
    /// Width of each chroma plane.
    pub chroma_width: usize,
    /// Height of each chroma plane.
    pub chroma_height: usize,
    /// Bytes from one chroma row to the next.
    pub chroma_stride: usize,
    /// Matrix named by the stream. `None` picks one by picture height.
    pub matrix: Option<ColorMatrix>,
    /// `true` when samples use the full `0..=255` range.
    pub full_range: bool,
}

/// One picture as packed RGBA bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaPicture {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height * 4` bytes.
    pub rgba: Vec<u8>,
}

impl YuvPicture {
    /// Scale the picture to `width` x `height`, turn it clockwise by `quarter_turns`, and
    /// convert it to RGBA. The size applies before the turn.
    pub fn to_rgba(
        &self,
        width: u32,
        height: u32,
        quarter_turns: u8,
    ) -> Result<RgbaPicture, MediaError> {
        let (out_w, out_h) = (width as usize, height as usize);
        let len = out_w
            .checked_mul(out_h)
            .and_then(|n| n.checked_mul(4))
            .filter(|n| *n > 0 && *n <= MAX_RGBA_OUTPUT_BYTES)
            .ok_or(MediaError::InvalidDimensions { width, height })?;
        self.check_planes()?;
        let (chroma_w, chroma_h) = (out_w.div_ceil(2), out_h.div_ceil(2));
        let y = Plane::new(&self.y, self.width, self.height, self.y_stride).scaled(out_w, out_h);
        let u = self.chroma(&self.u).scaled(chroma_w, chroma_h);
        let v = self.chroma(&self.v).scaled(chroma_w, chroma_h);
        let table = ColorTable::new(self.effective_matrix(), self.full_range);
        let mut rgba = vec![255u8; len];
        for (row, out) in rgba.chunks_exact_mut(out_w * 4).enumerate() {
            let chroma_row = (row / 2) * chroma_w;
            table.convert_row(
                &y[row * out_w..(row + 1) * out_w],
                &u[chroma_row..chroma_row + chroma_w],
                &v[chroma_row..chroma_row + chroma_w],
                out,
            );
        }
        Ok(turned(
            RgbaPicture {
                width,
                height,
                rgba,
            },
            quarter_turns,
        ))
    }

    fn effective_matrix(&self) -> ColorMatrix {
        self.matrix.unwrap_or(if self.height <= MAX_BT601_HEIGHT {
            ColorMatrix::Bt601
        } else {
            ColorMatrix::Bt709
        })
    }

    fn chroma<'a>(&self, bytes: &'a [u8]) -> Plane<'a> {
        Plane::new(
            bytes,
            self.chroma_width,
            self.chroma_height,
            self.chroma_stride,
        )
    }

    fn check_planes(&self) -> Result<(), MediaError> {
        check_plane(self.y.len(), self.width, self.height, self.y_stride)?;
        for plane in [&self.u, &self.v] {
            check_plane(
                plane.len(),
                self.chroma_width,
                self.chroma_height,
                self.chroma_stride,
            )?;
        }
        Ok(())
    }
}

fn check_plane(len: usize, width: usize, height: usize, stride: usize) -> Result<(), MediaError> {
    let expected = height
        .checked_sub(1)
        .and_then(|rows| rows.checked_mul(stride))
        .and_then(|n| n.checked_add(width))
        .filter(|_| width > 0 && stride >= width)
        .ok_or_else(|| {
            MediaError::InvalidFormat(format!("picture plane {width}x{height}, stride {stride}"))
        })?;
    if len < expected {
        return Err(MediaError::InvalidBufferSize {
            expected,
            actual: len,
        });
    }
    Ok(())
}

/// A checked 8-bit plane: every row holds `width` bytes.
struct Plane<'a> {
    bytes: Cow<'a, [u8]>,
    width: usize,
    height: usize,
    stride: usize,
}

impl<'a> Plane<'a> {
    fn new(bytes: &'a [u8], width: usize, height: usize, stride: usize) -> Self {
        Self {
            bytes: Cow::Borrowed(bytes),
            width,
            height,
            stride,
        }
    }

    fn row(&self, row: usize) -> &[u8] {
        let start = row * self.stride;
        &self.bytes[start..start + self.width]
    }

    /// Return the plane at the given size with no gap between rows.
    fn scaled(mut self, width: usize, height: usize) -> Cow<'a, [u8]> {
        while self.width >= width * 2 && self.height >= height * 2 {
            self = self.halved();
        }
        if self.width == width && self.height == height {
            if self.stride == width {
                return self.bytes;
            }
            let mut packed = Vec::with_capacity(width * height);
            for row in 0..height {
                packed.extend_from_slice(self.row(row));
            }
            return Cow::Owned(packed);
        }
        Cow::Owned(self.interpolated(width, height))
    }

    fn halved(&self) -> Self {
        let (width, height) = (self.width / 2, self.height / 2);
        let mut bytes = Vec::with_capacity(width * height);
        for row in 0..height {
            let upper = self.row(row * 2).as_chunks::<2>().0.iter();
            let lower = self.row(row * 2 + 1).as_chunks::<2>().0.iter();
            bytes.extend(upper.zip(lower).map(|(a, b)| {
                let sum = u16::from(a[0]) + u16::from(a[1]) + u16::from(b[0]) + u16::from(b[1]);
                ((sum + 2) / 4) as u8
            }));
        }
        Self {
            bytes: Cow::Owned(bytes),
            width,
            height,
            stride: width,
        }
    }

    fn interpolated(&self, width: usize, height: usize) -> Vec<u8> {
        let columns: Vec<Sample> = (0..width)
            .map(|x| Sample::new(x, width, self.width))
            .collect();
        let mut upper = SampledRow::default();
        let mut lower = SampledRow::default();
        let mut out = Vec::with_capacity(width * height);
        for y in 0..height {
            let sample = Sample::new(y, height, self.height);
            if lower.source == Some(sample.first) {
                std::mem::swap(&mut upper, &mut lower);
            }
            upper.fill(self, sample.first, &columns);
            lower.fill(self, sample.second, &columns);
            out.extend(upper.values.iter().zip(&lower.values).map(|(&a, &b)| {
                let mixed = a * (256 - sample.weight) + b * sample.weight;
                ((mixed + (1 << 15)) >> 16) as u8
            }));
        }
        out
    }
}

/// Two neighbouring source positions and the weight (`0..=256`) of the second.
struct Sample {
    first: usize,
    second: usize,
    weight: i32,
}

impl Sample {
    fn new(index: usize, out_len: usize, source_len: usize) -> Self {
        let center = (index as f64 + 0.5) * source_len as f64 / out_len as f64 - 0.5;
        let center = center.clamp(0.0, (source_len - 1) as f64);
        let first = center as usize;
        Self {
            first,
            second: (first + 1).min(source_len - 1),
            weight: ((center - first as f64) * 256.0) as i32,
        }
    }
}

/// One source row, already scaled across.
#[derive(Default)]
struct SampledRow {
    source: Option<usize>,
    values: Vec<i32>,
}

impl SampledRow {
    fn fill(&mut self, plane: &Plane<'_>, row: usize, columns: &[Sample]) {
        if self.source == Some(row) {
            return;
        }
        let bytes = plane.row(row);
        self.source = Some(row);
        self.values.clear();
        self.values.extend(columns.iter().map(|c| {
            i32::from(bytes[c.first]) * (256 - c.weight) + i32::from(bytes[c.second]) * c.weight
        }));
    }
}

/// Fixed-point factors that turn one YUV sample into RGB.
struct ColorTable {
    luma_offset: i32,
    luma: i32,
    red_v: i32,
    green_u: i32,
    green_v: i32,
    blue_u: i32,
}

impl ColorTable {
    fn new(matrix: ColorMatrix, full_range: bool) -> Self {
        let (kr, kb) = match matrix {
            ColorMatrix::Bt709 => (0.2126, 0.0722),
            ColorMatrix::Bt601 => (0.299, 0.114),
        };
        let kg = 1.0 - kr - kb;
        let (luma_offset, luma, chroma) = if full_range {
            (0, 1.0, 1.0)
        } else {
            (16, 255.0 / 219.0, 255.0 / 224.0)
        };
        let fixed = |value: f64| (value * f64::from(ONE)).round() as i32;
        Self {
            luma_offset,
            luma: fixed(luma),
            red_v: fixed(2.0 * (1.0 - kr) * chroma),
            green_u: fixed(2.0 * (1.0 - kb) * kb / kg * chroma),
            green_v: fixed(2.0 * (1.0 - kr) * kr / kg * chroma),
            blue_u: fixed(2.0 * (1.0 - kb) * chroma),
        }
    }

    fn convert_row(&self, y: &[u8], u: &[u8], v: &[u8], out: &mut [u8]) {
        let chroma = u.iter().zip(v);
        for ((luma, pixels), (&u, &v)) in y.chunks(2).zip(out.chunks_mut(8)).zip(chroma) {
            let (u, v) = (i32::from(u) - 128, i32::from(v) - 128);
            let red = self.red_v * v + ONE / 2;
            let green = ONE / 2 - self.green_u * u - self.green_v * v;
            let blue = self.blue_u * u + ONE / 2;
            for (&sample, pixel) in luma.iter().zip(pixels.as_chunks_mut::<4>().0) {
                let base = (i32::from(sample) - self.luma_offset) * self.luma;
                pixel[0] = ((base + red) >> 16).clamp(0, 255) as u8;
                pixel[1] = ((base + green) >> 16).clamp(0, 255) as u8;
                pixel[2] = ((base + blue) >> 16).clamp(0, 255) as u8;
            }
        }
    }
}

fn turned(picture: RgbaPicture, quarter_turns: u8) -> RgbaPicture {
    let turns = quarter_turns % 4;
    if turns == 0 {
        return picture;
    }
    let (w, h) = (picture.width as usize, picture.height as usize);
    let (out_w, out_h) = if turns == 2 { (w, h) } else { (h, w) };
    let mut rgba = Vec::with_capacity(picture.rgba.len());
    for y in 0..out_h {
        for x in 0..out_w {
            let (sx, sy) = match turns {
                1 => (y, h - 1 - x),
                2 => (w - 1 - x, h - 1 - y),
                _ => (w - 1 - y, x),
            };
            let at = (sy * w + sx) * 4;
            rgba.extend_from_slice(&picture.rgba[at..at + 4]);
        }
    }
    RgbaPicture {
        width: out_w as u32,
        height: out_h as u32,
        rgba,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(width: usize, height: usize, yuv: [u8; 3]) -> YuvPicture {
        let (cw, ch) = (width.div_ceil(2), height.div_ceil(2));
        YuvPicture {
            width,
            height,
            y: vec![yuv[0]; width * height],
            y_stride: width,
            u: vec![yuv[1]; cw * ch],
            v: vec![yuv[2]; cw * ch],
            chroma_width: cw,
            chroma_height: ch,
            chroma_stride: cw,
            matrix: Some(ColorMatrix::Bt601),
            full_range: false,
        }
    }

    #[test]
    fn converts_known_colors_at_every_scale() {
        let red = flat(33, 17, [81, 90, 240]);
        for (w, h) in [(33, 17), (16, 8), (7, 3), (50, 40), (1, 1)] {
            let out = red.to_rgba(w, h, 0).expect("convert");
            assert_eq!(out.rgba.len(), (w * h * 4) as usize);
            for px in out.rgba.as_chunks::<4>().0 {
                assert!(
                    px[0] >= 253 && px[1] <= 2 && px[2] <= 2 && px[3] == 255,
                    "{w}x{h}: {px:?}"
                );
            }
        }
    }

    #[test]
    fn full_range_keeps_black_and_white() {
        let mut white = flat(2, 2, [255, 128, 128]);
        white.full_range = true;
        assert_eq!(white.to_rgba(2, 2, 0).expect("white").rgba, [255; 16]);
        white.y = vec![0; 4];
        let black = white.to_rgba(1, 1, 0).expect("black");
        assert_eq!(black.rgba, [0, 0, 0, 255]);
    }

    #[test]
    fn turns_clockwise() {
        let picture = |turns| {
            let rgba = [1u8, 2, 3, 4, 5, 6].iter().flat_map(|n| [*n; 4]).collect();
            let source = RgbaPicture {
                width: 3,
                height: 2,
                rgba,
            };
            let out = turned(source, turns);
            let ids: Vec<u8> = out.rgba.as_chunks::<4>().0.iter().map(|p| p[0]).collect();
            (out.width, out.height, ids)
        };
        assert_eq!(picture(1), (2, 3, vec![4, 1, 5, 2, 6, 3]));
        assert_eq!(picture(2), (3, 2, vec![6, 5, 4, 3, 2, 1]));
        assert_eq!(picture(3), (2, 3, vec![3, 6, 2, 5, 1, 4]));
    }

    #[test]
    fn refuses_short_planes_and_empty_sizes() {
        let mut short = flat(4, 4, [16, 128, 128]);
        assert!(short.to_rgba(0, 4, 0).is_err());
        assert!(short.to_rgba(u32::MAX, u32::MAX, 0).is_err());
        short.u.pop();
        assert!(short.to_rgba(4, 4, 0).is_err());
    }
}
