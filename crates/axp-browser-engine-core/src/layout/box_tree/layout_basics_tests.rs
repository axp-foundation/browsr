//! End-to-end verification of `layout-basics.html` (all 64 layout & CSS cases).

use crate::dom::parse_html_chunked;
use crate::js::{JsLimits, execute_document_scripts};

const LAYOUT_BASICS_HTML: &str = include_str!("layout_basics_fixture.html");

#[test]
fn layout_basics_all_64_cases_pass() {
    let mut dom = parse_html_chunked(LAYOUT_BASICS_HTML);
    let limits = JsLimits {
        max_created_elements: 65_536,
        ..JsLimits::default()
    };
    let _outcome = execute_document_scripts(&mut dom, limits).expect("execute layout-basics.html");

    let text_by_id = |id: &str| -> String {
        dom.iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .map(|s| dom.text_content(s.slot_index))
            .unwrap_or_default()
    };

    let rn = text_by_id("rn");
    let log = text_by_id("log");
    assert_eq!(
        rn.trim(),
        "0",
        "layout-basics.html failures ({rn} wrong):\n{log}"
    );
}
