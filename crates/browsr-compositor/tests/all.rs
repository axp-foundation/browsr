//! Integration tests for `browsr-compositor`.

use browsr_compositor::{
    CompositorError, CompositorFrameInput, MAX_FULL_PAGE_HEIGHT, OverlayKind, OverlayLayer,
    WebPaneSurface, composite_frame, finalize_agent_capture, stitch_full_page,
};
use browsr_present::{
    DamageRect, MAX_ENCODED_CAPTURE_BYTES, SensitiveReason, SensitiveRect, decode_rgba_png,
};
use browsr_ui::{LayoutInput, PixelRect, TabLayoutItem};

#[test]
fn mask_before_crop_redacts_surviving_pixels() {
    let w = 64u32;
    let h = 64u32;
    let rgba = vec![0xFFu8; (w * h * 4) as usize];
    let sensitive = [SensitiveRect {
        rect: DamageRect {
            x: 10,
            y: 10,
            width: 20,
            height: 20,
        },
        reason: SensitiveReason::PasswordInput,
    }];
    let crop = DamageRect {
        x: 20,
        y: 20,
        width: 20,
        height: 20,
    };

    let capture = finalize_agent_capture(
        w,
        h,
        rgba,
        &sensitive,
        Some(crop),
        1_024,
        MAX_ENCODED_CAPTURE_BYTES,
    )
    .expect("capture should succeed");

    assert_eq!(capture.redacted_regions, 1);
    assert_eq!(capture.width, 20);
    assert_eq!(capture.height, 20);

    let (dec_w, dec_h, decoded) =
        decode_rgba_png(&capture.png_bytes).expect("output PNG should decode");
    assert_eq!((dec_w, dec_h), (20, 20));
    // Pixel (0, 0) in cropped image corresponds to (20, 20) in original (inside sensitive rect).
    assert_eq!(&decoded[0..4], &[0x18, 0x18, 0x18, 0xFF]);
    // Pixel (19, 19) in cropped image corresponds to (39, 39) in original (outside sensitive rect).
    let last = ((19 * 20 + 19) * 4) as usize;
    assert_eq!(&decoded[last..last + 4], &[0xFF, 0xFF, 0xFF, 0xFF]);
}

#[test]
fn full_page_budget_guard_rejects_excess_height() {
    let slice = vec![0u8; (16 * 8 * 4) as usize];
    let err = stitch_full_page(&[(8, &slice)], 16, MAX_FULL_PAGE_HEIGHT + 1, None)
        .expect_err("height above MAX_FULL_PAGE_HEIGHT must fail");
    assert!(matches!(err, CompositorError::BudgetExceeded { .. }));
}

#[test]
fn composite_frame_renders_chrome_pane_and_overlay() {
    let layout_input = LayoutInput {
        window_id: 1,
        tabs: vec![TabLayoutItem {
            tab_id: 7,
            title: "Fixture".to_owned(),
            url: "https://example.test/".to_owned(),
            active: true,
            agent_active: false,
        }],
        ..LayoutInput::default()
    };

    let pane_rgba = vec![0x22u8; (320 * 240 * 4) as usize];
    let panes = [WebPaneSurface {
        tab_id: 7,
        width: 320,
        height: 240,
        rgba: pane_rgba,
    }];
    let modal_rect = PixelRect {
        x: 300,
        y: 200,
        width: 120,
        height: 80,
    };
    let overlays = [OverlayLayer {
        kind: OverlayKind::Modal,
        rect: modal_rect,
        label: "Confirm".to_owned(),
        fill_rgba: None,
    }];

    let frame = composite_frame(&CompositorFrameInput {
        width: 800,
        height: 600,
        layout_input: &layout_input,
        web_panes: &panes,
        overlays: &overlays,
        frame_rev: 42,
    })
    .expect("composite_frame should succeed");

    assert_eq!(frame.width, 800);
    assert_eq!(frame.height, 600);
    assert_eq!(frame.frame_rev, 42);
    assert_eq!(frame.rgba.len(), 800 * 600 * 4);

    // Verify modal interior has distinct non-blank pixels (default modal red).
    let modal_off = ((210 * 800 + 310) * 4) as usize;
    assert_eq!(
        &frame.rgba[modal_off..modal_off + 4],
        &[0xDC, 0x26, 0x26, 0xFF]
    );

    // Verify web pane blitted pixels appear inside the active pane rect.
    let (_, pane_rect) = frame.layout.panes[0];
    let pane_off = (((pane_rect.y + 4) * 800 + pane_rect.x + 4) * 4) as usize;
    assert_eq!(
        &frame.rgba[pane_off..pane_off + 4],
        &[0x22, 0x22, 0x22, 0x22]
    );
}

#[test]
#[ignore]
fn profile_compositor_split_pane_frames() {
    use browsr_compositor::composite_frame_scene;
    use browsr_ui::{SplitAxis, SplitNode, compute_frame_scene};

    let layout_input = LayoutInput {
        window_id: 1,
        tabs: vec![
            TabLayoutItem {
                tab_id: 1,
                title: "Left Pane".to_owned(),
                url: "https://left.example/".to_owned(),
                active: true,
                agent_active: false,
            },
            TabLayoutItem {
                tab_id: 2,
                title: "Right Pane".to_owned(),
                url: "https://right.example/".to_owned(),
                active: false,
                agent_active: false,
            },
        ],
        split_tree: Some(SplitNode::Split {
            axis: SplitAxis::Horizontal,
            ratio_milli: 500,
            first: Box::new(SplitNode::Leaf { tab_id: 1 }),
            second: Box::new(SplitNode::Leaf { tab_id: 2 }),
        }),
        ..LayoutInput::default()
    };

    let scene = compute_frame_scene(&layout_input, 1280, 800, 1.0, 1);
    assert_eq!(scene.layout.panes.len(), 2);
    let (_, left_rect) = scene.layout.panes[0];
    let (_, right_rect) = scene.layout.panes[1];

    let panes = [
        WebPaneSurface {
            tab_id: 1,
            width: left_rect.width,
            height: left_rect.height,
            rgba: [0xFF, 0x00, 0x00, 0xFF].repeat((left_rect.width * left_rect.height) as usize),
        },
        WebPaneSurface {
            tab_id: 2,
            width: right_rect.width,
            height: right_rect.height,
            rgba: [0x00, 0x00, 0xFF, 0xFF].repeat((right_rect.width * right_rect.height) as usize),
        },
    ];
    let overlays = [OverlayLayer {
        kind: OverlayKind::Modal,
        rect: PixelRect {
            x: 480,
            y: 300,
            width: 320,
            height: 200,
        },
        label: "Confirm".to_owned(),
        fill_rgba: None,
    }];

    let mut last_rgba = Vec::new();
    for i in 0..100u64 {
        let frame = composite_frame_scene(&scene, &panes, &overlays, i)
            .expect("composite_frame_scene should succeed");
        last_rgba = frame.rgba;
    }
    assert_eq!(last_rgba.len(), 1280 * 800 * 4);
    let mut checksum: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in &last_rgba {
        checksum ^= u64::from(b);
        checksum = checksum.wrapping_mul(0x0100_0000_01b3);
    }
    eprintln!("COMPOSITOR_CHECKSUM={checksum:016x}");
}
