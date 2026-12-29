//! Tests of `addEventListener` on objects that are not in the document.

use crate::js::media_playback_tests::Page;

/// Checks that the object works the same before and after it got a listener.
const PROBE: &str = r#"
    var wrong = [];
    function probe(name, target, use) {
        var before = String(use(target));
        target.addEventListener('any', function() {});
        var after;
        try { after = String(use(target)); } catch (e) { after = String(e); }
        if (before !== after) wrong.push(name + ': ' + before + ' -> ' + after);
        if (Object.keys(target).join().indexOf('listeners') >= 0) wrong.push(name + ' shows it');
        if (!(target instanceof EventTarget)) wrong.push(name + ' is no EventTarget');
    }
"#;

#[test]
fn a_listener_keeps_the_state_of_its_target() {
    let mut page = Page::new("");
    page.eval(PROBE);
    let wrong = page.eval(
        r#"
        probe('canvas', new OffscreenCanvas(3, 4), o => o.width + typeof o.getContext('2d'));
        probe('signal', AbortSignal.timeout(1000), o => o.aborted);
        probe('port', new MessageChannel().port1, o => o.postMessage(1));
        probe('reader', new FileReader(), o => o.readyState + ':' + o.result);
        var audio = new AudioContext();
        probe('audio', audio, o => o.state + o.sampleRate + o.currentTime);
        probe('gain', audio.createGain(), o => o.gain.value);
        probe('query', matchMedia('(min-width:1px)'), o => o.matches + o.media);
        probe('fonts', document.fonts, o => o.status + o.size);
        probe('orientation', screen.orientation, o => o.type);
        wrong.join('\n')
        "#,
    );
    assert_eq!(wrong, "");
}

#[test]
fn a_database_works_after_it_got_a_listener() {
    let mut page = Page::new("");
    page.eval(
        r#"
        var log = [];
        var request = indexedDB.open('x', 1);
        request.addEventListener('upgradeneeded', function() {
            request.result.createObjectStore('s');
            log.push('upgrade');
        });
        request.addEventListener('success', function() {
            var db = request.result;
            db.addEventListener('versionchange', function() {});
            db.addEventListener('close', function() {});
            var tx = db.transaction('s', 'readwrite');
            tx.addEventListener('complete', function() { log.push('complete'); });
            tx.objectStore('s').put('value', 'key');
            var read = tx.objectStore('s').get('key');
            read.addEventListener('success', function() { log.push(db.name + read.result); });
        });
        "#,
    );
    page.run_tasks();
    assert_eq!(page.eval("log.join()"), "upgrade,xvalue,complete");
}

#[test]
fn a_file_reader_tells_its_listeners_each_step() {
    let mut page = Page::new("");
    page.eval(
        r#"
        var log = [];
        var reader = new FileReader();
        for (const type of ['loadstart', 'progress', 'load', 'abort', 'loadend']) {
            reader.addEventListener(type, e => log.push(e.type + e.loaded + '/' + reader.readyState));
        }
        reader.onload = e => log.push('on' + e.type + e.target.result);
        reader.readAsText(new Blob(['abc']));
        "#,
    );
    page.run_tasks();
    assert_eq!(
        page.eval("log.join()"),
        "loadstart3/1,progress3/1,onloadabc,load3/2,loadend3/2"
    );
    // A stopped read gives no result.
    page.eval("log = []; reader.readAsText(new Blob(['abc'])); reader.abort();");
    page.run_tasks();
    assert_eq!(
        page.eval("log.join() + reader.result"),
        "abort0/2,loadend0/2null"
    );
}

#[test]
fn an_audio_context_tells_about_a_new_state() {
    let mut page = Page::new("");
    page.eval(
        r#"
        var log = [];
        var audio = new AudioContext();
        audio.onstatechange = () => log.push('on ' + audio.state);
        audio.addEventListener('statechange', () => log.push(audio.state));
        audio.resume();
        audio.suspend();
        "#,
    );
    page.run_tasks();
    assert_eq!(page.eval("log.join()"), "on suspended,suspended");
}
