//! Tests of `position: sticky` in areas inside a page that scroll.

use super::tab_order_tests::Page;

/// Return the place of the sticky box in its area after the area scrolls by `(x, y)`.
fn place(area: &str, inset: &str, x: i32, y: i32) -> String {
    let mut page = Page::open(&format!(
        "<div style='height:30px'></div>
         <div id=area style='overflow:auto;width:200px;height:100px;margin-left:40px;{area}'>
         <div style='width:600px;height:400px'>
         <div id=box style='position:sticky;width:50px;height:20px;{inset}'></div></div></div>
         <div style='height:3000px'></div>"
    ));
    page.value(&format!(
        "((a, b) => {{ a.scrollLeft = {x}; a.scrollTop = {y}; window.scrollTo(0, 25);
          const r = a.getBoundingClientRect(), s = b.getBoundingClientRect();
          return (s.left - r.left) + ' ' + (s.top - r.top); }})(
          document.getElementById('area'), document.getElementById('box'))"
    ))
}

#[test]
fn a_sticky_box_stays_in_both_directions_of_its_area() {
    assert_eq!(place("", "left:10px;top:5px", 0, 0), "10 5");
    assert_eq!(place("", "left:10px;top:5px", 120, 60), "10 5");
    // Without an inset on an axis the box moves with the content.
    assert_eq!(place("", "top:5px", 120, 60), "-120 5");
    assert_eq!(place("", "left:10px", 120, 60), "10 -60");
    // The area scrolls no further than its content, and the box stays inside.
    assert_eq!(place("", "left:10px;top:5px", 9999, 9999), "10 5");
}
