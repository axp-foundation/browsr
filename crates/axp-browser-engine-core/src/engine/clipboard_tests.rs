//! Tests of copying, cutting, and pasting in a page.

use axp_browser_ipc::{
    RendererToHost, WireInputEvent, WireInputOutcome, WireModifiers, WireWindowMessage,
};

use super::agent_pool::CrossAgentMessage;
use crate::engine::CoreRenderer;

const BODY: &str = "<!doctype html><p id=out></p><p id=text>one <b>two</b></p>
    <input id=field value='in field'><input id=secret type=password value=hidden>
    <div id=rich contenteditable>rich text</div>";

fn open(script: &str) -> (CoreRenderer, u64) {
    let html = format!(
        "{BODY}<script>const el = id => document.getElementById(id);
         const log = t => {{ el('out').textContent += t + ';'; }};
         const pick = id => getSelection().selectAllChildren(el(id));
         {script}</script>"
    );
    let mut renderer = CoreRenderer::new();
    let reply = renderer.open_url(1, "https://a.example/", Some(&html), Vec::new());
    match reply.expect("open") {
        RendererToHost::Navigated { frame_id, .. } => (renderer, frame_id),
        other => panic!("unexpected reply: {other:?}"),
    }
}

fn send(renderer: &mut CoreRenderer, page: u64, event: WireInputEvent) -> WireInputOutcome {
    match renderer.handle_input_event(page, event).expect("input") {
        RendererToHost::InputOutcome(outcome) => outcome,
        other => panic!("unexpected reply: {other:?}"),
    }
}

/// Press `key` with the shortcut key. Return the text that goes to the clipboard.
fn shortcut(renderer: &mut CoreRenderer, page: u64, key: &str) -> Option<String> {
    let mac = cfg!(target_os = "macos");
    let modifiers = WireModifiers {
        ctrl: !mac,
        meta: mac,
        ..WireModifiers::default()
    };
    send(renderer, page, WireInputEvent::Modifiers(modifiers));
    let key = key.to_owned();
    let outcome = send(renderer, page, WireInputEvent::KeyDown { key });
    let copied = outcome.copied_text.or_else(|| sent_text(renderer, page));
    let none = WireModifiers::default();
    send(renderer, page, WireInputEvent::Modifiers(none));
    copied
}

/// Take the text that a script sent to the clipboard.
fn sent_text(renderer: &mut CoreRenderer, page: u64) -> Option<String> {
    let frame = renderer.frames.get_mut(&page).expect("page");
    let messages = std::mem::take(&mut frame.queued_agent_messages);
    messages.into_iter().find_map(|message| match message {
        CrossAgentMessage::Window(WireWindowMessage::CopyText { text }) => Some(text),
        _ => None,
    })
}

fn paste(renderer: &mut CoreRenderer, page: u64, parts: &[&str]) {
    for (index, text) in parts.iter().enumerate() {
        let event = WireInputEvent::Paste {
            text: (*text).to_owned(),
            is_last: index + 1 == parts.len(),
        };
        send(renderer, page, event);
    }
}

fn value(renderer: &mut CoreRenderer, page: u64, script: &str) -> String {
    let script = format!("el('out').textContent = {script}");
    renderer.eval_script(page, &script).expect("script");
    let dom = renderer.dom(page).expect("dom");
    let slot = dom.iter_slots().find(|slot| slot.attr("id") == Some("out"));
    dom.text_content(slot.expect("out").slot_index)
}

#[test]
fn the_copy_key_takes_the_selection_of_the_page() {
    let (mut renderer, page) = open("");
    assert_eq!(shortcut(&mut renderer, page, "c"), None);
    value(&mut renderer, page, "(pick('text'), '')");
    let copied = shortcut(&mut renderer, page, "c");
    assert_eq!(copied.as_deref(), Some("one two"));
    // Nothing moves out of a text that the user cannot edit.
    assert_eq!(shortcut(&mut renderer, page, "x"), None);
    let text = value(&mut renderer, page, "el('text').textContent");
    assert_eq!(text, "one two");
}

#[test]
fn the_cut_key_takes_text_out_of_a_rich_field() {
    let script = "el('rich').oninput = () => log('input'); el('rich').focus(); pick('rich');";
    let (mut renderer, page) = open(script);
    let copied = shortcut(&mut renderer, page, "x");
    assert_eq!(copied.as_deref(), Some("rich text"));
    let state = "el('out').textContent + el('rich').textContent";
    assert_eq!(value(&mut renderer, page, state), "input;");
}

#[test]
fn a_listener_chooses_the_copied_text() {
    let script = "addEventListener('copy', e => {
        log([e.target.id, e.isTrusted, e instanceof ClipboardEvent].join());
        if (cancels) { e.clipboardData.setData('text', 'mine'); e.preventDefault(); } });
        let cancels = false; el('field').focus(); el('field').select();";
    let (mut renderer, page) = open(script);
    let copied = shortcut(&mut renderer, page, "c");
    assert_eq!(copied.as_deref(), Some("in field"));
    let seen = value(
        &mut renderer,
        page,
        "(cancels = true, el('out').textContent)",
    );
    assert_eq!(seen, "field,true,true;");
    let copied = shortcut(&mut renderer, page, "c");
    assert_eq!(copied.as_deref(), Some("mine"));
}

#[test]
fn a_password_stays_secret() {
    let (mut renderer, page) = open("el('secret').focus(); el('secret').select();");
    assert_eq!(shortcut(&mut renderer, page, "c"), None);
    value(&mut renderer, page, "document.execCommand('copy')");
    assert_eq!(sent_text(&mut renderer, page), None);
}

#[test]
fn a_script_copies_only_after_an_action_of_the_user() {
    let script = "const tell = p => p.then(() => log('done'), e => log(e.name));
        const item = t => new ClipboardItem({'text/plain': t});
        const copy = () => tell(navigator.clipboard.writeText('by script'));
        copy(); onkeydown = e => {
            if (e.key == 'a') copy();
            if (e.key == 'b') tell(navigator.clipboard.write([item(new Blob(['blob text']))]));
            if (e.key == 'p') tell(navigator.clipboard.write([item(Promise.resolve('later'))]));
            if (e.key == 'e') { pick('text'); document.execCommand('copy'); } };";
    let (mut renderer, page) = open(script);
    assert_eq!(sent_text(&mut renderer, page), None);
    for (key, copied) in [
        ("a", "by script"),
        ("b", "blob text"),
        ("p", "later"),
        ("e", "one two"),
    ] {
        let key = key.to_owned();
        send(&mut renderer, page, WireInputEvent::KeyDown { key });
        assert_eq!(sent_text(&mut renderer, page).as_deref(), Some(copied));
    }
    let seen = value(&mut renderer, page, "el('out').textContent");
    assert_eq!(seen, "NotAllowedError;done;done;done;");
}

#[test]
fn pasted_text_arrives_whole_and_listeners_come_first() {
    let script = "addEventListener('paste', e => {
        log(e.clipboardData.getData('text/plain') + '/' + e.clipboardData.types);
        if (cancels) e.preventDefault(); });
        let cancels = false; el('field').focus(); el('field').select();";
    let (mut renderer, page) = open(script);
    paste(&mut renderer, page, &["ab", "cd"]);
    let state = "[el('out').textContent, el('field').value].join('|')";
    assert_eq!(value(&mut renderer, page, state), "abcd/text/plain;|abcd");
    value(&mut renderer, page, "(cancels = true, '')");
    paste(&mut renderer, page, &["no"]);
    assert_eq!(value(&mut renderer, page, state), "no/text/plain;|abcd");
}
