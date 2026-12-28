//! The painter shows the present page when it reuses the layout that a script asked for.

use axp_browser_ipc::RendererToHost;

use super::CoreRenderer;

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 128, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

/// Open a page with `body`, whose `step()` runs in each later timer turn.
fn open(renderer: &mut CoreRenderer, body: &str, step: &str) -> u64 {
    let html = format!(
        "<!doctype html><style>.box{{width:40px;height:20px;background:red}}</style>\
         <body style='margin:0'>{body}<script>\
         var turn = 0; function box(id) {{ return document.getElementById(id); }}\
         setInterval(function() {{ turn++; {step} }}, 10);</script></body>"
    );
    match renderer
        .open_url(1, "https://a.example/", Some(&html), Vec::new())
        .expect("open")
    {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("unexpected: {other:?}"),
    }
}

fn pixel(renderer: &mut CoreRenderer, fid: u64, x: usize, y: usize) -> [u8; 4] {
    match renderer.capture(fid, 1280, 720).expect("capture") {
        RendererToHost::CaptureFrame { width, rgba, .. } => {
            let at = (y * width as usize + x) * 4;
            rgba[at..at + 4].try_into().expect("pixel")
        }
        other => panic!("unexpected: {other:?}"),
    }
}

/// Run one timer turn, and return the pixel at `(x, y)` after it.
fn pixel_after_turn(renderer: &mut CoreRenderer, fid: u64, x: usize, y: usize) -> [u8; 4] {
    renderer.tick_frame(fid, 10).expect("tick");
    pixel(renderer, fid, x, y)
}

#[test]
fn a_new_color_shows_when_the_script_reads_the_layout() {
    let mut renderer = CoreRenderer::new();
    let fid = open(
        &mut renderer,
        "<div id=a class=box></div><div id=b class=box></div>",
        "if (turn == 2) box('a').style.background = 'green';\
         if (turn == 3) box('b').style.height = '30px';\
         if (turn == 4) box('a').style.background = 'blue';\
         box('a').offsetWidth;",
    );
    assert_eq!(pixel_after_turn(&mut renderer, fid, 5, 5), RED);
    assert_eq!(pixel_after_turn(&mut renderer, fid, 5, 5), GREEN);
    // The size of another box changes, so the script layout changes only partly.
    assert_eq!(pixel_after_turn(&mut renderer, fid, 5, 45), RED);
    assert_eq!(pixel(&mut renderer, fid, 5, 5), GREEN);
    assert_eq!(pixel_after_turn(&mut renderer, fid, 5, 5), BLUE);
}

#[test]
fn inherited_changes_reach_the_boxes_inside() {
    let mut renderer = CoreRenderer::new();
    let fid = open(
        &mut renderer,
        "<div id=a style='font-size:10px;visibility:visible'>\
         <div style='width:40px;height:2em;background:red'></div></div>\
         <div class=box style='background:green'></div>",
        "if (turn == 2) box('a').style.fontSize = '20px';\
         if (turn == 3) box('a').style.visibility = 'hidden';\
         box('a').offsetWidth;",
    );
    assert_eq!(pixel_after_turn(&mut renderer, fid, 5, 25), GREEN);
    assert_eq!(pixel_after_turn(&mut renderer, fid, 5, 25), RED);
    assert_eq!(
        pixel_after_turn(&mut renderer, fid, 5, 25),
        [255, 255, 255, 255]
    );
}

#[test]
fn fixed_and_sticky_boxes_stay_in_place_on_a_scrolled_page() {
    let mut renderer = CoreRenderer::new();
    let fid = open(
        &mut renderer,
        "<div id=a class=box style='position:fixed;top:0;left:0'></div>\
         <div style='height:5000px'>\
         <div class=box style='position:sticky;top:30px;background:green'></div></div>",
        "box('a').style.width = (40 + turn) + 'px'; box('a').offsetWidth;",
    );
    assert_eq!(pixel_after_turn(&mut renderer, fid, 5, 5), RED);
    let frame = renderer.frames.get_mut(&fid).expect("frame");
    frame.viewport.scroll_y = 300.0;
    frame.layout_dirty = true;
    assert_eq!(pixel(&mut renderer, fid, 5, 5), RED);
    assert_eq!(pixel(&mut renderer, fid, 5, 35), GREEN);
}

#[test]
fn hover_styles_and_hidden_elements_stay() {
    let mut renderer = CoreRenderer::new();
    let fid = open(
        &mut renderer,
        "<style>#a:hover{background:green}</style>\
         <div id=a class=box></div><div id=ad class=box></div>",
        "box('a').style.width = (40 + turn) + 'px'; box('a').offsetWidth;",
    );
    let frame = renderer.frames.get_mut(&fid).expect("frame");
    let hovered = frame
        .dom
        .iter_slots()
        .find(|slot| slot.attr("id") == Some("a"))
        .map(|slot| (slot.slot_index, slot.generation));
    frame.hovered_slot = hovered;
    frame.cosmetic_selectors = vec!["#ad".to_owned()];
    frame.dom.mark_full_style_dirty();
    (frame.styles_dirty, frame.layout_dirty) = (true, true);
    assert_eq!(pixel_after_turn(&mut renderer, fid, 5, 5), GREEN);
    assert_eq!(pixel(&mut renderer, fid, 5, 25), [255, 255, 255, 255]);
}

#[test]
fn a_box_that_appears_moves_the_boxes_below() {
    // The script shows a box itself, through a class of its parent, through a class of its
    // neighbor, or as a pseudo-element, and hides it again.
    let cases = [
        (
            "<div id=a class=box style='display:none'></div>",
            "box('a').style.display = on ? 'block' : 'none';",
        ),
        (
            "<style>.box.in{display:none}.on .box.in{display:block}</style><div id=a><div class='box in'></div></div>",
            "box('a').className = on ? 'on' : '';",
        ),
        (
            "<style>.box.in{display:none}.on + .box.in{display:block}</style><div id=a></div><div class='box in'></div>",
            "box('a').className = on ? 'on' : '';",
        ),
        (
            "<style>.on::before{content:'';display:block;width:40px;height:20px;background:red}</style><div id=a></div>",
            "box('a').className = on ? 'on' : '';",
        ),
    ];
    for (body, show) in cases {
        let mut renderer = CoreRenderer::new();
        let fid = open(
            &mut renderer,
            &format!("{body}<div id=z class=box style='background:green'></div>"),
            &format!("var on = turn % 2 == 0; {show} box('z').offsetTop;"),
        );
        for seen in [GREEN, RED, GREEN, RED] {
            assert_eq!(pixel_after_turn(&mut renderer, fid, 5, 5), seen, "{body}");
        }
    }
}

#[test]
fn a_new_page_does_not_keep_the_layout_of_the_old_page() {
    let page = |color: &str, height: u32| {
        format!(
            "<!doctype html><body style='margin:0'>\
             <div id=a style='width:40px;height:{height}px;background:{color}'></div>\
             <script>setInterval(function() {{ document.getElementById('a').offsetWidth }}, 10)</script>\
             </body>"
        )
    };
    let mut renderer = CoreRenderer::new();
    let opened = renderer.open_url(1, "https://a.example/", Some(&page("red", 20)), Vec::new());
    let RendererToHost::Navigated { frame_id, .. } = opened.expect("open") else {
        panic!("not opened");
    };
    assert_eq!(pixel_after_turn(&mut renderer, frame_id, 5, 5), RED);
    // Both pages have the same number of elements and changes.
    renderer
        .navigate(
            1,
            frame_id,
            "https://a.example/b",
            Some(&page("green", 40)),
            Vec::new(),
        )
        .expect("navigate");
    assert_eq!(pixel(&mut renderer, frame_id, 5, 5), GREEN);
    assert_eq!(pixel(&mut renderer, frame_id, 5, 35), GREEN);
}
