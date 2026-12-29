//! Tests of `IntersectionObserver` on pages that scroll and change.

use axp_browser_ipc::{RendererToHost, WireInputEvent};

use crate::engine::CoreRenderer;

fn open(body: &str, script: &str) -> (CoreRenderer, u64) {
    let html = format!(
        "<!doctype html><style>body{{margin:0}} #out{{position:absolute;display:none}}
         .box{{height:100px;width:100px}}</style><p id=out></p>{body}
         <script>const el = id => document.getElementById(id);
         const log = t => {{ el('out').textContent += t + ';'; }};
         const report = list => list.forEach(e => log([e.target.id, e.isIntersecting,
             e.intersectionRatio, Math.round(e.boundingClientRect.top)].join()));
         {script}</script>"
    );
    let mut renderer = CoreRenderer::new();
    let reply = renderer.open_url(1, "https://a.example/", Some(&html), Vec::new());
    let page = match reply.expect("open") {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("unexpected reply: {other:?}"),
    };
    let frame = renderer.frames.get_mut(&page).expect("frame");
    frame.resize_viewport((800, 600));
    (renderer, page)
}

/// Run a tick and return what the page logged since the last call.
fn tick(renderer: &mut CoreRenderer, page: u64) -> String {
    renderer.tick_frame(page, 16).expect("tick");
    let dom = renderer.dom(page).expect("dom");
    let slot = dom.iter_slots().find(|slot| slot.attr("id") == Some("out"));
    let text = dom.text_content(slot.expect("out").slot_index);
    renderer
        .eval_script(page, "el('out').textContent = ''")
        .expect("clear");
    text
}

fn wheel(renderer: &mut CoreRenderer, page: u64, dy: f32) {
    renderer
        .handle_input_event(page, WireInputEvent::Wheel { dx: 0.0, dy })
        .expect("wheel");
}

#[test]
fn an_element_reports_when_it_comes_into_view_and_leaves() {
    let (mut renderer, page) = open(
        "<div style='height:1000px'></div><div id=a class=box></div><div style='height:2000px'></div>",
        "new IntersectionObserver(report).observe(el('a'));",
    );
    assert_eq!(tick(&mut renderer, page), "a,false,0,1000;");
    assert_eq!(tick(&mut renderer, page), "");
    wheel(&mut renderer, page, 450.0);
    assert_eq!(tick(&mut renderer, page), "a,true,0.5,550;");
    wheel(&mut renderer, page, 20.0);
    assert_eq!(tick(&mut renderer, page), "");
    wheel(&mut renderer, page, 1000.0);
    assert_eq!(tick(&mut renderer, page), "a,false,0,-470;");
}

#[test]
fn an_endless_list_loads_more_until_the_view_is_full() {
    let (mut renderer, page) = open(
        "<div id=list></div><div id=end style='height:1px'></div>",
        "new IntersectionObserver(list => {
             if (!list.at(-1).isIntersecting) return;
             el('list').insertAdjacentHTML('beforeend', '<div style=height:700px></div>');
             log('more');
         }).observe(el('end'));",
    );
    assert_eq!(tick(&mut renderer, page), "more;");
    assert_eq!(tick(&mut renderer, page), "");
    for _ in 0..3 {
        wheel(&mut renderer, page, 5000.0);
        assert_eq!(tick(&mut renderer, page), "more;");
        assert_eq!(tick(&mut renderer, page), "");
    }
}

#[test]
fn thresholds_and_margins_count() {
    let (mut renderer, page) = open(
        "<div style='height:700px'></div><div id=a class=box></div><div style='height:2000px'></div>",
        "const near = new IntersectionObserver(report, {rootMargin: '0px 0px 200px'});
         near.observe(el('a'));
         new IntersectionObserver(list => log(list.map(e => e.intersectionRatio)),
             {threshold: [0, 0.25, 0.5, 1]}).observe(el('a'));
         log(near.rootMargin);
         try { new IntersectionObserver(report, {rootMargin: '2em'}); } catch (e) { log(e.name); }",
    );
    assert_eq!(
        tick(&mut renderer, page),
        "0px 0px 200px 0px;SyntaxError;a,true,1,700;0;"
    );
    for (dy, seen) in [(110.0, "0.1;"), (10.0, ""), (10.0, "0.3;"), (70.0, "1;")] {
        wheel(&mut renderer, page, dy);
        assert_eq!(tick(&mut renderer, page), seen, "{dy}");
    }
}

#[test]
fn boxes_that_clip_hide_an_element() {
    let (mut renderer, page) = open(
        "<div id=scroller style='height:200px;overflow:auto'>
         <div style='height:500px'></div><div id=a class=box></div></div>
         <div id=b class=box style='display:none'></div>",
        "const seen = new IntersectionObserver(report);
         seen.observe(el('a')); seen.observe(el('b'));
         new IntersectionObserver(list => log('in ' + list[0].isIntersecting),
             {root: el('scroller')}).observe(el('a'));",
    );
    assert_eq!(
        tick(&mut renderer, page),
        "a,false,0,500;b,false,0,0;in false;"
    );
    renderer
        .eval_script(
            page,
            "el('scroller').scrollTop = 400; el('b').style.display = 'block'",
        )
        .expect("scroll");
    assert_eq!(
        tick(&mut renderer, page),
        "a,true,1,100;b,true,1,200;in true;"
    );
}

#[test]
fn observers_stop_when_scripts_ask() {
    let (mut renderer, page) = open(
        "<div id=a class=box></div><div id=b class=box></div>",
        "const all = new IntersectionObserver(report);
         all.observe(el('a')); all.observe(el('b')); all.unobserve(el('a'));
         const off = new IntersectionObserver(report); off.observe(el('a')); off.disconnect();
         log(all.takeRecords().length + ' ' + (all instanceof IntersectionObserver) + ' '
             + ('intersectionRatio' in IntersectionObserverEntry.prototype));",
    );
    assert_eq!(tick(&mut renderer, page), "0 true true;b,true,1,100;");
}

#[test]
fn a_frame_below_the_view_hides_its_elements() {
    let (mut renderer, page) = open(
        "<div style='height:1000px'></div><iframe id=f style='border:0;height:100px'></iframe>
         <div style='height:2000px'></div>",
        "window.log = log;
         el('f').srcdoc = '<body style=margin:0><div id=a style=height:50px></div><script>'
             + 'new IntersectionObserver(l => parent.log(l[0].isIntersecting + \" \" '
             + '+ l[0].intersectionRect.top)).observe(document.getElementById(\"a\"))<\\/script>';",
    );
    let mut first = tick(&mut renderer, page);
    first += &tick(&mut renderer, page);
    assert_eq!(first, "false 0;");
    wheel(&mut renderer, page, 600.0);
    assert_eq!(tick(&mut renderer, page), "true 0;");
}
