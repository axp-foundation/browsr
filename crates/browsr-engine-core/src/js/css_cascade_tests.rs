//! CSS-via-JS tests moved out of `browsr-engine-style` so it stays free of `ecmar`/`js` deps.

#![cfg(test)]

use crate::css::{Display, compute_styles};
use crate::dom::{SlabDom, parse_html_chunked};

fn find_slot_by_id(dom: &SlabDom, id: &str) -> u32 {
    (0..dom.len() as u32)
        .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some(id))
        .expect("slot with id")
}

#[test]
fn element_style_rejects_invalid_properties_and_values() {
    let html = r#"<!doctype html><html><body><div id="el"></div></body></html>"#;
    let mut dom = parse_html_chunked(html);
    let mut realm = crate::js::FrameJsRealm::new(1);
    let cache = crate::js::FetchCacheMap::default();
    realm
        .eval_script(
            &mut dom,
            r##"
            var el = document.getElementById("el");
            el.style.display = "flex";
            el.style.display = "masonry";
            el.style.notARealProp = "10px";
            el.style.setProperty("color", "red");
            el.style.setProperty("color", "banana");
            el.style.setProperty("--MyToken", "12px");
            el.style.setProperty("opacity", "0.5");
            el.style.setProperty("opacity", "nope");
            el.style.setProperty("opacity", "");
            el.setAttribute("data-supports", [
                CSS.supports("display", "grid"),
                CSS.supports("display", "masonry"),
                CSS.supports("backdrop-filter", "blur(4px)"),
                CSS.supports("--brand", "#123"),
                CSS.supports("((display: flex)) and not (display: contents)"),
            ].join(","));
            "##,
            crate::js::JsLimits::default(),
            Some("http://127.0.0.1:8080/"),
            None,
            &cache,
        )
        .expect("eval script");
    let slot = find_slot_by_id(&dom, "el");
    let node = dom.get(slot).expect("el node");
    let style_attr = node.attr("style").unwrap_or("");
    assert!(style_attr.contains("display: flex"), "style={style_attr}");
    assert!(!style_attr.contains("masonry"), "style={style_attr}");
    assert!(
        !style_attr.contains("not-a-real-prop"),
        "style={style_attr}"
    );
    assert!(style_attr.contains("color: red"), "style={style_attr}");
    assert!(!style_attr.contains("banana"), "style={style_attr}");
    assert!(style_attr.contains("--MyToken: 12px"), "style={style_attr}");
    assert!(!style_attr.contains("opacity"), "style={style_attr}");
    assert_eq!(
        node.attr("data-supports"),
        Some("true,false,true,true,false")
    );
}

#[test]
fn prenormalized_declaration_handles_js_style_mutations() {
    let mut dom = parse_html_chunked(r#"<html><body><div id="t"></div></body></html>"#);
    let mut realm = crate::js::FrameJsRealm::new(1);
    let cache = crate::js::FetchCacheMap::default();
    realm
        .eval_script(
            &mut dom,
            "var el = document.getElementById('t'); el.style.display = 'flex'; el.style.color = '#00ff00';",
            crate::js::JsLimits::default(),
            None,
            None,
            &cache,
        )
        .expect("eval js style mutation");
    let styles = compute_styles(&dom);
    let s = styles.get(&find_slot_by_id(&dom, "t")).expect("style");
    assert_eq!(s.display, Display::Flex);
    assert_eq!(
        s.color,
        Some(crate::css::Color {
            r: 0,
            g: 255,
            b: 0,
            a: 255
        })
    );
}

#[test]
fn prenormalized_declaration_handles_stylesheet_add_edit_remove() {
    let mut dom =
        parse_html_chunked(r#"<html><head></head><body><div id="t"></div></body></html>"#);
    let mut realm = crate::js::FrameJsRealm::new(1);
    let cache = crate::js::FetchCacheMap::default();
    realm
        .eval_script(
            &mut dom,
            "var s = document.createElement('style'); s.id = 'dyn'; s.textContent = '#t { display: flex; }'; document.head.appendChild(s);",
            crate::js::JsLimits::default(),
            None,
            None,
            &cache,
        )
        .expect("add stylesheet");
    assert_eq!(
        compute_styles(&dom)
            .get(&find_slot_by_id(&dom, "t"))
            .expect("style")
            .display,
        Display::Flex
    );
    realm
        .eval_script(
            &mut dom,
            "document.getElementById('dyn').textContent = '#t { display: grid; }';",
            crate::js::JsLimits::default(),
            None,
            None,
            &cache,
        )
        .expect("edit stylesheet");
    assert_eq!(
        compute_styles(&dom)
            .get(&find_slot_by_id(&dom, "t"))
            .expect("style")
            .display,
        Display::Grid
    );
    realm
        .eval_script(
            &mut dom,
            "document.getElementById('dyn').remove();",
            crate::js::JsLimits::default(),
            None,
            None,
            &cache,
        )
        .expect("remove stylesheet");
    assert_eq!(
        compute_styles(&dom)
            .get(&find_slot_by_id(&dom, "t"))
            .expect("style")
            .display,
        Display::Block
    );
}

#[test]
fn scope_rules_match_after_template_cloning_in_js() {
    let js_html = r#"<!doctype html><html><head><style>
        :where(main *) { background-color: black; }
    </style></head><body>
        <main id="main"></main>
        <div id="out"></div>
        <template id="t1">
            <style>@scope (.a) { span { background-color: green; } }</style>
            <div class="a"><span>green</span></div>
            <div class="b"><span>not green</span></div>
            <span>not green</span>
        </template>
        <template id="t2">
            <style>@scope (.a) { .a { background-color: green; } }</style>
            <div class="a"><span>not green</span></div>
        </template>
        <template id="t3">
            <style>@scope (.a) { :scope { background-color: green; } }</style>
            <div class="a"><span>not green</span></div>
        </template>
    </body></html>"#;
    let mut js_dom = parse_html_chunked(js_html);
    let mut realm = crate::js::FrameJsRealm::new(1);
    let cache = crate::js::FetchCacheMap::default();
    realm
        .eval_script(
            &mut js_dom,
            r#"
            var main = document.getElementById('main');
            var results = [];
            main.append(document.getElementById('t2').content.cloneNode(true));
            results.push('t2_ONLY_a=' + getComputedStyle(main.querySelector('.a')).backgroundColor);
            results.push('t2_ONLY_as=' + getComputedStyle(main.querySelector('.a > span')).backgroundColor);
            main.replaceChildren();
            main.append(document.getElementById('t1').content.cloneNode(true));
            results.push('t1_as=' + getComputedStyle(main.querySelector('.a > span')).backgroundColor);
            results.push('t1_bs=' + getComputedStyle(main.querySelector('.b > span')).backgroundColor);
            main.replaceChildren();
            main.append(document.getElementById('t2').content.cloneNode(true));
            results.push('t2_a=' + getComputedStyle(main.querySelector('.a')).backgroundColor);
            results.push('t2_as=' + getComputedStyle(main.querySelector('.a > span')).backgroundColor);
            main.replaceChildren();
            main.append(document.getElementById('t3').content.cloneNode(true));
            results.push('t3_a=' + getComputedStyle(main.querySelector('.a')).backgroundColor);
            results.push('t3_as=' + getComputedStyle(main.querySelector('.a > span')).backgroundColor);
            document.getElementById('out').textContent = results.join('|');
            "#,
            crate::js::JsLimits::default(),
            Some("https://example.test/"),
            None,
            &cache,
        )
        .expect("eval scope repro");
    let out = js_dom.text_content(find_slot_by_id(&js_dom, "out"));
    assert_eq!(
        out,
        "t2_ONLY_a=rgb(0, 0, 0)|t2_ONLY_as=rgb(0, 0, 0)|t1_as=rgb(0, 128, 0)|t1_bs=rgb(0, 0, 0)|t2_a=rgb(0, 0, 0)|t2_as=rgb(0, 0, 0)|t3_a=rgb(0, 128, 0)|t3_as=rgb(0, 0, 0)"
    );
}
