//! Input tests for iframe documents that this process renders.

use std::collections::HashMap;
use std::sync::Arc;

use axp_browser_ipc::{RendererToHost, WireInputEvent};

use crate::dom::parse_html_chunked;
use crate::engine::CoreRenderer;
use crate::engine::agent_pool::{AgentKey, HostedAgentDoc};
use crate::js::ImportMap;

/// Put `html` from `https://b.example` into the first iframe of the page.
pub(super) fn attach_agent_doc(
    renderer: &mut CoreRenderer,
    fid: u64,
    html: &str,
) -> (AgentKey, u64) {
    let frame = renderer.frames.get_mut(&fid).expect("frame");
    let iframe_slot = frame
        .dom
        .iter_slots()
        .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe")))
        .expect("iframe slot");
    let (slot_idx, slot_gen) = (iframe_slot.slot_index, iframe_slot.generation);
    let (child_fid, local_doc_id) = frame.frame_tree.resolve_or_attach_child(None, slot_idx, "");
    frame.frame_tree.update_navigation(
        child_fid,
        "https://b.example/child",
        "https://b.example",
        false,
        true,
    );
    frame.frame_tree.detach_local_doc(child_fid);
    let child_dom = parse_html_chunked(html);
    let key = AgentKey::Origin("https://b.example".to_owned());
    frame
        .agent_pool
        .attach_doc(
            key.clone(),
            HostedAgentDoc {
                frame_id: child_fid,
                doc_id: Some(local_doc_id),
                iframe_slot: slot_idx,
                generation: slot_gen,
                url: "https://b.example/child".to_owned(),
                origin: "https://b.example".to_owned(),
                opaque_origin: false,
                allow_scripts: true,
                epoch: 2,
                dom: child_dom,
                scroll_x: 0.0,
                scroll_y: 0.0,
                session_storage: HashMap::new(),
                pending_cookie_writes: Vec::new(),
                module_sources: Arc::new(HashMap::new()),
                import_map: Arc::new(ImportMap::default()),
                video_frames: HashMap::new(),
            },
        )
        .expect("attach child");
    (key, child_fid)
}

#[test]
fn wheel_scrolls_child_iframe_and_bubbles_at_scroll_end() {
    let mut renderer = CoreRenderer::new();
    let parent_html = r#"<!doctype html><body style="margin:0"><iframe style="width:200px;height:120px;border:0;display:block"></iframe><div style="height:2000px">tall</div></body>"#;
    let reply = renderer
        .open_url(1, "https://a.example/top", Some(parent_html), Vec::new())
        .expect("open parent");
    let fid = match reply {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("unexpected: {other:?}"),
    };
    let (key, child_fid) = attach_agent_doc(
        &mut renderer,
        fid,
        r#"<!doctype html><body style="margin:0"><div style="height:400px">tall</div></body>"#,
    );

    let _ = renderer.handle_input_event(fid, WireInputEvent::PointerMove { x: 40, y: 40 });
    let _ = renderer.handle_input_event(fid, WireInputEvent::Wheel { dx: 0.0, dy: 100.0 });
    let f = renderer.frames.get(&fid).expect("frame");
    let doc = f
        .agent_pool
        .get_agent(&key)
        .and_then(|a| a.docs.get(&child_fid))
        .expect("child doc");
    assert!((doc.scroll_y - 100.0).abs() < 0.01);
    assert_eq!(f.viewport.scroll_y, 0.0);

    let _ = renderer.handle_input_event(fid, WireInputEvent::Wheel { dx: 0.0, dy: 500.0 });
    let f = renderer.frames.get(&fid).expect("frame");
    let doc = f
        .agent_pool
        .get_agent(&key)
        .and_then(|a| a.docs.get(&child_fid))
        .expect("child doc");
    assert!((doc.scroll_y - 280.0).abs() < 0.01);
    assert_eq!(f.viewport.scroll_y, 0.0);

    let _ = renderer.handle_input_event(fid, WireInputEvent::Wheel { dx: 0.0, dy: 150.0 });
    let f = renderer.frames.get(&fid).expect("frame");
    assert!((f.viewport.scroll_y - 150.0).abs() < 0.01);
}

const FORM: &str = r#"<!doctype html><style>input{box-sizing:border-box}</style><body style="margin:0"><input id="one" style="display:block;width:150px;height:20px"><input id="two" style="display:block;width:150px;height:20px"><a id="link" target="_top" href="https://a.example/next" style="display:block;width:150px;height:20px">go</a><script>
    window.seen = [];
    for (const t of ['mousedown', 'focus', 'blur', 'input', 'click'])
        document.getElementById('two').addEventListener(t, e => seen.push(t));
</script></body>"#;

fn open_page(renderer: &mut CoreRenderer, html: &str) -> u64 {
    match renderer
        .open_url(1, "https://a.example/top", Some(html), Vec::new())
        .expect("open page")
    {
        RendererToHost::Navigated { frame_id, .. } => frame_id,
        other => panic!("unexpected reply: {other:?}"),
    }
}

fn send(renderer: &mut CoreRenderer, page: u64, event: WireInputEvent) -> Option<String> {
    match renderer.handle_input_event(page, event).expect("input") {
        RendererToHost::InputOutcome(outcome) => outcome.navigation.map(|n| n.url),
        other => panic!("unexpected reply: {other:?}"),
    }
}

fn click_at(renderer: &mut CoreRenderer, page: u64, x: u32, y: u32) -> Option<String> {
    send(
        renderer,
        page,
        WireInputEvent::PointerDown { x, y, button: 0 },
    );
    send(
        renderer,
        page,
        WireInputEvent::PointerUp { x, y, button: 0 },
    )
}

fn type_text(renderer: &mut CoreRenderer, page: u64, text: &str) {
    let text = text.to_owned();
    send(renderer, page, WireInputEvent::TextInput { text });
}

/// Return the values of `#one` and `#two` in the only iframe of the page.
fn values(renderer: &CoreRenderer, page: u64) -> [Option<String>; 2] {
    let frame = renderer.frames.get(&page).expect("page");
    let local = frame.child_frames.values().map(|doc| &doc.dom);
    let slot = frame
        .dom
        .iter_slots()
        .find(|n| n.tag() == Some("iframe"))
        .expect("iframe");
    let hosted = frame
        .agent_pool
        .doc_for_iframe_slot(slot.slot_index, slot.generation)
        .map(|doc| &doc.dom);
    let dom = local.chain(hosted).next().expect("child document");
    ["one", "two"].map(|id| {
        dom.iter_slots()
            .find(|n| n.attr("id") == Some(id))
            .and_then(|n| n.value.clone())
    })
}

fn same_origin_page(renderer: &mut CoreRenderer) -> u64 {
    let srcdoc = FORM.replace('&', "&amp;").replace('"', "&quot;");
    let page = format!(
        r#"<!doctype html><body style="margin:0"><input id="top" style="box-sizing:border-box;display:block;width:150px;height:30px"><iframe id="f" srcdoc="{srcdoc}" style="display:block;width:200px;height:120px;border:0"></iframe><p id="out"></p><script>var x = 1;</script></body>"#
    );
    open_page(renderer, &page)
}

fn eval(renderer: &mut CoreRenderer, page: u64, script: &str) -> String {
    renderer
        .eval_script(
            page,
            &format!("document.getElementById('out').textContent = String({script});"),
        )
        .expect("script");
    let dom = &renderer.frames.get(&page).expect("page").dom;
    dom.iter_slots()
        .find(|n| n.attr("id") == Some("out"))
        .map(|n| dom.text_content(n.slot_index))
        .unwrap_or_default()
}

#[test]
fn click_and_typing_reach_the_right_field_of_a_same_origin_iframe() {
    let mut renderer = CoreRenderer::new();
    let page = same_origin_page(&mut renderer);
    click_at(&mut renderer, page, 20, 60);
    type_text(&mut renderer, page, "abc");
    let key = "Backspace".to_owned();
    send(&mut renderer, page, WireInputEvent::KeyDown { key });
    assert_eq!(values(&renderer, page), [None, Some("ab".to_owned())]);
    let active = "document.activeElement.id + ' ' + \
        document.getElementById('f').contentDocument.activeElement.id";
    assert_eq!(eval(&mut renderer, page, active), "f two");

    click_at(&mut renderer, page, 20, 10);
    type_text(&mut renderer, page, "z");
    assert_eq!(values(&renderer, page), [None, Some("ab".to_owned())]);
    assert_eq!(
        eval(&mut renderer, page, "document.getElementById('top').value"),
        "z"
    );
}

#[test]
fn a_top_link_in_a_same_origin_iframe_loads_the_page() {
    let mut renderer = CoreRenderer::new();
    let page = same_origin_page(&mut renderer);
    assert_eq!(
        click_at(&mut renderer, page, 20, 80).as_deref(),
        Some("https://a.example/next")
    );
}

#[test]
fn click_and_typing_reach_the_right_field_of_a_same_site_iframe() {
    let mut renderer = CoreRenderer::new();
    let html = r#"<!doctype html><body style="margin:0"><iframe style="display:block;width:200px;height:120px;border:0"></iframe><input style="display:block;width:150px;height:30px"></body>"#;
    let page = open_page(&mut renderer, html);
    attach_agent_doc(&mut renderer, page, FORM);
    click_at(&mut renderer, page, 20, 30);
    type_text(&mut renderer, page, "abc");
    assert_eq!(values(&renderer, page), [None, Some("abc".to_owned())]);
    // The page takes the focus back.
    click_at(&mut renderer, page, 20, 130);
    type_text(&mut renderer, page, "z");
    assert_eq!(values(&renderer, page), [None, Some("abc".to_owned())]);
}
