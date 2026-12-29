//! Tests of transitions and animations in the frames of an open page.

use axp_browser_ipc::{HostToRenderer, RendererToHost, WireInputEvent, WirePageAttention};

use super::iframe_input_tests::attach_agent_doc;
use crate::engine::CoreRenderer;

struct Page(CoreRenderer, u64);

impl Page {
    fn open(html: &str) -> Self {
        let mut renderer = CoreRenderer::new();
        renderer.set_page_size(100, 100);
        let reply = renderer
            .open_url(1, "https://a.example/", Some(html), Vec::new())
            .expect("open");
        let RendererToHost::Navigated { frame_id, .. } = reply else {
            panic!("unexpected reply: {reply:?}");
        };
        Self(renderer, frame_id)
    }

    /// Let `ms` pass and show a frame. Return the time until the next one.
    fn tick(&mut self, ms: u64) -> Option<u64> {
        let reply = self.0.handle_command_sync(HostToRenderer::TickFrame {
            frame_id: self.1,
            advance_ms: ms,
            run_raf: true,
            document_epoch: None,
            attention: Some(WirePageAttention::Focused),
        });
        match reply {
            RendererToHost::TickFrameResult { next_due_ms, .. } => next_due_ms,
            other => panic!("unexpected reply: {other:?}"),
        }
    }

    fn run(&mut self, script: &str) {
        self.0.eval_script(self.1, script).expect("script");
    }

    /// Return the red, green, and blue of the painted pixel at `at`.
    fn pixel(&mut self, (x, y): (usize, usize)) -> [u8; 3] {
        let reply = self.0.capture_page(self.1, 100, 100, false, true);
        let RendererToHost::CaptureFrame { width, rgba, .. } = reply.expect("capture") else {
            panic!("no picture");
        };
        let at = (y * width as usize + x) * 4;
        [rgba[at], rgba[at + 1], rgba[at + 2]]
    }

    fn seq(&self) -> u64 {
        self.0.frames[&self.1].mutation_seq
    }
}

const BOX: &str = "margin:0} #box{width:50px;height:50px;background:rgb(0,0,0)";

#[test]
fn a_page_without_scripts_paints_its_keyframes_until_they_end() {
    let mut page = Page::open(&format!(
        "<!doctype html><style>body{{{BOX};animation:go 100ms linear}}
        @keyframes go{{from{{background:rgb(0,0,0)}}to{{background:rgb(200,0,0)}}}}</style>
        <div id=box></div>"
    ));
    assert_eq!(page.tick(16), Some(16));
    assert_eq!(page.pixel((10, 10)), [0, 0, 0]);
    page.tick(16);
    let seq = page.seq();
    page.tick(50);
    assert_eq!(page.pixel((10, 10)), [100, 0, 0]);
    assert!(page.seq() > seq, "the host must paint again");
    page.tick(60);
    assert_eq!(page.pixel((10, 10)), [0, 0, 0]);
    let seq = page.seq();
    assert_eq!(page.tick(16), None, "nothing moves any more");
    assert_eq!(page.seq(), seq);
}

#[test]
fn a_hover_transition_moves_in_a_page_without_scripts() {
    let mut page = Page::open(&format!(
        "<!doctype html><style>body{{{BOX};transition:background-color 100ms linear}}
        #box:hover{{background:rgb(0,200,0)}}</style><div id=box></div>"
    ));
    page.tick(16);
    page.0
        .handle_input_event(page.1, WireInputEvent::PointerMove { x: 10, y: 10 })
        .expect("move");
    page.tick(16);
    page.tick(50);
    assert_eq!(page.pixel((10, 10)), [0, 100, 0]);
    page.tick(60);
    assert_eq!(page.pixel((10, 10)), [0, 200, 0]);
    assert_eq!(page.tick(16), None);
}

#[test]
fn a_change_after_a_forced_layout_starts_from_the_read_style() {
    let mut page = Page::open(&format!(
        "<!doctype html><style>body{{{BOX}}}</style><div id=box></div><script>1</script>"
    ));
    page.tick(16);
    page.run(
        "box.style.transition = 'none'; box.style.background = 'rgb(200,0,0)';
         box.offsetWidth;
         box.style.transition = 'background-color 1000s linear -500s';
         box.style.background = 'rgb(0,0,0)';",
    );
    assert_eq!(page.tick(16), Some(16));
    assert_eq!(page.pixel((10, 10)), [100, 0, 0]);
    page.run("document.getAnimations()[0].finish()");
    page.tick(16);
    assert_eq!(page.pixel((10, 10)), [0, 0, 0]);
    assert_eq!(page.tick(16), None);
}

#[test]
fn a_script_animation_paints_and_wakes_the_host() {
    let mut page = Page::open(&format!(
        "<!doctype html><style>body{{{BOX}}}</style><div id=box></div><script>1</script>"
    ));
    page.tick(16);
    page.run(
        "box.animate({background: ['rgb(0,0,0)', 'rgb(0,0,200)']},
        {duration: 1e6, delay: -5e5})",
    );
    assert_eq!(page.tick(16), Some(16));
    assert_eq!(page.pixel((10, 10)), [0, 0, 100]);
    page.run("box.getAnimations()[0].finish()");
    page.tick(16);
    assert_eq!(page.pixel((10, 10)), [0, 0, 0]);
    assert_eq!(page.tick(16), None);
}

#[test]
fn an_iframe_of_another_site_moves_too() {
    let mut page = Page::open(
        "<!doctype html><style>body{margin:0}</style>
        <iframe style='width:60px;height:60px;border:0;display:block'></iframe>",
    );
    let html = format!(
        "<!doctype html><style>body{{{BOX};animation:go 100ms linear both}}
        @keyframes go{{from{{background:rgb(0,0,0)}}to{{background:rgb(200,0,0)}}}}</style>
        <div id=box></div>"
    );
    attach_agent_doc(&mut page.0, page.1, &html);
    page.tick(16);
    page.tick(16);
    page.tick(50);
    assert_eq!(page.pixel((10, 10)), [100, 0, 0]);
    page.tick(60);
    assert_eq!(page.pixel((10, 10)), [200, 0, 0]);
    assert_eq!(page.tick(16), None);
}

#[test]
fn an_animated_transform_moves_a_box_as_far_as_a_fixed_one() {
    let mut page = Page::open(&format!(
        "<!doctype html><style>body{{{BOX};animation:go 100ms linear both}}
        @keyframes go{{from{{transform:translateX(0)}}to{{transform:translateX(40px)}}}}</style>
        <div id=box></div>"
    ));
    page.tick(16);
    page.tick(16);
    page.tick(50);
    assert_eq!(page.pixel((18, 10)), [255; 3]);
    assert_eq!(page.pixel((22, 10)), [0; 3]);
    assert_eq!(page.pixel((68, 10)), [0; 3]);
    page.tick(25);
    assert_eq!(page.pixel((28, 10)), [255; 3]);
    assert_eq!(page.pixel((32, 10)), [0; 3]);
}

#[test]
fn an_animated_rotation_turns_a_box_around_its_centre() {
    let mut page = Page::open(
        "<!doctype html><style>body{margin:0}
        #box{margin:20px;width:40px;height:40px;background:rgb(0,0,0);animation:go 100ms linear both}
        @keyframes go{to{transform:rotate(360deg)}}</style><div id=box></div>",
    );
    page.tick(16);
    page.tick(16);
    for turn in ["quarter", "half", "three quarters"] {
        page.tick(25);
        for at in [(23, 23), (57, 23), (23, 57), (57, 57)] {
            assert_eq!(page.pixel(at), [0; 3], "{turn}: {at:?}");
        }
        assert_eq!(page.pixel((15, 40)), [255; 3]);
        assert_eq!(page.pixel((65, 40)), [255; 3]);
    }
}

#[test]
fn a_box_that_turns_at_the_edge_stays_visible_and_adds_no_scroll_height() {
    let mut page = Page::open(
        "<!doctype html><style>body{margin:0}
        #box{margin-top:60px;width:40px;height:40px;background:rgb(0,0,0);transform:rotate(180deg)}
        </style><div id=box></div><script>document.title = document.documentElement.scrollHeight</script>",
    );
    page.tick(16);
    assert_eq!(page.pixel((20, 80)), [0; 3]);
    page.run("if (document.documentElement.scrollHeight !== 100) throw Error(document.documentElement.scrollHeight)");
}

#[test]
fn a_fixed_rotation_turns_a_box_around_its_centre() {
    let mut page = Page::open(
        "<!doctype html><style>body{margin:0}
        #box{margin:20px;width:40px;height:40px;background:rgb(0,0,0);transform:rotate(90deg)}
        </style><div id=box></div>",
    );
    for at in [(23, 23), (57, 23), (23, 57), (57, 57)] {
        assert_eq!(page.pixel(at), [0; 3], "{at:?}");
    }
    assert_eq!(page.pixel((15, 40)), [255; 3]);
    assert_eq!(page.pixel((65, 40)), [255; 3]);
}
