//! Documents in iframes at their place in the picture of the page.

use super::tab_order_tests::Page;

const WHITE: [u8; 3] = [255; 3];
const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const GREEN: [u8; 3] = [0, 255, 0];

/// Return a page with an iframe of 200 x 100 pixels at (0, 20). `before` and `after` are around it.
fn open(before: &str, document: &str, style: &str, after: &str) -> Page {
    crate::engine::dom_hooks::ensure_dom_hooks();
    let mut page = Page::open(&format!(
        "{before}<iframe style='display:block;border:0;width:200px;height:100px;{style}' \
         srcdoc='{document}'></iframe>{after}"
    ));
    page.run_tasks();
    page
}

const BLUE_PAGE: &str = "<body style=\"background:blue\">";

#[test]
fn a_menu_of_the_page_lies_over_an_iframe() {
    let menu = "<div style='position:absolute;left:0;top:30px;width:50px;height:50px;\
                background:red'></div>";
    let mut page = open("", BLUE_PAGE, "", menu);
    assert_eq!(page.pixel(true, 20, 50), RED);
    assert_eq!(page.pixel(true, 100, 50), BLUE);
    assert_eq!(page.pixel(true, 250, 50), WHITE);
}

#[test]
fn the_page_shows_through_an_iframe_without_a_background() {
    let before = "<style>html{background:lime}</style>";
    let document = "<body style=\"margin:0\"><p style=\"margin:0;width:50px;height:50px;\
                    background:red\">";
    let mut page = open(before, document, "", "");
    assert_eq!(page.pixel(true, 20, 40), RED);
    assert_eq!(page.pixel(true, 100, 40), GREEN);
}

#[test]
fn corners_opacity_and_areas_around_shape_an_iframe() {
    let mut page = open("", BLUE_PAGE, "border-radius:30px", "");
    assert_eq!(page.pixel(true, 1, 21), WHITE);
    assert_eq!(page.pixel(true, 100, 70), BLUE);
    let mut page = open("", BLUE_PAGE, "opacity:.5", "");
    let [r, g, b] = page.pixel(true, 100, 70);
    assert!(
        (126..=129).contains(&r) && r == g && b == 255,
        "{r} {g} {b}"
    );
    // Scrolled halfway out of its area.
    let area = "<div id=a style='height:60px;overflow:hidden'>";
    let mut page = open(area, BLUE_PAGE, "", "<p style='height:200px'></p></div>");
    page.value("(a.scrollTop = 50, 0)");
    assert_eq!(page.pixel(true, 100, 60), BLUE);
    assert_eq!(page.pixel(true, 100, 75), WHITE);
}

#[test]
fn media_that_is_partly_scrolled_out_keeps_its_size() {
    crate::engine::dom_hooks::ensure_dom_hooks();
    // The upper half is red, the lower half is blue, and the page hides 75 of 100 pixels.
    let mut page = Page::open(
        "<canvas id=k width=100 height=100 style='display:block'></canvas>\
         <div style='height:3000px'></div><script>var x = k.getContext('2d');\
         x.fillStyle = 'red'; x.fillRect(0, 0, 100, 50);\
         x.fillStyle = 'blue'; x.fillRect(0, 50, 100, 50);</script>",
    );
    page.run_tasks();
    assert_eq!(page.pixel(true, 50, 45), RED);
    page.value("(scrollTo(0, 95), 0)");
    assert_eq!(page.pixel(true, 50, 5), BLUE);
    assert_eq!(page.pixel(true, 50, 20), BLUE);
    assert_eq!(page.pixel(true, 50, 27), WHITE);
}
