//! Tests of `ResizeObserver` on pages that change.

use axp_browser_ipc::RendererToHost;

use crate::engine::CoreRenderer;

fn open(body: &str, script: &str) -> (CoreRenderer, u64) {
    let html = format!(
        "<!doctype html><style>body{{margin:0}} #out{{position:absolute;display:none}}</style>
         <p id=out></p>{body}<script>const el = id => document.getElementById(id);
         const log = t => {{ el('out').textContent += t + ';'; }};
         const size = e => [e.target.id, e.contentRect.width, e.contentRect.height].join();
         const report = list => log(list.map(size).join(' '));
         {script}</script>"
    );
    let mut renderer = CoreRenderer::new();
    let reply = renderer.open_url(1, "https://a.example/", Some(&html), Vec::new());
    let page = match reply.expect("open") {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("unexpected reply: {other:?}"),
    };
    resize(&mut renderer, page, 800);
    (renderer, page)
}

fn resize(renderer: &mut CoreRenderer, page: u64, width: u32) {
    let frame = renderer.frames.get_mut(&page).expect("frame");
    frame.resize_viewport((width, 600));
}

/// Run `script` and a tick. Return what the page logged.
fn after(renderer: &mut CoreRenderer, page: u64, script: &str) -> String {
    renderer.eval_script(page, script).expect("script");
    renderer.tick_frame(page, 16).expect("tick");
    let dom = renderer.dom(page).expect("dom");
    let slot = dom.iter_slots().find(|slot| slot.attr("id") == Some("out"));
    let text = dom.text_content(slot.expect("out").slot_index);
    renderer
        .eval_script(page, "el('out').textContent = ''")
        .expect("clear");
    text
}

#[test]
fn each_new_size_is_reported_once() {
    let (mut renderer, page) = open(
        "<div id=a style='height:50px'></div><div id=b style='width:10px'>x</div>",
        "const ro = new ResizeObserver(report); ro.observe(el('a'));",
    );
    let mut run = |script: &str| after(&mut renderer, page, script);
    assert_eq!(run(""), "a,800,50;");
    assert_eq!(run(""), "");
    assert_eq!(run("el('a').style.height = '80px'"), "a,800,80;");
    assert_eq!(run("el('a').style.color = 'red'"), "");
    assert_eq!(run("el('a').style.display = 'none'"), "a,0,0;");
    assert_eq!(run("el('a').style.display = ''"), "a,800,80;");
    assert_eq!(run("el('a').remove()"), "a,0,0;");
    assert_eq!(run("document.body.append(el('b'), 'x')"), "");
}

#[test]
fn a_new_window_size_is_reported() {
    let (mut renderer, page) = open(
        "<div id=a style='height:50px'></div>",
        "new ResizeObserver(report).observe(el('a'));",
    );
    assert_eq!(after(&mut renderer, page, ""), "a,800,50;");
    resize(&mut renderer, page, 500);
    assert_eq!(after(&mut renderer, page, ""), "a,500,50;");
}

#[test]
fn an_entry_has_the_sizes_of_all_boxes() {
    let (mut renderer, page) = open(
        "<div id=a style='width:100px;height:50px;padding:5px 7px;border:1px solid'></div>
         <span id=b>text</span>",
        "const ro = new ResizeObserver(list => list.forEach(e => log([
            e.contentRect.left, e.contentRect.top, e.contentRect.width,
            e.borderBoxSize[0].inlineSize, e.borderBoxSize[0].blockSize,
            e.contentBoxSize[0].inlineSize, e.devicePixelContentBoxSize[0].blockSize,
         ].join())));",
    );
    let mut run = |script: &str| after(&mut renderer, page, script);
    assert_eq!(run("ro.observe(el('a'))"), "7,5,100,116,62,100,50;");
    // The content keeps its size, so only an observer of the border box has a report.
    assert_eq!(run("el('a').style.borderWidth = '2px'"), "");
    let border = "ro.observe(el('a'), {box: 'border-box'})";
    assert_eq!(run(border), "7,5,100,118,64,100,50;");
    assert_eq!(
        run("el('a').style.borderWidth = '3px'"),
        "7,5,100,120,66,100,50;"
    );
    assert_eq!(
        run("ro.disconnect(); ro.observe(el('b'))"),
        "0,0,0,0,0,0,0;"
    );
}

#[test]
fn unobserved_elements_are_not_reported() {
    let (mut renderer, page) = open(
        "<div id=a style='height:1px'></div><div id=b style='height:2px'></div>",
        "const ro = new ResizeObserver(report); ro.observe(el('a')); ro.observe(el('b'));",
    );
    let mut run = |script: &str| after(&mut renderer, page, script);
    assert_eq!(run(""), "a,800,1 b,800,2;");
    let grow = "el('a').style.height = el('b').style.height = '9px'";
    assert_eq!(run(&format!("ro.unobserve(el('a')); {grow}")), "b,800,9;");
    assert_eq!(run("ro.observe(el('a'))"), "a,800,9;");
    assert_eq!(run("ro.disconnect(); el('a').style.height = '3px'"), "");
}

#[test]
fn changes_in_a_callback_go_down_the_tree_and_then_stop() {
    let (mut renderer, page) = open(
        "<div id=a style='width:100px;height:10px'><div id=b style='height:1px'></div></div>",
        "addEventListener('error', e => log(e.message));
         const ro = new ResizeObserver(list => {
           report(list);
           for (const e of list) {
             if (e.target.id == 'a') el('b').style.height = e.contentRect.width + 'px';
             if (e.target.id == 'b' && window.up) el('a').style.width = '70px';
           }
         });
         ro.observe(el('a')); ro.observe(el('b'));",
    );
    let mut run = |script: &str| after(&mut renderer, page, script);
    assert_eq!(run(""), "a,100,10 b,100,1;b,100,100;");
    assert_eq!(
        run("el('a').style.width = '60px'"),
        "a,60,10 b,60,100;b,60,60;"
    );
    // The outer element changes too late, so its report comes with the next tick.
    assert_eq!(
        run("window.up = true; el('b').style.height = '5px'"),
        "b,60,5;ResizeObserver loop completed with undelivered notifications.;"
    );
    assert_eq!(run(""), "a,70,10 b,70,5;b,70,70;");
}

#[test]
fn observers_report_in_the_order_of_their_creation() {
    let (mut renderer, page) = open(
        "<div id=a style='height:1px'></div><div id=b style='height:2px'></div>",
        "const first = new ResizeObserver(report), second = new ResizeObserver(report);
         first.observe(el('a')); first.unobserve(el('a')); first.disconnect();
         second.observe(el('a')); first.observe(el('b'));",
    );
    assert_eq!(after(&mut renderer, page, ""), "b,800,2;a,800,1;");
}
