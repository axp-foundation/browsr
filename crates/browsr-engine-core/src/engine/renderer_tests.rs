#![cfg(test)]

use super::*;
use browsr_ipc::WireCredentialsMode;

#[test]
fn active_font_for_family_falls_back_to_bundled_web_and_font_bytes() {
    let mut renderer = CoreRenderer::new();
    assert_eq!(
        renderer.active_font_for_family(None),
        Some(resolve_bundled_web_font(None, 400, false))
    );
    assert_eq!(
        renderer.active_font_for_family(Some("monospace")),
        Some(resolve_bundled_web_font(Some("monospace"), 400, false))
    );
    assert_eq!(
        renderer.active_font_for_style(Some("DejaVu Sans"), 700, true),
        Some(resolve_bundled_web_font(Some("DejaVu Sans"), 700, true))
    );

    renderer.set_font_bytes(b"RAW-FONT".to_vec());
    assert_eq!(
        renderer.active_font_for_family(None),
        Some(b"RAW-FONT".as_slice())
    );
    assert_eq!(
        renderer.active_font_for_family(Some("DejaVu Sans")),
        Some(b"RAW-FONT".as_slice())
    );
    assert_eq!(
        renderer.active_font_for_style(Some("DejaVu Sans"), 700, true),
        Some(b"RAW-FONT".as_slice())
    );
}

#[test]
fn primary_document_font_family_extracts_from_inline_and_stylesheet() {
    use crate::dom::parse_html_chunked;

    let inline_dom = parse_html_chunked(
        r#"<!doctype html><html><body style="color: black; font-family: 'Liberation Sans', sans-serif !important;">hi</body></html>"#,
    );
    assert_eq!(
        primary_document_font_family(&inline_dom).as_deref(),
        Some("Liberation Sans")
    );

    let style_dom = parse_html_chunked(
        r#"<!doctype html><html><head><style>body { font-family: "DejaVu Sans", sans-serif; }</style></head><body>hi</body></html>"#,
    );
    assert_eq!(
        primary_document_font_family(&style_dom).as_deref(),
        Some("DejaVu Sans")
    );

    let html_dom = parse_html_chunked(
        r#"<!doctype html><html style="font-family: Noto Sans;"><body>hi</body></html>"#,
    );
    assert_eq!(
        primary_document_font_family(&html_dom).as_deref(),
        Some("Noto Sans")
    );

    let plain_dom = parse_html_chunked("<!doctype html><html><body>hi</body></html>");
    assert_eq!(primary_document_font_family(&plain_dom), None);
}

#[cfg(target_os = "linux")]
#[test]
fn active_font_for_family_matches_slab_family_and_falls_back_to_slot_zero() {
    use browsr_ipc::{SharedFontSlab, SharedFontSlabBuilder};

    let mut builder = SharedFontSlabBuilder::new();
    builder
        .add_font("DejaVu Sans", 400, false, b"DEJAVU-BYTES")
        .expect("add DejaVu Sans");
    builder
        .add_font("DejaVu Sans", 700, false, b"DEJAVU-BOLD-BYTES")
        .expect("add DejaVu Sans bold");
    builder
        .add_font("DejaVu Sans", 400, true, b"DEJAVU-ITALIC-BYTES")
        .expect("add DejaVu Sans italic");
    builder
        .add_font("Liberation Sans", 400, false, b"LIBERATION-BYTES")
        .expect("add Liberation Sans");
    let fd = builder.seal_to_memfd().expect("seal font slab");
    let slab = SharedFontSlab::from_fd(fd).expect("map font slab");

    let mut renderer = CoreRenderer::new();
    renderer.set_font_slab(slab);

    assert_eq!(
        renderer.active_font_for_family(Some("Liberation Sans")),
        Some(b"LIBERATION-BYTES".as_slice())
    );
    assert_eq!(
        renderer.active_font_for_family(Some("liberation sans")),
        Some(b"LIBERATION-BYTES".as_slice())
    );
    assert_eq!(
        renderer.active_font_for_style(Some("DejaVu Sans"), 700, false),
        Some(b"DEJAVU-BOLD-BYTES".as_slice())
    );
    assert_eq!(
        renderer.active_font_for_style(Some("DejaVu Sans"), 400, true),
        Some(b"DEJAVU-ITALIC-BYTES".as_slice())
    );
    assert_eq!(
        renderer.active_font_for_style(Some("DejaVu Sans"), 900, true),
        Some(b"DEJAVU-BYTES".as_slice())
    );
    assert_eq!(
        renderer.active_font_for_family(Some("Missing Family")),
        Some(b"DEJAVU-BYTES".as_slice())
    );
    assert_eq!(
        renderer.active_font_for_family(None),
        Some(b"DEJAVU-BYTES".as_slice())
    );
}

#[cfg(target_os = "linux")]
#[test]
fn capture_resolves_requested_font_family_from_shared_font_slab() {
    use browsr_ipc::{SharedFontSlab, SharedFontSlabBuilder};

    let system_font = std::fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf").ok();
    let mut builder = SharedFontSlabBuilder::new();
    builder
        .add_font("Fallback Invalid", 400, false, b"NOT-A-VALID-TTF")
        .expect("add invalid slot 0");
    builder
        .add_font(
            "DejaVu Sans",
            400,
            false,
            system_font.as_deref().unwrap_or(b"PLACEHOLDER-TTF"),
        )
        .expect("add DejaVu Sans slot 1");
    let fd = builder.seal_to_memfd().expect("seal font slab");
    let slab = SharedFontSlab::from_fd(fd).expect("map font slab");

    let mut renderer = CoreRenderer::new();
    renderer.set_font_slab(slab);

    let matched_html = r#"<!doctype html><html><head><style>
        #heading { position: absolute; left: 20px; top: 20px; width: 200px; height: 60px; font-size: 32px; color: rgb(0, 0, 0); }
    </style></head><body style="font-family: 'DejaVu Sans', sans-serif;">
        <div id="heading">HELLO</div>
    </body></html>"#;
    let RendererToHost::Navigated {
        frame_id: matched_id,
        ..
    } = renderer
        .open_url(
            1,
            "https://example.test/matched",
            Some(matched_html),
            Vec::new(),
        )
        .expect("open matched doc")
    else {
        panic!("expected Navigated");
    };

    let RendererToHost::CaptureFrame {
        width,
        height,
        rgba: matched_rgba,
        ..
    } = renderer
        .capture(matched_id, 640, 360)
        .expect("capture matched doc")
    else {
        panic!("expected CaptureFrame");
    };
    assert_eq!((width, height), (640, 360));
    assert_eq!(matched_rgba.len(), (640 * 360 * 4) as usize);

    let fallback_html = r#"<!doctype html><html><head><style>
        #heading { position: absolute; left: 20px; top: 20px; width: 200px; height: 60px; font-size: 32px; color: rgb(0, 0, 0); }
    </style></head><body style="font-family: 'Unknown Family';">
        <div id="heading">HELLO</div>
    </body></html>"#;
    let RendererToHost::Navigated {
        frame_id: fallback_id,
        ..
    } = renderer
        .open_url(
            2,
            "https://example.test/fallback",
            Some(fallback_html),
            Vec::new(),
        )
        .expect("open fallback doc")
    else {
        panic!("expected Navigated");
    };

    let RendererToHost::CaptureFrame {
        rgba: fallback_rgba,
        ..
    } = renderer
        .capture(fallback_id, 640, 360)
        .expect("capture fallback doc")
    else {
        panic!("expected CaptureFrame");
    };

    if system_font.is_some() {
        let count_dark = |rgba: &[u8]| -> usize {
            rgba.as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[0] < 200 && px[1] < 200 && px[2] < 200)
                .count()
        };
        assert!(
            count_dark(&matched_rgba) > 0,
            "expected glyph pixels when capture resolves requested DejaVu Sans from slot 1"
        );
        assert_eq!(
            count_dark(&fallback_rgba),
            0,
            "expected no glyph pixels when capture falls back to invalid slot 0"
        );
    }
}

#[test]
fn open_url_discovers_subresource_hints_and_skips_empty_or_data_urls() {
    use browsr_ipc::{MAX_SUBRESOURCE_HINTS, WireSubresourceKind};

    let mut renderer = CoreRenderer::new();
    let plain_html = "<!doctype html><html><body><p>Plain page</p></body></html>";
    let RendererToHost::Navigated { subresources, .. } = renderer
        .open_url(
            1,
            "https://example.test/plain",
            Some(plain_html),
            Vec::new(),
        )
        .expect("open plain doc")
    else {
        panic!("expected Navigated");
    };
    assert!(subresources.is_empty());

    let rich_html = r#"<!doctype html><html><head>
        <link rel="stylesheet" href=" /styles/main.css ">
        <link rel="stylesheet" href="/styles/main.css">
        <link rel="icon" href="/favicon.ico">
        <link rel="alternate stylesheet" href="/styles/alt.css">
        <script src="/app.js"></script>
        <script src="   "></script>
        <script src="data:text/javascript,console.log(1)"></script>
        <script>window.__inline = 1;</script>
    </head><body>
        <img src="/img/hero.png">
        <img src="/img/hero.png">
        <img src="DATA:image/png;base64,AAAA">
        <img src="">
    </body></html>"#;
    let RendererToHost::Navigated { subresources, .. } = renderer
        .open_url(2, "https://example.test/rich", Some(rich_html), Vec::new())
        .expect("open rich doc")
    else {
        panic!("expected Navigated");
    };
    let page = browsr_ipc::WireReferrer {
        url: "https://example.test/rich".to_owned(),
        policy: String::new(),
    };
    assert!(
        subresources
            .iter()
            .all(|hint| hint.referrer.as_ref() == Some(&page))
    );
    let requests: Vec<_> = subresources
        .iter()
        .map(|hint| (hint.kind, hint.raw_url.as_str()))
        .collect();
    assert_eq!(
        requests,
        [
            (WireSubresourceKind::Stylesheet, "/styles/main.css"),
            (WireSubresourceKind::Stylesheet, "/styles/alt.css"),
            (WireSubresourceKind::Script, "/app.js"),
            (WireSubresourceKind::Image, "/img/hero.png"),
        ]
    );

    let mut many_imgs = String::from("<!doctype html><html><body>");
    for idx in 0..(MAX_SUBRESOURCE_HINTS + 10) {
        many_imgs.push_str(&format!(r#"<img src="/img/{idx}.png">"#));
    }
    many_imgs.push_str("</body></html>");
    let RendererToHost::Navigated { subresources, .. } = renderer
        .open_url(3, "https://example.test/many", Some(&many_imgs), Vec::new())
        .expect("open capped doc")
    else {
        panic!("expected Navigated");
    };
    assert_eq!(subresources.len(), MAX_SUBRESOURCE_HINTS);
}

#[test]
fn navigate_clears_image_cache() {
    use std::io::Cursor;

    use browsr_ipc::HostToRenderer;

    let mut renderer = CoreRenderer::new();
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(
            1,
            "https://example.test/a",
            Some("<html><body>a</body></html>"),
            Vec::new(),
        )
        .expect("open initial doc")
    else {
        panic!("expected Navigated");
    };

    let mut png_bytes = Vec::new();
    image::DynamicImage::new_rgba8(1, 1)
        .write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .expect("encode 1x1 png");

    let _ = renderer.handle_command_sync(HostToRenderer::SubresourceHeaders {
        stream_id: 1,
        status: 200,
        headers: vec![
            ("content-type".to_owned(), "image/png".to_owned()),
            (
                "x-axp-url".to_owned(),
                "https://example.test/logo.png".to_owned(),
            ),
        ],
        total_len: Some(png_bytes.len() as u64),
    });
    let _ = renderer.handle_command_sync(HostToRenderer::SubresourceChunk {
        stream_id: 1,
        seq: 0,
        bytes: png_bytes,
        eof: true,
    });
    assert_eq!(renderer.image_cache().len(), 1);

    let _ = renderer
        .navigate(
            1,
            frame_id,
            "https://example.test/b",
            Some("<html><body>b</body></html>"),
            Vec::new(),
        )
        .expect("navigate to b");
    assert!(renderer.image_cache().is_empty());
}

#[test]
fn ingest_completed_subresource_applies_external_css_and_js() {
    use browsr_ipc::HostToRenderer;

    use crate::css::Display;

    let mut renderer = CoreRenderer::new();
    let html =
        r#"<!doctype html><html><head></head><body><div id="box">before</div></body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://example.test/app", Some(html), Vec::new())
        .expect("open doc")
    else {
        panic!("expected Navigated");
    };

    let box_slot = renderer
        .dom(frame_id)
        .expect("dom")
        .iter_slots()
        .find(|slot| slot.attr("id") == Some("box"))
        .expect("box slot")
        .slot_index;
    assert_ne!(
        renderer
            .styles(frame_id)
            .expect("styles")
            .get(&box_slot)
            .map(|s| s.display),
        Some(Display::None)
    );

    let css_bytes = b"#box { display: none; }".to_vec();
    let _ = renderer.handle_command_sync(HostToRenderer::SubresourceHeaders {
        stream_id: 10,
        status: 200,
        headers: vec![(
            "content-type".to_owned(),
            "text/css; charset=utf-8".to_owned(),
        )],
        total_len: Some(css_bytes.len() as u64),
    });
    let _ = renderer.handle_command_sync(HostToRenderer::SubresourceChunk {
        stream_id: 10,
        seq: 0,
        bytes: css_bytes,
        eof: true,
    });

    if let Some(frame) = renderer.frames.get_mut(&frame_id) {
        frame.ensure_layout_fresh();
    }
    assert_eq!(
        renderer
            .styles(frame_id)
            .expect("styles after css")
            .get(&box_slot)
            .map(|s| s.display),
        Some(Display::None)
    );
    let RendererToHost::Watermark {
        mutation_seq: seq_after_css,
        cursor: cursor_after_css,
        ..
    } = renderer.watermark(frame_id).expect("watermark after css")
    else {
        panic!("expected Watermark");
    };
    assert_eq!(seq_after_css, 2);
    assert_eq!(cursor_after_css, 2);

    let js_bytes = b"document.getElementById('box').textContent = 'after-js';".to_vec();
    let _ = renderer.handle_command_sync(HostToRenderer::SubresourceHeaders {
        stream_id: 11,
        status: 200,
        headers: vec![(
            "content-type".to_owned(),
            "application/javascript".to_owned(),
        )],
        total_len: Some(js_bytes.len() as u64),
    });
    let _ = renderer.handle_command_sync(HostToRenderer::SubresourceChunk {
        stream_id: 11,
        seq: 0,
        bytes: js_bytes,
        eof: true,
    });

    assert_eq!(
        renderer
            .dom(frame_id)
            .expect("dom after js")
            .text_content(box_slot),
        "after-js"
    );
    let RendererToHost::Watermark {
        mutation_seq: seq_after_js,
        cursor: cursor_after_js,
        ..
    } = renderer.watermark(frame_id).expect("watermark after js")
    else {
        panic!("expected Watermark");
    };
    assert_eq!(seq_after_js, 3);
    assert_eq!(cursor_after_js, 3);
}

#[test]
fn primary_document_font_style_extracts_weight_and_italic() {
    use crate::dom::parse_html_chunked;

    let dom = parse_html_chunked(
        r#"<!doctype html><html><head><style>
            :root { font-family: 'DejaVu Sans', sans-serif; font-weight: 600; }
            body { font-style: oblique 12deg; }
        </style></head><body style="font-weight: bold !important;">hi</body></html>"#,
    );
    let style = primary_document_font_style(&dom);
    assert_eq!(style.family.as_deref(), Some("DejaVu Sans"));
    assert_eq!(style.weight, 700);
    assert!(style.italic);

    let override_dom = parse_html_chunked(
        r#"<!doctype html><html><head><style>
            body { font-weight: bold; font-style: italic; }
        </style></head><body style="font-weight: 500; font-style: normal;">hi</body></html>"#,
    );
    let overridden = primary_document_font_style(&override_dom);
    assert_eq!(overridden.weight, 500);
    assert!(!overridden.italic);
}

#[cfg(target_os = "linux")]
#[test]
fn capture_uses_active_font_for_style_for_bold_and_italic() {
    use browsr_ipc::{SharedFontSlab, SharedFontSlabBuilder};

    let system_font = std::fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf").ok();
    let mut builder = SharedFontSlabBuilder::new();
    builder
        .add_font("DejaVu Sans", 400, false, b"NOT-A-VALID-TTF")
        .expect("add invalid regular slot 0");
    builder
        .add_font(
            "DejaVu Sans",
            700,
            true,
            system_font.as_deref().unwrap_or(b"PLACEHOLDER-TTF"),
        )
        .expect("add bold italic slot 1");
    let fd = builder.seal_to_memfd().expect("seal font slab");
    let slab = SharedFontSlab::from_fd(fd).expect("map font slab");

    let mut renderer = CoreRenderer::new();
    renderer.set_font_slab(slab);

    let styled_html = r#"<!doctype html><html><head><style>
        body { font-family: 'DejaVu Sans', sans-serif; font-weight: bold; font-style: italic; }
        #heading { position: absolute; left: 20px; top: 20px; width: 200px; height: 60px; font-size: 32px; color: rgb(0, 0, 0); }
    </style></head><body><div id="heading">BOLD</div></body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(
            1,
            "https://example.test/bold-italic",
            Some(styled_html),
            Vec::new(),
        )
        .expect("open bold italic doc")
    else {
        panic!("expected Navigated");
    };

    let RendererToHost::CaptureFrame {
        width,
        height,
        rgba,
        ..
    } = renderer
        .capture(frame_id, 640, 360)
        .expect("capture bold italic doc")
    else {
        panic!("expected CaptureFrame");
    };
    assert_eq!((width, height), (640, 360));
    if system_font.is_some() {
        let dark_pixels = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[0] < 200 && px[1] < 200 && px[2] < 200)
            .count();
        assert!(
            dark_pixels > 0,
            "expected glyph pixels when capture resolves bold italic font from slot 1"
        );
    }
}

#[cfg(target_os = "linux")]
fn build_two_weight_slab(regular: &[u8], bold: &[u8]) -> browsr_ipc::SharedFontSlab {
    use browsr_ipc::{SharedFontSlab, SharedFontSlabBuilder};

    let mut builder = SharedFontSlabBuilder::new();
    builder
        .add_font("DejaVu Sans", 400, false, regular)
        .expect("add regular slot 0");
    builder
        .add_font("DejaVu Sans", 700, false, bold)
        .expect("add bold slot 1");
    SharedFontSlab::from_fd(builder.seal_to_memfd().expect("seal slab")).expect("map slab")
}

#[cfg(target_os = "linux")]
#[test]
fn capture_resolves_per_element_font_slots_from_shared_font_slab() {
    let regular_font = std::fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf").ok();
    let bold_font = std::fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf").ok();
    let html = r#"<!doctype html><html><head><style>
        #regular { position: absolute; left: 20px; top: 20px; width: 300px; height: 80px; font-size: 36px; color: rgb(0, 0, 0); }
        #bold { position: absolute; left: 20px; top: 400px; width: 300px; height: 80px; font-size: 36px; color: rgb(0, 0, 0); }
    </style></head><body style="font-family: 'DejaVu Sans', sans-serif;">
        <div id="regular">HELLO</div>
        <div id="bold" style="font-weight: bold">HELLO</div>
    </body></html>"#;

    let bold_bytes = bold_font
        .as_deref()
        .or(regular_font.as_deref())
        .unwrap_or(b"BOLD-PLACEHOLDER-TTF");
    let mut renderer = CoreRenderer::new();
    renderer.set_font_slab(build_two_weight_slab(b"NOT-A-VALID-TTF", bold_bytes));
    assert_ne!(
        renderer.active_font_for_style(Some("DejaVu Sans"), 400, false),
        renderer.active_font_for_style(Some("DejaVu Sans"), 700, false)
    );

    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(
            1,
            "https://example.test/per-elem-font",
            Some(html),
            Vec::new(),
        )
        .expect("open per-elem doc")
    else {
        panic!("expected Navigated");
    };
    let RendererToHost::CaptureFrame {
        width,
        height,
        rgba,
        ..
    } = renderer
        .capture(frame_id, 640, 360)
        .expect("capture per-elem doc")
    else {
        panic!("expected CaptureFrame");
    };
    assert_eq!((width, height), (640, 360));

    let count_dark = |slice: &[u8]| -> usize {
        slice
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[0] < 200 && px[1] < 200 && px[2] < 200)
            .count()
    };
    let split_byte = (180 * 640 * 4) as usize;
    if bold_font.is_some() || regular_font.is_some() {
        assert_eq!(
            count_dark(&rgba[..split_byte]),
            0,
            "expected regular element to hit invalid slot 0"
        );
        assert!(
            count_dark(&rgba[split_byte..]) > 0,
            "expected bold element to resolve valid bold slot 1"
        );
    }

    if let (Some(reg_ttf), Some(bold_ttf)) = (regular_font.as_deref(), bold_font.as_deref()) {
        renderer.set_font_slab(build_two_weight_slab(reg_ttf, bold_ttf));
        let RendererToHost::CaptureFrame {
            rgba: both_rgba, ..
        } = renderer
            .capture(frame_id, 640, 360)
            .expect("capture dual font doc")
        else {
            panic!("expected CaptureFrame");
        };
        let top_dark = count_dark(&both_rgba[..split_byte]);
        let bottom_dark = count_dark(&both_rgba[split_byte..]);
        assert!(top_dark > 0, "expected regular element glyph pixels");
        assert!(bottom_dark > 0, "expected bold element glyph pixels");
        assert_ne!(
            top_dark, bottom_dark,
            "expected distinct glyph coverage from regular vs bold font slots"
        );
    }
}

#[test]
fn eval_script_fetch_resolves_registered_response_and_data_url() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body><div id="out">init</div></body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://example.test/app", Some(html), Vec::new())
        .expect("open doc")
    else {
        panic!("expected Navigated");
    };

    renderer.register_fetch_response(
        "https://example.test/api/item",
        200,
        vec![("Content-Type".to_owned(), "application/json".to_owned())],
        r#"{"name":"Widget"}"#,
    );

    let outcome = renderer
        .eval_script(
            frame_id,
            r#"
            fetch('/api/item')
                .then(function(r) {
                    if (!r.ok || r.status !== 200 || r.headers.get('content-type') !== 'application/json') {
                        throw new Error('unexpected response metadata');
                    }
                    return r.json();
                })
                .then(function(d) {
                    document.getElementById('out').textContent = d.name;
                });
            "#,
        )
        .expect("eval fetch registered");
    assert!(outcome.dom_mutated);
    assert!(outcome.pending_fetches.is_empty());

    let out_slot = renderer
        .dom(frame_id)
        .expect("dom")
        .iter_slots()
        .find(|slot| slot.attr("id") == Some("out"))
        .expect("out slot")
        .slot_index;
    assert_eq!(
        renderer.dom(frame_id).expect("dom").text_content(out_slot),
        "Widget"
    );

    let data_outcome = renderer
        .eval_script(
            frame_id,
            r#"
            fetch('data:application/json,{"name":"Inline"}')
                .then(function(r) { return r.json(); })
                .then(function(d) {
                    document.getElementById('out').textContent = d.name;
                });
            "#,
        )
        .expect("eval fetch data url");
    assert!(data_outcome.dom_mutated);
    assert_eq!(
        renderer.dom(frame_id).expect("dom").text_content(out_slot),
        "Inline"
    );
}

#[test]
fn ingest_fetch_subresource_and_navigate_clears_fetch_cache() {
    use browsr_ipc::HostToRenderer;

    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body><div id="out">init</div></body></html>"#;
    let RendererToHost::Navigated { frame_id, .. } = renderer
        .open_url(1, "https://example.test/app", Some(html), Vec::new())
        .expect("open doc")
    else {
        panic!("expected Navigated");
    };
    let out_slot = renderer
        .dom(frame_id)
        .expect("dom")
        .iter_slots()
        .find(|slot| slot.attr("id") == Some("out"))
        .expect("out slot")
        .slot_index;

    let sub_body = br#"{"name":"FromSubresource"}"#.to_vec();
    let _ = renderer.handle_command_sync(HostToRenderer::SubresourceHeaders {
        stream_id: 21,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "fetch".to_owned()),
            (
                "x-axp-url".to_owned(),
                "https://example.test/api/sub".to_owned(),
            ),
            ("content-type".to_owned(), "application/json".to_owned()),
            ("cache-control".to_owned(), "max-age=3600".to_owned()),
        ],
        total_len: Some(sub_body.len() as u64),
    });
    let _ = renderer.handle_command_sync(HostToRenderer::SubresourceChunk {
        stream_id: 21,
        seq: 0,
        bytes: sub_body,
        eof: true,
    });
    let _ = renderer
        .eval_script(
            frame_id,
            r#"
            fetch('/api/sub')
                .then(function(r) { return r.json(); })
                .then(function(d) {
                    document.getElementById('out').textContent = d.name;
                });
            "#,
        )
        .expect("eval fetch subresource");
    assert_eq!(
        renderer.dom(frame_id).expect("dom").text_content(out_slot),
        "FromSubresource"
    );

    let _ = renderer
        .navigate(
            1,
            frame_id,
            "https://example.test/next",
            Some(html),
            Vec::new(),
        )
        .expect("navigate clears fetch cache");
    let after_nav = renderer
        .eval_script(frame_id, r#"fetch('/api/sub').catch(function() {});"#)
        .expect("eval after navigate");
    assert_eq!(after_nav.pending_fetches.len(), 1);
    assert!(after_nav.pending_fetches[0].request_id > 0);
    assert_eq!(
        after_nav.pending_fetches[0].url,
        "https://example.test/api/sub"
    );
    assert_eq!(after_nav.pending_fetches[0].method, "GET");
    assert_eq!(
        after_nav.pending_fetches[0].credentials,
        browsr_proto::WireCredentialsMode::SameOrigin
    );
}

#[test]
fn pending_fetches_emit_fetch_hint_and_re_evaluate_dom_on_ingest() {
    use browsr_ipc::{HostToRenderer, WireSubresourceHint, WireSubresourceKind};

    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><html><body>
        <div id="status">loading</div>
        <script>
            fetch('/api/items')
                .then(function(r) { return r.json(); })
                .then(function(d) {
                    document.getElementById('status').textContent = d.label;
                })
                .catch(function() {});
        </script>
    </body></html>"#;
    let RendererToHost::Navigated {
        frame_id,
        subresources,
        ..
    } = renderer
        .open_url(1, "https://example.test/page", Some(html), Vec::new())
        .expect("open doc with pending fetch")
    else {
        panic!("expected Navigated");
    };

    assert_eq!(subresources.len(), 1);
    assert!(subresources[0].request_id.is_some());
    assert_eq!(
        subresources[0],
        WireSubresourceHint {
            kind: WireSubresourceKind::Fetch,
            raw_url: "https://example.test/api/items".to_owned(),
            method: Some("GET".to_owned()),
            headers: Vec::new(),
            body: None,
            credentials: WireCredentialsMode::SameOrigin,
            timeout_ms: None,
            request_id: subresources[0].request_id,
            revalidation_etag: None,
            request_origin: subresources[0].request_origin.clone(),
            referrer: Some(browsr_ipc::WireReferrer {
                url: "https://example.test/page".to_owned(),
                policy: String::new(),
            }),
            ..WireSubresourceHint::get(WireSubresourceKind::Fetch, "")
        }
    );
    let status_slot = renderer
        .dom(frame_id)
        .expect("dom")
        .iter_slots()
        .find(|slot| slot.attr("id") == Some("status"))
        .expect("status slot")
        .slot_index;
    assert_eq!(
        renderer
            .dom(frame_id)
            .expect("dom")
            .text_content(status_slot),
        "loading"
    );

    let body = br#"{"label":"loaded"}"#.to_vec();
    let req_id = subresources[0].request_id.expect("request_id").to_string();
    let _ = renderer.handle_command_sync(HostToRenderer::SubresourceHeaders {
        stream_id: 31,
        status: 200,
        headers: vec![
            ("x-axp-kind".to_owned(), "fetch".to_owned()),
            ("x-axp-request-id".to_owned(), req_id),
            (
                "x-axp-url".to_owned(),
                "https://example.test/api/items".to_owned(),
            ),
            ("content-type".to_owned(), "application/json".to_owned()),
        ],
        total_len: Some(body.len() as u64),
    });
    let _ = renderer.handle_command_sync(HostToRenderer::SubresourceChunk {
        stream_id: 31,
        seq: 0,
        bytes: body,
        eof: true,
    });
    let updated_slot = renderer
        .dom(frame_id)
        .expect("dom after fetch ingest")
        .iter_slots()
        .find(|slot| slot.attr("id") == Some("status"))
        .expect("updated status slot")
        .slot_index;
    let dom_after = renderer.dom(frame_id).expect("dom after fetch ingest");
    assert_eq!(dom_after.text_content(updated_slot), "loaded");
    let RendererToHost::Watermark {
        mutation_seq,
        cursor,
        ..
    } = renderer.watermark(frame_id).expect("watermark after fetch")
    else {
        panic!("expected Watermark");
    };
    assert_eq!((mutation_seq, cursor), (2, 2));
}

#[cfg(target_os = "linux")]
#[test]
fn active_font_for_style_matches_comma_separated_fallback_list() {
    use browsr_ipc::{SharedFontSlab, SharedFontSlabBuilder};

    let mut builder = SharedFontSlabBuilder::new();
    builder
        .add_font("DejaVu Sans", 400, false, b"DEJAVU-BYTES")
        .expect("add DejaVu Sans");
    builder
        .add_font("Liberation Sans", 400, false, b"LIBERATION-BYTES")
        .expect("add Liberation Sans");
    let fd = builder.seal_to_memfd().expect("seal font slab");
    let slab = SharedFontSlab::from_fd(fd).expect("map font slab");

    let mut renderer = CoreRenderer::new();
    renderer.set_font_slab(slab);

    assert_eq!(
        renderer.active_font_for_style(
            Some("Missing Font, 'Liberation Sans', sans-serif"),
            400,
            false,
        ),
        Some(b"LIBERATION-BYTES".as_slice())
    );
    assert_eq!(
        renderer.active_font_for_style(Some("\"Missing One\", 'Missing Two'"), 400, false,),
        Some(b"DEJAVU-BYTES".as_slice())
    );
}

#[cfg(target_os = "linux")]
#[test]
fn active_font_for_style_maps_generic_families_in_bundled_web_slab() {
    let slab = crate::fonts::build_bundled_web_font_slab().expect("build web slab");
    let mut renderer = CoreRenderer::new();
    renderer.set_font_slab(slab);

    assert_eq!(
        renderer.active_font_for_style(Some("sans-serif"), 400, false),
        Some(resolve_bundled_web_font(
            Some("Liberation Sans"),
            400,
            false
        ))
    );
    assert_eq!(
        renderer.active_font_for_style(Some("Arial"), 700, true),
        Some(resolve_bundled_web_font(Some("Liberation Sans"), 700, true))
    );
    assert_eq!(
        renderer.active_font_for_style(Some("system-ui"), 700, true),
        Some(resolve_bundled_web_font(Some("Liberation Sans"), 700, true))
    );
    assert_eq!(
        renderer.active_font_for_style(Some("monospace"), 400, false),
        Some(resolve_bundled_web_font(
            Some("Liberation Mono"),
            400,
            false
        ))
    );
    assert_eq!(
        renderer.active_font_for_style(Some("Courier New"), 700, true),
        Some(resolve_bundled_web_font(Some("Liberation Mono"), 700, true))
    );
    assert_eq!(
        renderer.active_font_for_style(Some("Times New Roman"), 400, false),
        Some(resolve_bundled_web_font(
            Some("Liberation Serif"),
            400,
            false
        ))
    );
    assert_eq!(
        renderer.active_font_for_style(None, 700, false),
        Some(resolve_bundled_web_font(
            Some("Liberation Serif"),
            700,
            false
        ))
    );
    assert_ne!(
        renderer.active_font_for_style(None, 700, false),
        Some(resolve_bundled_web_font(
            Some("Liberation Serif"),
            400,
            false
        ))
    );
    assert_eq!(
        renderer.active_font_for_style(None, 400, true),
        Some(resolve_bundled_web_font(
            Some("Liberation Serif"),
            400,
            true
        ))
    );
    assert_eq!(
        renderer.active_font_for_style(Some("Orlo Sans"), 400, false),
        Some(resolve_bundled_web_font(Some("Orlo Sans"), 400, false))
    );
    assert_eq!(
        renderer.active_font_for_style(Some("Orlo Mono"), 400, false),
        Some(resolve_bundled_web_font(Some("Orlo Mono"), 400, false))
    );
}
