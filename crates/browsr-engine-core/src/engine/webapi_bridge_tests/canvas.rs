//! Canvas2D and OffscreenCanvas WebAPI tests requiring `browsr-engine-paint` hooks.

use crate::dom::{SlabDom, parse_html_chunked};
use crate::engine::dom_hooks::ensure_dom_hooks;
use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

fn run_eval(html: &str, script: &str, base_url: &str) -> (SlabDom, Vec<String>) {
    ensure_dom_hooks();
    let mut dom = parse_html_chunked(html);
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    let outcome = realm
        .eval_script(
            &mut dom,
            script,
            JsLimits::default(),
            Some(base_url),
            None,
            &cache,
        )
        .expect("eval script");
    (dom, outcome.console_logs)
}

fn text_by_id(dom: &SlabDom, id: &str) -> String {
    let slot = dom
        .iter_slots()
        .find(|s| s.attr("id") == Some(id))
        .expect("element present")
        .slot_index;
    dom.text_content(slot)
}

#[test]
fn path2d_js_api_and_canvas_integration() {
    let (dom, _) = run_eval(
        r#"<html><body><canvas id="c" width="64" height="64"></canvas><div id="res"></div></body></html>"#,
        r#"
        const p0 = new Path2D();
        p0.moveTo(0, 0);
        p0.lineTo(10, 0);
        p0.roundRect(2, 2, 20, 20, [4, 2]);
        p0.bezierCurveTo(1, 2, 3, 4, 5, 6);
        p0.quadraticCurveTo(2, 3, 4, 5);
        p0.arc(10, 10, 5, 0, Math.PI, false);
        p0.arcTo(10, 10, 20, 20, 4);
        p0.ellipse(10, 10, 6, 4, 0, 0, Math.PI * 2, false);
        p0.rect(0, 0, 5, 5);
        p0.closePath();

        const p1 = new Path2D(p0);
        const p2 = new Path2D("M0 0 L10 10 Z");
        p1.addPath(p2);

        const ctx = document.getElementById('c').getContext('2d');
        ctx.fill(p1);
        ctx.stroke(p2);
        ctx.clip(p2);
        ctx.roundRect(1, 1, 10, 10, 2);

        document.getElementById('res').textContent = [
            p0 instanceof Path2D,
            p1 instanceof Path2D,
            p2 instanceof Path2D,
            typeof Path2D.prototype.roundRect === 'function',
        ].join(',');
        "#,
        "https://example.test/",
    );
    assert_eq!(text_by_id(&dom, "res"), "true,true,true,true");
}

#[test]
fn zero_sized_canvas2d_js_operations_do_not_throw() {
    let (dom, _) = run_eval(
        r#"<html><body><canvas id="c1" width="1280" height="0"></canvas><canvas id="c2" width="0" height="100"></canvas><div id="res"></div></body></html>"#,
        r#"
        function exercise(id) {
            const ctx = document.getElementById(id).getContext('2d');
            if (!ctx) return 'null';
            ctx.save();
            ctx.scale(2, 2);
            ctx.clearRect(0, 0, 10, 10);
            ctx.fillRect(0, 0, 10, 10);
            ctx.strokeRect(0, 0, 10, 10);
            ctx.fillText('hi', 1, 1);
            ctx.restore();
            return 'ok';
        }
        document.getElementById('res').textContent = exercise('c1') + ',' + exercise('c2');
        "#,
        "https://example.test/",
    );
    assert_eq!(text_by_id(&dom, "res"), "ok,ok");
}

#[test]
fn canvas_create_image_data_dimensions_and_copy() {
    let (dom, _) = run_eval(
        r#"<!doctype html><html><body><canvas id="c" width="8" height="8"></canvas><div id="out"></div></body></html>"#,
        r#"
        var ctx = document.getElementById("c").getContext("2d");
        var a = ctx.createImageData(3, 2);
        a.data[0] = 255;
        var b = ctx.createImageData(a);
        var c = ctx.createImageData(-4, -1);
        var zeroErr = "ok";
        try {
            ctx.createImageData(0, 2);
        } catch (e) {
            zeroErr = e.name + ":" + (e instanceof DOMException);
        }
        document.getElementById("out").textContent = [
            a.width, a.height, a.data.length, a.colorSpace, a.data instanceof Uint8ClampedArray,
            b.width, b.height, b.data.length, b.data[0],
            c.width, c.height, c.data.length,
            zeroErr
        ].join("|");
        "#,
        "https://example.test/",
    );
    assert_eq!(
        text_by_id(&dom, "out"),
        "3|2|24|srgb|true|3|2|24|0|4|1|16|IndexSizeError:true"
    );
}

#[test]
fn canvas_to_data_url_encodes_png_and_handles_zero_size() {
    let (dom, _) = run_eval(
        r#"<!doctype html><html><body><canvas id="c" width="2" height="2"></canvas><canvas id="z" width="0" height="2"></canvas><div id="out"></div></body></html>"#,
        r##"
        var blank = document.getElementById("c").toDataURL();
        var ctx = document.getElementById("c").getContext("2d");
        ctx.fillStyle = "#ff0000";
        ctx.fillRect(0, 0, 2, 2);
        var drawn = document.getElementById("c").toDataURL("image/png");
        var fallback = document.getElementById("c").toDataURL("image/unknown");
        var zero = document.getElementById("z").toDataURL();
        document.getElementById("out").textContent = [
            blank.startsWith("data:image/png;base64,"),
            drawn.startsWith("data:image/png;base64,"),
            drawn !== blank,
            fallback.startsWith("data:image/png;base64,"),
            zero === "data:,"
        ].join("|");
        "##,
        "https://example.test/",
    );
    assert_eq!(text_by_id(&dom, "out"), "true|true|true|true|true");
}

#[test]
fn canvas_allows_more_than_32_active_surfaces_within_byte_budget() {
    let (dom, _) = run_eval(
        r#"<!doctype html><html><body><div id="out"></div></body></html>"#,
        r#"
        var ok = 0;
        for (var i = 0; i < 64; i++) {
            var c = document.createElement("canvas");
            c.width = 4;
            c.height = 4;
            if (c.getContext("2d")) ok++;
        }
        document.getElementById("out").textContent = String(ok);
        "#,
        "https://example.test/",
    );
    assert_eq!(text_by_id(&dom, "out"), "64");
}

#[test]
fn canvas_to_data_url_jpeg_to_blob_and_taint_errors() {
    ensure_dom_hooks();
    let mut dom = parse_html_chunked(
        r#"<!doctype html><html><body>
        <canvas id="cv" width="4" height="4"></canvas>
        <canvas id="tc" width="4" height="4"></canvas>
        <canvas id="zc" width="0" height="4"></canvas>
        <div id="d"></div>
        <div id="out"></div>
        </body></html>"#,
    );
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    realm
        .eval_script(
            &mut dom,
            r##"
            var cv = document.getElementById("cv");
            var tc = document.getElementById("tc");
            var zc = document.getElementById("zc");
            var d = document.getElementById("d");
            var ctx = cv.getContext("2d");
            ctx.fillStyle = "#ff0000";
            ctx.fillRect(0, 0, 4, 4);
            var jpeg = cv.toDataURL("image/jpeg", 0.8);
            var badThisUrl = "";
            try { HTMLCanvasElement.prototype.toDataURL.call(d); } catch (e) { badThisUrl = e.name; }
            var badThisBlob = "";
            try { HTMLCanvasElement.prototype.toBlob.call(d, function() {}); } catch (e) { badThisBlob = e.name; }
            var badCb = "";
            try { cv.toBlob(123); } catch (e) { badCb = e.name; }

            var tctx = tc.getContext("2d");
            tctx.drawImage({ src: "https://other.example/img.png" }, 0, 0);
            var taintUrl = "";
            try { tc.toDataURL(); } catch (e) { taintUrl = e.name; }
            var taintBlob = "";
            try { tc.toBlob(function() {}); } catch (e) { taintBlob = e.name; }

            window.__blobRes = "pending";
            cv.toBlob(function(b) {
                window.__blobRes = (b instanceof Object) + ":" + b.type + ":" + (b.size > 0);
            }, "image/jpeg", 0.5);
            window.__zeroBlob = "pending";
            zc.toBlob(function(b) {
                window.__zeroBlob = String(b);
            });

            document.getElementById("out").textContent = [
                jpeg.startsWith("data:image/jpeg;base64,"),
                jpeg.length > 40,
                badThisUrl,
                badThisBlob,
                badCb,
                taintUrl,
                taintBlob,
                window.__blobRes
            ].join("|");
            "##,
            JsLimits::default(),
            Some("https://app.example/"),
            None,
            &cache,
        )
        .expect("eval canvas export");
    realm
        .eval_script(
            &mut dom,
            r#"document.getElementById("out").textContent += "|" + window.__blobRes + "|" + window.__zeroBlob;"#,
            JsLimits::default(),
            Some("https://app.example/"),
            None,
            &cache,
        )
        .expect("read blob results");
    assert_eq!(
        text_by_id(&dom, "out"),
        "true|true|TypeError|TypeError|TypeError|SecurityError|SecurityError|pending|true:image/jpeg:true|null"
    );
}

#[test]
fn canvas_to_data_url_and_to_blob() {
    ensure_dom_hooks();
    let mut dom = parse_html_chunked(
        r#"<!doctype html><html><body><canvas id="src" width="4" height="4"></canvas><canvas id="dst" width="4" height="4"></canvas></body></html>"#,
    );
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    let mut logs = realm
        .eval_script(
            &mut dom,
            r##"
            var c = document.getElementById("src");
            var ctx = c.getContext("2d");
            ctx.fillStyle = "#ff0000";
            ctx.fillRect(0, 0, 4, 4);
            var url = c.toDataURL("image/png");
            window.__blobInfo = "";
            c.toBlob(function(b) {
                window.__blobInfo = b ? (b.type + ":" + (b.size > 0)) : "null";
            }, "image/png");
            console.log(url.indexOf("data:image/png;base64,") === 0);
            "##,
            JsLimits::default(),
            Some("http://127.0.0.1:8080/index.html"),
            None,
            &cache,
        )
        .unwrap_or_else(|e| panic!("eval failed: {e}"))
        .console_logs;
    logs.extend(
        realm
            .eval_script(
                &mut dom,
                r#"console.log(window.__blobInfo);"#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .unwrap_or_else(|e| panic!("eval failed: {e}"))
            .console_logs,
    );
    assert_eq!(logs, vec!["true", "image/png:true"]);
}

#[test]
fn canvas_create_image_data_and_draw_image_blit() {
    let (_, logs) = run_eval(
        r#"<!doctype html><html><body><canvas id="src" width="4" height="4"></canvas><canvas id="dst" width="4" height="4"></canvas></body></html>"#,
        r#"
        var src = document.getElementById("src");
        var sctx = src.getContext("2d");
        var img = sctx.createImageData(2, 2);
        var img2 = sctx.createImageData(img);
        img.data[0] = 255; img.data[1] = 0; img.data[2] = 0; img.data[3] = 255;
        sctx.putImageData(img, 0, 0);
        var dst = document.getElementById("dst");
        var dctx = dst.getContext("2d");
        dctx.drawImage(src, 0, 0);
        var px = dctx.getImageData(0, 0, 1, 1).data;
        console.log([img.width, img.height, img.data.length, img2.width, img2.height].join(","));
        console.log([px[0], px[1], px[2], px[3]].join(","));
        "#,
        "http://127.0.0.1:8080/index.html",
    );
    assert_eq!(logs, vec!["2,2,16,2,2", "255,0,0,255"]);
}

#[test]
fn canvas_taint_propagates_and_blocks_readback() {
    let (_, logs) = run_eval(
        r#"<!doctype html><html><body><canvas id="src" width="4" height="4"></canvas><canvas id="dst" width="4" height="4"></canvas></body></html>"#,
        r#"
        var src = document.getElementById("src");
        var sctx = src.getContext("2d");
        sctx.drawImage({ src: "https://evil.example/a.png" }, 0, 0);
        var urlErr = "";
        try { src.toDataURL(); } catch (e) { urlErr = e.name; }
        var blobErr = "";
        try { src.toBlob(function() {}); } catch (e) { blobErr = e.name; }
        var dst = document.getElementById("dst");
        var dctx = dst.getContext("2d");
        dctx.drawImage(src, 0, 0);
        var dstErr = "";
        try { dst.toDataURL(); } catch (e) { dstErr = e.name; }
        console.log([urlErr, blobErr, dstErr].join(","));
        "#,
        "http://127.0.0.1:8080/index.html",
    );
    assert_eq!(logs, vec!["SecurityError,SecurityError,SecurityError"]);
}

#[test]
fn offscreen_canvas_draw_and_blit_to_canvas() {
    let (_, logs) = run_eval(
        r#"<!doctype html><html><body><canvas id="out" width="4" height="4"></canvas></body></html>"#,
        r##"
        var oc = new OffscreenCanvas(4, 4);
        var octx = oc.getContext("2d");
        octx.fillStyle = "#00ff00";
        octx.fillRect(0, 0, 4, 4);
        var c = document.getElementById("out");
        var ctx = c.getContext("2d");
        ctx.drawImage(oc, 0, 0);
        var px = ctx.getImageData(1, 1, 1, 1).data;
        console.log([oc.width, oc.height, px[0], px[1], px[2], px[3]].join(","));
        "##,
        "http://127.0.0.1:8080/index.html",
    );
    assert_eq!(logs, vec!["4,4,0,255,0,255"]);
}
