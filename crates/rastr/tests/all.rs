//! Consolidated visual conformance test suite for `rastr` CPU and PDF backends.

use std::io::Read;
use std::sync::Arc;

use flate2::read::ZlibDecoder;
use rastr::{
    Affine2D, BlendMode, Color, CornerRadii, DisplayList, DisplayOp, ExtendMode, GradientStop,
    Paint, PdfBackend, PositionedGlyph, RasterBackend, RastrError, Rect, VelloCpuBackend,
};

fn px_at(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let idx = ((y * width) + x) as usize * 4;
    [rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]]
}

fn inflate_pdf_im0_rgb(pdf: &[u8]) -> Result<Vec<u8>, String> {
    let marker = b"5 0 obj\n";
    let obj_start = pdf
        .windows(marker.len())
        .position(|w| w == marker)
        .ok_or_else(|| "PDF image XObject 5 missing".to_owned())?;
    let stream_tag = b"stream\n";
    let stream_rel = pdf[obj_start..]
        .windows(stream_tag.len())
        .position(|w| w == stream_tag)
        .ok_or_else(|| "image stream start missing".to_owned())?;
    let data_start = obj_start + stream_rel + stream_tag.len();
    let end_tag = b"\nendstream";
    let data_rel = pdf[data_start..]
        .windows(end_tag.len())
        .position(|w| w == end_tag)
        .ok_or_else(|| "image stream end missing".to_owned())?;
    let compressed = &pdf[data_start..data_start + data_rel];
    let mut decoder = ZlibDecoder::new(compressed);
    let mut rgb = Vec::new();
    decoder
        .read_to_end(&mut rgb)
        .map_err(|err| format!("inflate FlateDecode failed: {err}"))?;
    Ok(rgb)
}

fn build_minimal_sfnt_with_square_glyph() -> Arc<[u8]> {
    let mut head = vec![0u8; 54];
    head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    head[16..20].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    head[40..42].copy_from_slice(&800i16.to_be_bytes());
    head[42..44].copy_from_slice(&800i16.to_be_bytes());

    let mut hhea = vec![0u8; 36];
    hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    hhea[4..6].copy_from_slice(&800i16.to_be_bytes());
    hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
    hhea[10..12].copy_from_slice(&800u16.to_be_bytes());
    hhea[34..36].copy_from_slice(&2u16.to_be_bytes());

    let mut maxp = vec![0u8; 32];
    maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    maxp[4..6].copy_from_slice(&2u16.to_be_bytes());

    let mut hmtx = Vec::new();
    hmtx.extend_from_slice(&500u16.to_be_bytes());
    hmtx.extend_from_slice(&0i16.to_be_bytes());
    hmtx.extend_from_slice(&800u16.to_be_bytes());
    hmtx.extend_from_slice(&0i16.to_be_bytes());

    let mut glyf = Vec::new();
    glyf.extend_from_slice(&1i16.to_be_bytes());
    glyf.extend_from_slice(&0i16.to_be_bytes());
    glyf.extend_from_slice(&0i16.to_be_bytes());
    glyf.extend_from_slice(&600i16.to_be_bytes());
    glyf.extend_from_slice(&600i16.to_be_bytes());
    glyf.extend_from_slice(&3u16.to_be_bytes());
    glyf.extend_from_slice(&0u16.to_be_bytes());
    glyf.extend_from_slice(&[0x31, 0x21, 0x11, 0x21]);
    glyf.extend_from_slice(&600i16.to_be_bytes());
    glyf.extend_from_slice(&(-600i16).to_be_bytes());
    glyf.extend_from_slice(&600i16.to_be_bytes());
    if glyf.len() % 2 != 0 {
        glyf.push(0);
    }

    let mut loca = Vec::new();
    loca.extend_from_slice(&0u16.to_be_bytes());
    loca.extend_from_slice(&0u16.to_be_bytes());
    loca.extend_from_slice(&((glyf.len() / 2) as u16).to_be_bytes());

    let tables: [([u8; 4], Vec<u8>); 6] = [
        (*b"glyf", glyf),
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"hmtx", hmtx),
        (*b"loca", loca),
        (*b"maxp", maxp),
    ];

    let mut out = Vec::new();
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    out.extend_from_slice(&(tables.len() as u16).to_be_bytes());
    out.extend_from_slice(&64u16.to_be_bytes());
    out.extend_from_slice(&2u16.to_be_bytes());
    out.extend_from_slice(&32u16.to_be_bytes());

    let mut offset = 12 + tables.len() * 16;
    let mut records = Vec::new();
    let mut body = Vec::new();
    for (tag, mut data) in tables {
        let len = data.len() as u32;
        records.push((tag, offset as u32, len));
        while data.len() % 4 != 0 {
            data.push(0);
        }
        offset += data.len();
        body.extend_from_slice(&data);
    }
    for (tag, off, len) in records {
        out.extend_from_slice(&tag);
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&off.to_be_bytes());
        out.extend_from_slice(&len.to_be_bytes());
    }
    out.extend_from_slice(&body);
    Arc::from(out)
}

#[test]
fn linear_and_radial_gradients_produce_expected_ramps() {
    let mut list = DisplayList::new();
    list.push(DisplayOp::FillRect {
        rect: Rect::new(0.0, 0.0, 32.0, 8.0),
        paint: Paint::LinearGradient {
            start: (0.0, 0.0),
            end: (32.0, 0.0),
            stops: vec![
                GradientStop {
                    offset: 0.0,
                    color: Color::rgba(255, 0, 0, 255),
                },
                GradientStop {
                    offset: 1.0,
                    color: Color::rgba(0, 0, 255, 255),
                },
            ],
            extend: ExtendMode::Pad,
        },
    });
    let mut cpu = VelloCpuBackend::new();
    let rgba = cpu.render(&list, (32, 8), 1.0).expect("linear");
    let left = px_at(&rgba, 32, 0, 4);
    let mid = px_at(&rgba, 32, 16, 4);
    let right = px_at(&rgba, 32, 31, 4);
    assert!(left[0] > 230 && left[2] < 25, "left={left:?}");
    assert!(mid[0] > 100 && mid[2] > 100, "mid={mid:?}");
    assert!(right[2] > 230 && right[0] < 25, "right={right:?}");

    let mut diag = DisplayList::new();
    diag.push(DisplayOp::FillRect {
        rect: Rect::new(0.0, 0.0, 32.0, 32.0),
        paint: Paint::LinearGradient {
            start: (0.0, 0.0),
            end: (32.0, 32.0),
            stops: vec![
                GradientStop {
                    offset: 0.0,
                    color: Color::rgba(0, 255, 0, 255),
                },
                GradientStop {
                    offset: 1.0,
                    color: Color::rgba(255, 0, 255, 255),
                },
            ],
            extend: ExtendMode::Pad,
        },
    });
    let drgba = cpu.render(&diag, (32, 32), 1.0).expect("diagonal");
    let tl = px_at(&drgba, 32, 1, 1);
    let br = px_at(&drgba, 32, 30, 30);
    assert!(tl[1] > 200 && tl[0] < 50, "tl={tl:?}");
    assert!(br[0] > 200 && br[2] > 200 && br[1] < 50, "br={br:?}");

    let mut radial = DisplayList::new();
    radial.push(DisplayOp::FillRect {
        rect: Rect::new(0.0, 0.0, 32.0, 32.0),
        paint: Paint::RadialGradient {
            center: (16.0, 16.0),
            radius: 14.0,
            stops: vec![
                GradientStop {
                    offset: 0.0,
                    color: Color::rgba(255, 255, 0, 255),
                },
                GradientStop {
                    offset: 1.0,
                    color: Color::rgba(0, 0, 255, 255),
                },
            ],
            extend: ExtendMode::Pad,
        },
    });
    let rrgba = cpu.render(&radial, (32, 32), 1.0).expect("radial");
    let center = px_at(&rrgba, 32, 16, 16);
    let corner = px_at(&rrgba, 32, 1, 1);
    assert!(
        center[0] > 220 && center[1] > 220 && center[2] < 30,
        "center={center:?}"
    );
    assert!(corner[2] > 230 && corner[0] < 25, "corner={corner:?}");
}

#[test]
fn clipping_rounded_nested_and_pop_restore() {
    let mut list = DisplayList::new();
    list.push(DisplayOp::PushClip {
        rect: Rect::new(2.0, 2.0, 20.0, 20.0),
        radii: CornerRadii {
            top_left: 6.0,
            top_right: 6.0,
            bottom_right: 6.0,
            bottom_left: 6.0,
        },
    });
    list.push(DisplayOp::PushClip {
        rect: Rect::new(8.0, 8.0, 12.0, 12.0),
        radii: CornerRadii::default(),
    });
    list.push(DisplayOp::FillRect {
        rect: Rect::new(0.0, 0.0, 24.0, 24.0),
        paint: Paint::Solid(Color::rgba(0, 200, 100, 255)),
    });
    list.push(DisplayOp::PopClip);
    list.push(DisplayOp::PopClip);
    list.push(DisplayOp::FillRect {
        rect: Rect::new(22.0, 0.0, 2.0, 2.0),
        paint: Paint::Solid(Color::rgba(255, 0, 0, 255)),
    });

    let mut cpu = VelloCpuBackend::new();
    let rgba = cpu.render(&list, (24, 24), 1.0).expect("clip");
    assert_eq!(px_at(&rgba, 24, 1, 1)[3], 0);
    assert_eq!(px_at(&rgba, 24, 12, 12), [0, 200, 100, 255]);
    assert_eq!(px_at(&rgba, 24, 23, 1), [255, 0, 0, 255]);
}

#[test]
fn alpha_multiply_and_screen_blend_modes() {
    let mut cpu = VelloCpuBackend::new();

    // Normal 50% red over blue
    let mut normal = DisplayList::new();
    normal.push(DisplayOp::FillRect {
        rect: Rect::new(0.0, 0.0, 8.0, 8.0),
        paint: Paint::Solid(Color::rgba(0, 0, 255, 255)),
    });
    normal.push(DisplayOp::PushLayer {
        transform: Affine2D::IDENTITY,
        opacity: 0.5,
        blend: BlendMode::Normal,
    });
    normal.push(DisplayOp::FillRect {
        rect: Rect::new(0.0, 0.0, 8.0, 8.0),
        paint: Paint::Solid(Color::rgba(255, 0, 0, 255)),
    });
    normal.push(DisplayOp::PopLayer);
    let npx = px_at(&cpu.render(&normal, (8, 8), 1.0).expect("normal"), 8, 4, 4);
    assert!(
        (115..=140).contains(&npx[0]) && (115..=140).contains(&npx[2]),
        "normal={npx:?}"
    );

    // Multiply red over cyan -> dark
    let mut mult = DisplayList::new();
    mult.push(DisplayOp::FillRect {
        rect: Rect::new(0.0, 0.0, 8.0, 8.0),
        paint: Paint::Solid(Color::rgba(0, 255, 255, 255)),
    });
    mult.push(DisplayOp::PushLayer {
        transform: Affine2D::IDENTITY,
        opacity: 1.0,
        blend: BlendMode::Multiply,
    });
    mult.push(DisplayOp::FillRect {
        rect: Rect::new(0.0, 0.0, 8.0, 8.0),
        paint: Paint::Solid(Color::rgba(255, 0, 0, 255)),
    });
    mult.push(DisplayOp::PopLayer);
    let mpx = px_at(&cpu.render(&mult, (8, 8), 1.0).expect("multiply"), 8, 4, 4);
    assert!(
        mpx[0] < 10 && mpx[1] < 10 && mpx[2] < 10 && mpx[3] == 255,
        "multiply={mpx:?}"
    );

    // Screen mid-gray over mid-gray -> lighter gray
    let mut screen = DisplayList::new();
    screen.push(DisplayOp::FillRect {
        rect: Rect::new(0.0, 0.0, 8.0, 8.0),
        paint: Paint::Solid(Color::rgba(128, 128, 128, 255)),
    });
    screen.push(DisplayOp::PushLayer {
        transform: Affine2D::IDENTITY,
        opacity: 1.0,
        blend: BlendMode::Screen,
    });
    screen.push(DisplayOp::FillRect {
        rect: Rect::new(0.0, 0.0, 8.0, 8.0),
        paint: Paint::Solid(Color::rgba(128, 128, 128, 255)),
    });
    screen.push(DisplayOp::PopLayer);
    let spx = px_at(&cpu.render(&screen, (8, 8), 1.0).expect("screen"), 8, 4, 4);
    assert!(
        spx[0] > 180 && spx[1] > 180 && spx[2] > 180,
        "screen={spx:?}"
    );
}

#[test]
fn nested_affine_transforms_restore_after_pop_layer() {
    let mut list = DisplayList::new();
    let t1 = Affine2D::translate(10.0, 4.0);
    let t2 = Affine2D::scale(2.0, 2.0).multiply(Affine2D::rotate(0.0));
    list.push(DisplayOp::PushLayer {
        transform: t1,
        opacity: 1.0,
        blend: BlendMode::Normal,
    });
    list.push(DisplayOp::PushLayer {
        transform: t2,
        opacity: 1.0,
        blend: BlendMode::Normal,
    });
    list.push(DisplayOp::FillRect {
        rect: Rect::new(0.0, 0.0, 4.0, 4.0),
        paint: Paint::Solid(Color::rgba(0, 0, 255, 255)),
    });
    list.push(DisplayOp::PopLayer);
    list.push(DisplayOp::PopLayer);
    // Drawn after popping both layers -> must land at exact origin (0..4, 0..4)
    list.push(DisplayOp::FillRect {
        rect: Rect::new(0.0, 0.0, 4.0, 4.0),
        paint: Paint::Solid(Color::rgba(255, 0, 0, 255)),
    });

    let mut cpu = VelloCpuBackend::new();
    let rgba = cpu.render(&list, (32, 32), 1.0).expect("transforms");
    assert_eq!(px_at(&rgba, 32, 1, 1), [255, 0, 0, 255]);
    assert_eq!(px_at(&rgba, 32, 15, 8), [0, 0, 255, 255]);
    assert_eq!(px_at(&rgba, 32, 5, 1), [0, 0, 0, 0]);
}

#[test]
fn draw_image_positions_and_scales_all_four_quadrants() {
    // 2x2 image: TL=red, TR=green, BL=blue, BR=yellow
    let src = vec![
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
    ];
    let mut list = DisplayList::new();
    list.push(DisplayOp::DrawImage {
        src_width: 2,
        src_height: 2,
        rgba: src,
        rect: Rect::new(8.0, 6.0, 12.0, 12.0),
    });

    let mut cpu = VelloCpuBackend::new();
    let rgba = cpu.render(&list, (32, 24), 1.0).expect("draw_image");
    assert_eq!(px_at(&rgba, 32, 2, 2)[3], 0);
    assert_eq!(px_at(&rgba, 32, 10, 8), [255, 0, 0, 255]);
    assert_eq!(px_at(&rgba, 32, 18, 8), [0, 255, 0, 255]);
    assert_eq!(px_at(&rgba, 32, 10, 16), [0, 0, 255, 255]);
    assert_eq!(px_at(&rgba, 32, 18, 16), [255, 255, 0, 255]);
    assert_eq!(px_at(&rgba, 32, 25, 20)[3], 0);
}

#[test]
fn draw_glyph_run_advance_transform_and_missing_font_error() {
    let mut missing = DisplayList::new();
    missing.push(DisplayOp::DrawGlyphRun {
        font_id: 777,
        font_size: 16.0,
        transform: Affine2D::IDENTITY,
        glyphs: vec![PositionedGlyph {
            glyph_id: 1,
            x: 2.0,
            y: 16.0,
        }],
        paint: Paint::Solid(Color::rgba(255, 0, 0, 255)),
    });
    let mut cpu = VelloCpuBackend::new();
    assert_eq!(
        cpu.render(&missing, (32, 32), 1.0),
        Err(RastrError::MissingResource {
            resource: "font",
            id: 777
        })
    );

    cpu.register_font(777, build_minimal_sfnt_with_square_glyph());
    let mut multi = DisplayList::new();
    multi.push(DisplayOp::DrawGlyphRun {
        font_id: 777,
        font_size: 16.0,
        transform: Affine2D::translate(4.0, 2.0),
        glyphs: vec![
            PositionedGlyph {
                glyph_id: 1,
                x: 0.0,
                y: 20.0,
            },
            PositionedGlyph {
                glyph_id: 1,
                x: 16.0,
                y: 20.0,
            },
        ],
        paint: Paint::Solid(Color::rgba(20, 40, 220, 255)),
    });
    let rgba = cpu.render(&multi, (40, 32), 1.0).expect("multi glyph");
    let first_lit = (4..14).any(|x| px_at(&rgba, 40, x, 16)[3] > 0);
    let second_lit = (20..30).any(|x| px_at(&rgba, 40, x, 16)[3] > 0);
    assert!(first_lit && second_lit, "expected both glyphs rendered");
}

#[test]
fn draw_shadow_hard_and_soft_blur_falloff() {
    let mut list = DisplayList::new();
    list.push(DisplayOp::DrawShadow {
        rect: Rect::new(8.0, 8.0, 12.0, 12.0),
        radii: CornerRadii::default(),
        offset: (4.0, 4.0),
        blur: 0.0,
        color: Color::rgba(0, 0, 0, 200),
    });
    let mut cpu = VelloCpuBackend::new();
    let hard = cpu.render(&list, (32, 32), 1.0).expect("hard shadow");
    assert_eq!(px_at(&hard, 32, 16, 16)[3], 200);
    assert_eq!(px_at(&hard, 32, 2, 2)[3], 0);

    let mut soft = DisplayList::new();
    soft.push(DisplayOp::DrawShadow {
        rect: Rect::new(10.0, 10.0, 10.0, 10.0),
        radii: CornerRadii::default(),
        offset: (0.0, 0.0),
        blur: 6.0,
        color: Color::rgba(0, 0, 0, 220),
    });
    let srgba = cpu.render(&soft, (32, 32), 1.0).expect("soft shadow");
    let core_a = px_at(&srgba, 32, 15, 15)[3];
    let edge_a = px_at(&srgba, 32, 7, 15)[3];
    assert!(
        core_a > edge_a && edge_a > 0,
        "core_a={core_a}, edge_a={edge_a}"
    );
}

#[test]
fn cpu_and_pdf_backends_match_rgb_byte_for_byte() {
    let mut list = DisplayList::new();
    list.push(DisplayOp::FillRect {
        rect: Rect::new(0.0, 0.0, 32.0, 32.0),
        paint: Paint::LinearGradient {
            start: (0.0, 0.0),
            end: (32.0, 32.0),
            stops: vec![
                GradientStop {
                    offset: 0.0,
                    color: Color::rgba(240, 100, 40, 255),
                },
                GradientStop {
                    offset: 1.0,
                    color: Color::rgba(40, 120, 240, 255),
                },
            ],
            extend: ExtendMode::Pad,
        },
    });
    list.push(DisplayOp::DrawShadow {
        rect: Rect::new(6.0, 6.0, 16.0, 16.0),
        radii: CornerRadii {
            top_left: 4.0,
            top_right: 4.0,
            bottom_right: 4.0,
            bottom_left: 4.0,
        },
        offset: (2.0, 2.0),
        blur: 4.0,
        color: Color::rgba(0, 0, 0, 160),
    });
    list.push(DisplayOp::PushClip {
        rect: Rect::new(6.0, 6.0, 16.0, 16.0),
        radii: CornerRadii {
            top_left: 4.0,
            top_right: 4.0,
            bottom_right: 4.0,
            bottom_left: 4.0,
        },
    });
    list.push(DisplayOp::PushLayer {
        transform: Affine2D::IDENTITY,
        opacity: 0.75,
        blend: BlendMode::Multiply,
    });
    list.push(DisplayOp::FillRect {
        rect: Rect::new(6.0, 6.0, 16.0, 16.0),
        paint: Paint::Solid(Color::rgba(220, 180, 60, 255)),
    });
    list.push(DisplayOp::PopLayer);
    list.push(DisplayOp::PopClip);

    let mut cpu = VelloCpuBackend::new();
    let rgba = cpu.render(&list, (32, 32), 1.0).expect("cpu render");
    let pdf_backend = PdfBackend::new();
    let pdf = pdf_backend.render_pdf(&list, 32, 32).expect("pdf render");
    assert!(pdf.starts_with(b"%PDF-1.4\n"));
    assert!(pdf.ends_with(b"%%EOF\n"));

    let expected_rgb: Vec<u8> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|px| [px[0], px[1], px[2]])
        .collect();
    let pdf_rgb = inflate_pdf_im0_rgb(&pdf).expect("inflate pdf rgb");
    assert_eq!(pdf_rgb, expected_rgb);
}

fn build_profile_scene() -> DisplayList {
    let mut list = DisplayList::new();
    let cols = 5usize;
    let rows = 8usize;
    let card_w = 112.0;
    let card_h = 50.0;
    let pad_x = 12.0;
    let pad_y = 8.0;
    let radii_4 = CornerRadii {
        top_left: 4.0,
        top_right: 4.0,
        bottom_right: 4.0,
        bottom_left: 4.0,
    };
    let radii_6 = CornerRadii {
        top_left: 6.0,
        top_right: 6.0,
        bottom_right: 6.0,
        bottom_left: 6.0,
    };

    for row in 0..rows {
        for col in 0..cols {
            let x = pad_x + col as f64 * (card_w + pad_x);
            let y = pad_y + row as f64 * (card_h + pad_y);
            let rect = Rect::new(x, y, card_w, card_h);
            list.push(DisplayOp::PushClip {
                rect,
                radii: radii_4,
            });
            list.push(DisplayOp::PushLayer {
                transform: Affine2D::translate(0.5, 0.5),
                opacity: 1.0,
                blend: BlendMode::Normal,
            });
            list.push(DisplayOp::DrawShadow {
                rect,
                radii: radii_6,
                offset: (2.0, 3.0),
                blur: 8.0,
                color: Color::rgba(0, 0, 0, 120),
            });
            list.push(DisplayOp::FillRoundedRect {
                rect,
                radii: radii_4,
                paint: Paint::LinearGradient {
                    start: (x, y),
                    end: (x + card_w, y + card_h),
                    stops: vec![
                        GradientStop {
                            offset: 0.0,
                            color: Color::rgba(240, 100, 60, 255),
                        },
                        GradientStop {
                            offset: 0.5,
                            color: Color::rgba(80, 140, 220, 255),
                        },
                        GradientStop {
                            offset: 1.0,
                            color: Color::rgba(40, 60, 120, 255),
                        },
                    ],
                    extend: ExtendMode::Pad,
                },
            });
            list.push(DisplayOp::StrokeRect {
                rect,
                stroke: rastr::StrokeStyle { width: 1.0 },
                paint: Paint::Solid(Color::rgba(255, 255, 255, 180)),
            });
            list.push(DisplayOp::PopLayer);
            list.push(DisplayOp::PopClip);
        }
    }

    list.push(DisplayOp::PushLayer {
        transform: Affine2D::IDENTITY,
        opacity: 0.6,
        blend: BlendMode::Multiply,
    });
    list.push(DisplayOp::FillRect {
        rect: Rect::new(40.0, 30.0, 560.0, 420.0),
        paint: Paint::Solid(Color::rgba(220, 200, 180, 255)),
    });
    list.push(DisplayOp::PopLayer);

    list.push(DisplayOp::DrawGlyphRun {
        font_id: 1,
        font_size: 20.0,
        transform: Affine2D::translate(24.0, 24.0),
        glyphs: (0..12)
            .map(|i| PositionedGlyph {
                glyph_id: 1,
                x: f64::from(i) * 14.0,
                y: 20.0,
            })
            .collect(),
        paint: Paint::Solid(Color::rgba(255, 255, 255, 255)),
    });
    list
}

#[test]
#[ignore = "perf profiling workload"]
fn profile_rastr_multi_frame_scene() {
    let list = build_profile_scene();
    let mut cpu = VelloCpuBackend::new();
    cpu.register_font(1, build_minimal_sfnt_with_square_glyph());
    let mut last_rgba = Vec::new();
    for _ in 0..20 {
        last_rgba = cpu.render(&list, (640, 480), 1.0).expect("render frame");
    }
    assert_eq!(last_rgba.len(), 640 * 480 * 4);
    let mut checksum: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in &last_rgba {
        checksum ^= u64::from(b);
        checksum = checksum.wrapping_mul(0x0100_0000_01b3);
    }
    eprintln!("RASTR_CHECKSUM={checksum:016x}");
}
