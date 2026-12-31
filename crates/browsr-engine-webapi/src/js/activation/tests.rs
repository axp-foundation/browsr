//! Tests of link and form default actions.

use browsr_proto::WireNavigation;

use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};
use crate::{SlabDom, parse_html_chunked};

const PAGE: &str = "https://a.example/dir/page?old=1";

/// Run `script` in a page with `body`. Return the requested page load and the text of `#out`.
fn run(body: &str, script: &str) -> (Option<WireNavigation>, String) {
    let mut dom = parse_html_chunked(&format!(
        "<html><body>{body}<p id=\"out\"></p></body></html>"
    ));
    let mut realm = FrameJsRealm::new(1);
    let script = format!(
        "var out = document.getElementById('out'); function id(x) {{ return document.getElementById(x); }}\n{script}"
    );
    let outcome = realm
        .eval_script(
            &mut dom,
            &script,
            JsLimits::default(),
            Some(PAGE),
            None,
            &FetchCacheMap::default(),
        )
        .expect("script");
    (outcome.pending_navigation, out_text(&dom))
}

fn out_text(dom: &SlabDom) -> String {
    dom.iter_slots()
        .find(|n| n.attr("id") == Some("out"))
        .map(|n| dom.text_content(n.slot_index))
        .unwrap_or_default()
}

fn url_of(body: &str, script: &str) -> Option<String> {
    run(body, script).0.map(|n| n.url)
}

fn post_of(body: &str, script: &str) -> (String, String, String) {
    let navigation = run(body, script).0.expect("page load");
    let post = navigation.post.expect("POST body");
    (
        navigation.url,
        post.content_type,
        String::from_utf8(post.body).expect("UTF-8 body"),
    )
}

#[test]
fn script_click_on_a_link_loads_the_page() {
    let (navigation, _) = run(r#"<a id="l" href="next?x=1#f">n</a>"#, "id('l').click();");
    let navigation = navigation.expect("page load");
    assert_eq!(navigation.url, "https://a.example/dir/next?x=1#f");
    assert_eq!(
        navigation.source_origin.as_deref(),
        Some("https://a.example")
    );
    assert!(!navigation.replace && navigation.post.is_none());
}

#[test]
fn click_inside_a_link_activates_the_link() {
    let body = r#"<a href="/up"><b id="inner">n</b></a>"#;
    let script =
        "id('inner').dispatchEvent(new MouseEvent('click', {bubbles: true, cancelable: true}));";
    assert_eq!(
        url_of(body, script).as_deref(),
        Some("https://a.example/up")
    );
}

#[test]
fn only_mouse_events_activate_and_they_have_default_fields() {
    let body = r#"<a id="l" href="/x">n</a>"#;
    let plain = "id('l').dispatchEvent(new Event('click', {bubbles: true}));";
    assert_eq!(url_of(body, plain), None);
    let fields = "var e = new MouseEvent('click', {clientY: 3}); \
        out.textContent = [e.clientX, e.clientY, e.button, e.ctrlKey, e.relatedTarget].join();";
    assert_eq!(run(body, fields).1, "0,3,0,false,");
}

#[test]
fn canceled_click_and_link_without_href_load_nothing() {
    let cancel = "id('l').addEventListener('click', e => e.preventDefault()); id('l').click();";
    assert_eq!(url_of(r#"<a id="l" href="/x">n</a>"#, cancel), None);
    assert_eq!(url_of(r#"<a id="l">n</a>"#, "id('l').click();"), None);
    assert_eq!(
        url_of(
            r#"<a id="l" href="file:///etc/passwd">n</a>"#,
            "id('l').click();"
        ),
        None
    );
}

#[test]
fn base_element_changes_link_and_form_urls() {
    let base = r#"<base href="https://b.example/root/">"#;
    assert_eq!(
        url_of(
            &format!(r#"{base}<a id="l" href="p">n</a>"#),
            "id('l').click();"
        )
        .as_deref(),
        Some("https://b.example/root/p")
    );
    assert_eq!(
        url_of(
            &format!(r#"{base}<form id="f" action="s"></form>"#),
            "id('f').submit();"
        )
        .as_deref(),
        Some("https://b.example/root/s?")
    );
}

#[test]
fn fragment_link_stays_on_the_page() {
    let (navigation, text) = run(
        r##"<a id="l" href="#part">n</a>"##,
        "id('l').click(); out.textContent = location.href;",
    );
    assert_eq!(navigation, None);
    assert_eq!(text, "https://a.example/dir/page?old=1#part");
}

#[test]
fn get_form_replaces_the_query_with_its_fields() {
    let body = r#"<form id="f" action="/find?dropped=1">
        <input name="q" value="a b&amp;c"><input value="no name">
        <input type="checkbox" name="on" checked><input type="checkbox" name="off">
        <input type="radio" name="r" value="1"><input type="radio" name="r" value="2" checked>
        <input name="gone" value="x" disabled>
        <select name="s"><option value="1">1</option><option value="2" selected>2</option></select>
        <textarea name="t">é</textarea><button name="b" value="unused">go</button></form>
        <input form="f" name="outside" value="yes">"#;
    assert_eq!(
        url_of(body, "id('f').submit();").as_deref(),
        Some("https://a.example/find?q=a+b%26c&on=on&r=2&s=2&t=%C3%A9&outside=yes")
    );
}

#[test]
fn form_without_action_submits_to_its_own_page() {
    let body = r#"<form id="f"><input name="q" value="1"></form>"#;
    assert_eq!(
        url_of(body, "id('f').submit();").as_deref(),
        Some("https://a.example/dir/page?q=1")
    );
}

#[test]
fn post_form_sends_the_values_that_scripts_set() {
    let body = r#"<form id="f" method="post" action="/login?next=1">
        <input id="u" name="user"><input id="k" type="checkbox" name="keep">
        <input type="hidden" name="token" value="t1"></form>"#;
    let script = "id('u').value = 'x=y'; id('k').checked = true; id('f').submit();";
    assert_eq!(
        post_of(body, script),
        (
            "https://a.example/login?next=1".to_owned(),
            "application/x-www-form-urlencoded".to_owned(),
            "user=x%3Dy&keep=on&token=t1".to_owned()
        )
    );
}

#[test]
fn clicked_button_adds_its_value_and_overrides_the_form() {
    let body = r#"<form action="/a"><input name="q" value="1">
        <button id="b" name="act" value="save" formaction="/b" formmethod="post">s</button></form>"#;
    let (url, _, sent) = post_of(body, "id('b').click();");
    assert_eq!(url, "https://a.example/b");
    assert_eq!(sent, "q=1&act=save");
}

#[test]
fn multipart_form_sends_each_field_as_a_part() {
    let body = r#"<form id="f" method="post" enctype="multipart/form-data" action="/up">
        <input name="n" value="v"></form>"#;
    let (_, content_type, sent) = post_of(body, "id('f').submit();");
    let boundary = content_type
        .strip_prefix("multipart/form-data; boundary=")
        .expect("boundary");
    assert_eq!(
        sent,
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"n\"\r\n\r\nv\r\n--{boundary}--\r\n"
        )
    );
}

#[test]
fn submit_event_fires_for_users_but_not_for_the_submit_method() {
    let body = r#"<form id="f" action="/a"><button id="b">s</button></form>"#;
    let listen = "id('f').addEventListener('submit', e => { \
        out.textContent += e.submitter ? e.submitter.id : 'none'; e.preventDefault(); });";
    for (stmt, text, loads) in [
        ("id('b').click();", "b", false),
        ("id('f').requestSubmit();", "none", false),
        ("id('f').requestSubmit(id('b'));", "b", false),
        ("id('f').submit();", "", true),
    ] {
        let (navigation, seen) = run(body, &format!("{listen}{stmt}"));
        assert_eq!(
            (navigation.is_some(), seen.as_str()),
            (loads, text),
            "{stmt}"
        );
    }
}

#[test]
fn invalid_form_does_not_submit_unless_checks_are_off() {
    let form = |attrs: &str| {
        format!(
            r#"<form action="/a" {attrs}><input name="q" required><button id="b">s</button></form>"#
        )
    };
    assert_eq!(url_of(&form(""), "id('b').click();"), None);
    assert!(url_of(&form("novalidate"), "id('b').click();").is_some());
}

#[test]
fn disabled_and_plain_buttons_do_not_submit() {
    for button in [
        r#"<button id="b" disabled>s</button>"#,
        r#"<fieldset disabled><button id="b">s</button></fieldset>"#,
        r#"<button id="b" type="button">s</button>"#,
        r#"<button id="b" type="reset">s</button>"#,
    ] {
        let body = format!(r#"<form action="/a">{button}</form>"#);
        assert_eq!(url_of(&body, "id('b').click();"), None, "{button}");
    }
}

#[test]
fn canceled_checkbox_click_restores_the_old_state() {
    let body = r#"<input id="c" type="checkbox"><input id="d" type="checkbox">"#;
    let script = "id('c').addEventListener('click', e => { out.textContent += id('c').checked; \
        e.preventDefault(); }); id('c').click(); id('d').click(); \
        out.textContent += '|' + id('c').checked + '|' + id('d').checked;";
    assert_eq!(run(body, script).1, "true|false|true");
}

/// The click of the checkbox bubbles to the tile, whose listener clicks the checkbox again.
#[test]
fn script_click_does_nothing_while_a_click_on_the_element_runs() {
    let (_, text) = run(
        r#"<div id="tile"><input type="checkbox" id="c"></div>"#,
        "var runs = 0; var seen = [];
         id('tile').addEventListener('click', function () { runs++; id('c').click(); });
         for (var i = 0; i < 2; i++) {
             id('tile').click();
             seen.push(runs + ' ' + id('c').checked);
         }
         out.textContent = seen.join();",
    );
    assert_eq!(text, "2 true,4 false");
}

#[test]
fn label_click_reaches_its_control_once() {
    let body = r#"<label id="l" for="c">t</label><input id="c" type="checkbox">"#;
    let script = "var n = 0; id('c').addEventListener('change', () => n++); id('l').click(); \
        out.textContent = id('c').checked + ' ' + n;";
    assert_eq!(run(body, script).1, "true 1");
}

#[test]
fn dialog_form_closes_the_dialog_with_the_button_value() {
    let body = r#"<dialog id="d" open><form method="dialog"><button id="b" value="yes">ok</button>
        </form></dialog>"#;
    let (navigation, text) = run(
        body,
        "id('b').click(); out.textContent = id('d').open + ' ' + id('d').returnValue;",
    );
    assert_eq!(navigation, None);
    assert_eq!(text, "false yes");
}
