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

const RESTYLE_CSS: &str = r#"body{margin:8px;font:16px/20px Arial}.g{display:grid;grid-template-columns:400px 400px;gap:8px 20px}.r{height:62px;position:relative;width:380px;background:#f4f4f4}.r i{font-style:normal;background:#fc9}
.a1.on i{display:block}.a2 i{display:block}.a2.on i{display:inline}.a3.on{display:flex;justify-content:space-between}.a4.on i{position:absolute;right:0;top:30px}
.a5.on i{float:right}.a6.on::before{content:'BEFORE ';color:red}.a7::before{content:'old '}.a7.on::before{content:'new text ';color:blue}.a8::after{content:' gone'}.a8.on::after{content:none}
.a9.on b{display:none}.a10 b{display:none}.a10.on b{display:inline}.a11.on i{display:inline-block;width:100px;height:40px}.a12.on{display:grid;grid-template-columns:1fr 1fr}
.a13.on{column-count:2}.a14.on span{display:contents}.a14 span{display:block;border:2px solid red}.a15.on li{list-style:square inside}.a15 ul{margin:0;padding:0;list-style:none}.a16.on i{display:list-item;margin-left:30px}
.a17.on{white-space:pre}.a18.on{writing-mode:vertical-rl}.a19.on i{position:fixed;left:840px;top:20px}.a20.on b::before{content:'[x] '}.a21.on{font-size:24px;line-height:28px}.a22.on i{display:table-cell;width:120px;border:1px solid}"#;

fn restyle_rows_html(on_predicate: impl Fn(usize) -> bool) -> String {
    let mut h = String::new();
    for n in 1..=22 {
        let on = if on_predicate(n) { " on" } else { "" };
        if n == 15 {
            h.push_str(&format!(
                "<div class=\"r a15{on}\">15<ul><li>one<li>two</ul></div>"
            ));
        } else if n == 14 {
            h.push_str(&format!(
                "<div class=\"r a14{on}\">14 <span>in span</span> tail</div>"
            ));
        } else {
            h.push_str(&format!(
                "<div class=\"r a{n}{on}\">{n} <i>item one</i> <b>bold</b>   <i>item two</i> tail</div>"
            ));
        }
    }
    h
}

const RESTYLE_MEASURE_JS: &str = r#"function measureAll(){
var out=[];
var rows=document.querySelectorAll('.r');
for(var i=0;i<rows.length;i++){
  var e=rows[i],p=e.getBoundingClientRect(),items=[];
  var kids=e.querySelectorAll('i,b,li,span');
  for(var j=0;j<kids.length;j++){
    var r=kids[j].getBoundingClientRect();
    items.push(r.width+','+r.height+','+(r.top-p.top)+','+(r.left-p.left));
  }
  out.push((i+1)+':'+items.join(';'));
}
document.getElementById('o').textContent=out.join('|');
}"#;

fn element_text_by_id(renderer: &CoreRenderer, fid: u64, id: &str) -> String {
    let frame = renderer.frames.get(&fid).expect("frame");
    let slot = frame
        .dom
        .iter_slots()
        .find(|s| s.attr("id") == Some(id))
        .expect("element with id");
    let mut out = String::new();
    for &child in &slot.children {
        if let Some(crate::dom::NodeKind::Text(t)) = frame.dom.get(child).map(|c| &c.kind) {
            out.push_str(t);
        }
    }
    out
}

fn measure_fresh_restyle(final_on: impl Fn(usize) -> bool) -> String {
    let rows = restyle_rows_html(final_on);
    let html = format!(
        "<!doctype html><meta charset=utf-8><style>{RESTYLE_CSS}</style>\
         <div class=g id=g>{rows}</div><div id=o></div>\
         <script>{RESTYLE_MEASURE_JS}measureAll();</script>"
    );
    let mut renderer = CoreRenderer::new();
    let fid = match renderer
        .open_url(1, "https://a.example/", Some(&html), Vec::new())
        .expect("open")
    {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("unexpected: {other:?}"),
    };
    element_text_by_id(&renderer, fid, "o")
}

fn measure_reused_restyle(initial_on: impl Fn(usize) -> bool, toggle_js: &str) -> String {
    let rows = restyle_rows_html(initial_on);
    let html = format!(
        "<!doctype html><meta charset=utf-8><style>{RESTYLE_CSS}</style>\
         <div class=g id=g>{rows}</div><div id=o></div>\
         <script>{RESTYLE_MEASURE_JS}measureAll();\
         setTimeout(function(){{{toggle_js}measureAll();}},10);</script>"
    );
    let mut renderer = CoreRenderer::new();
    let fid = match renderer
        .open_url(1, "https://a.example/", Some(&html), Vec::new())
        .expect("open")
    {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("unexpected: {other:?}"),
    };
    renderer.tick_frame(fid, 10).expect("tick");
    element_text_by_id(&renderer, fid, "o")
}

#[test]
fn restyle_rows_reuse_matches_fresh_layout_in_all_directions() {
    // a. One row toggled on at a time.
    for row in 1..=22 {
        let toggle = format!("document.querySelector('.a{row}').classList.add('on');");
        let reused = measure_reused_restyle(|_| false, &toggle);
        let fresh = measure_fresh_restyle(|n| n == row);
        assert_eq!(reused, fresh, "single row {row} toggled ON mismatch");
    }

    // b. One row toggled off at a time.
    for row in 1..=22 {
        let toggle = format!("document.querySelector('.a{row}').classList.remove('on');");
        let reused = measure_reused_restyle(|n| n == row, &toggle);
        let fresh = measure_fresh_restyle(|_| false);
        assert_eq!(reused, fresh, "single row {row} toggled OFF mismatch");
    }

    // c. All 22 rows toggled on together.
    let reused_all_on = measure_reused_restyle(
        |_| false,
        "var rs=document.querySelectorAll('.r');for(var k=0;k<rs.length;k++){rs[k].classList.add('on');}",
    );
    let fresh_all_on = measure_fresh_restyle(|_| true);
    assert_eq!(
        reused_all_on, fresh_all_on,
        "all 22 rows toggled ON mismatch"
    );

    // d. All 22 rows toggled off together.
    let reused_all_off = measure_reused_restyle(
        |_| true,
        "var rs=document.querySelectorAll('.r');for(var k=0;k<rs.length;k++){rs[k].classList.remove('on');}",
    );
    let fresh_all_off = measure_fresh_restyle(|_| false);
    assert_eq!(
        reused_all_off, fresh_all_off,
        "all 22 rows toggled OFF mismatch"
    );
}

/// Load `body`, run `later` in a timer after the page is built, and return the text of `#o`.
fn text_after_timer(body: &str, later: &str) -> String {
    let html = format!(
        "<!doctype html><style>body{{margin:0;font:16px/20px sans-serif}}</style>{body}\
         <p id=o></p><script>var el=id=>document.getElementById(id);\
         var h=id=>el(id).getBoundingClientRect().height;h('t');</script>\
         <script>setTimeout(function(){{{later}}},10);</script>"
    );
    let mut renderer = CoreRenderer::new();
    let fid = match renderer
        .open_url(1, "https://a.example/", Some(&html), Vec::new())
        .expect("open")
    {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("unexpected: {other:?}"),
    };
    renderer.tick_frame(fid, 10).expect("tick");
    element_text_by_id(&renderer, fid, "o")
}

#[test]
fn a_timer_sees_changes_made_before_the_page_was_painted() {
    let body = "<div id=t></div><script>document.getElementById('t').getBoundingClientRect();\
                document.getElementById('t').textContent='text';</script>";
    // The first script measures, changes the text, and nothing measures again before the paint.
    let html = format!(
        "<!doctype html><style>body{{margin:0;font:16px/20px sans-serif}}</style>{body}\
         <p id=o></p><script>setTimeout(function(){{\
         document.getElementById('o').textContent=\
         document.getElementById('t').getBoundingClientRect().height;}},10);</script>"
    );
    let mut renderer = CoreRenderer::new();
    let fid = match renderer
        .open_url(1, "https://a.example/", Some(&html), Vec::new())
        .expect("open")
    {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("unexpected: {other:?}"),
    };
    renderer.tick_frame(fid, 10).expect("tick");
    assert_eq!(element_text_by_id(&renderer, fid, "o"), "20");
}

#[test]
fn attributes_and_children_change_a_measured_box() {
    // Text in an empty box, with no change of any style.
    let text = "h('t');el('t').textContent='text';el('o').textContent=h('t');";
    assert_eq!(text_after_timer("<div id=t></div>", text), "20");
    // The size of an image comes from its attributes.
    let image = "h('t');el('t').setAttribute('height','70');el('o').textContent=h('t');";
    let body = "<img id=t width=10 height=30 style='display:block'>";
    assert_eq!(text_after_timer(body, image), "70");
    // An empty editor has one line. Without the attribute it has none.
    let editor = "var a=h('t');el('t').contentEditable='true';var b=h('t');\
                  el('t').removeAttribute('contenteditable');el('o').textContent=[a,b,h('t')];";
    assert_eq!(text_after_timer("<div id=t></div>", editor), "0,20,0");
    // A closed `<details>` shows only its summary.
    let details = "var a=h('t');el('t').open=true;el('o').textContent=[a,h('t')];";
    let body = "<details id=t><summary>s</summary><div style='height:50px'></div></details>";
    assert_eq!(text_after_timer(body, details), "20,70");
}
