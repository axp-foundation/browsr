//! Tests of links that save their target.

use browsr_ipc::{
    HostToRenderer, MAX_PAGE_FILE_PART_BYTES, RendererToHost, WireInputEvent, WireModifiers,
    WirePageFilePart,
};

use super::agent_pool::CrossAgentMessage;
use crate::engine::CoreRenderer;

struct Page(CoreRenderer, u64);

impl Page {
    fn open(body: &str) -> Self {
        let html = format!("<!doctype html><style>*{{margin:0}}</style>{body}");
        let mut renderer = CoreRenderer::new();
        let reply = renderer.open_url(1, "https://a.example/dir/", Some(&html), Vec::new());
        match reply.expect("open") {
            RendererToHost::Navigated { frame_id, .. } => Self(renderer, frame_id),
            other => panic!("unexpected reply: {other:?}"),
        }
    }

    fn run(&mut self, script: &str) {
        self.0.eval_script(self.1, script).expect("script");
    }

    /// Return the address, the name and the referrer of every file that the page saved.
    fn saved(&mut self) -> Vec<(String, Option<String>)> {
        let frame = self.0.frames.get_mut(&self.1).expect("frame");
        std::mem::take(&mut frame.queued_agent_messages)
            .into_iter()
            .filter_map(|message| match message {
                CrossAgentMessage::Window(browsr_proto::WireWindowMessage::Download {
                    navigation,
                    name,
                }) => {
                    assert_eq!(
                        navigation.source_origin.as_deref(),
                        Some("https://a.example")
                    );
                    Some((navigation.url, name))
                }
                _ => None,
            })
            .collect()
    }

    fn read(&mut self, url: &str, offset: u64) -> Option<WirePageFilePart> {
        let request = HostToRenderer::ReadPageFile {
            frame_id: self.1,
            url: url.to_owned(),
            offset,
        };
        match self.0.handle_command_sync(request) {
            RendererToHost::PageFile { part } => part,
            other => panic!("unexpected reply: {other:?}"),
        }
    }
}

fn click(attributes: &str) -> Vec<(String, Option<String>)> {
    let mut page = Page::open(&format!("<a id=a {attributes}>file</a>"));
    page.run("document.getElementById('a').click()");
    page.saved()
}

#[test]
fn a_link_with_the_download_attribute_saves_its_target() {
    let file = |name: Option<&str>| {
        vec![(
            "https://a.example/dir/f.zip".to_owned(),
            name.map(str::to_owned),
        )]
    };
    assert_eq!(click("href=f.zip download"), file(None));
    assert_eq!(
        click("href=f.zip download=report.zip"),
        file(Some("report.zip"))
    );
    // A target does not matter, and a file of another origin loads as usual.
    assert_eq!(click("href=f.zip download target=_blank"), file(None));
    assert_eq!(click("href=https://b.example/f.zip download"), []);
    assert_eq!(click("href=f.zip"), []);
    assert_eq!(click("href='javascript:void 0' download"), []);
}

#[test]
fn a_click_with_alt_saves_any_link() {
    let mut page = Page::open("<a href=https://b.example/x.pdf style='display:block'>link</a>");
    let alt = WireModifiers {
        alt: true,
        ..WireModifiers::default()
    };
    for event in [
        WireInputEvent::Modifiers(alt),
        WireInputEvent::PointerDown {
            x: 5,
            y: 5,
            button: 0,
        },
        WireInputEvent::PointerUp {
            x: 5,
            y: 5,
            button: 0,
        },
    ] {
        page.0.handle_input_event(page.1, event).expect("input");
    }
    let url = "https://b.example/x.pdf".to_owned();
    assert_eq!(page.saved(), [(url, None)]);
}

#[test]
fn the_host_reads_a_blob_that_the_page_revoked() {
    let mut page = Page::open("<p>text</p>");
    let size = MAX_PAGE_FILE_PART_BYTES + 3;
    page.run(&format!(
        "const file = new Blob(['x'.repeat({size})], {{type: 'video/mp4'}});
         const link = document.createElement('a');
         link.href = URL.createObjectURL(file);
         link.download = 'clip.mp4';
         link.click();
         URL.revokeObjectURL(link.href);"
    ));
    let saved = page.saved();
    let [(url, name)] = saved.as_slice() else {
        panic!("one file: {saved:?}");
    };
    assert_eq!(name.as_deref(), Some("clip.mp4"));
    let first = page.read(url, 0).expect("first part");
    assert_eq!(first.total, size as u64);
    assert_eq!(first.content_type, "video/mp4");
    assert_eq!(first.bytes.len(), MAX_PAGE_FILE_PART_BYTES);
    let next = page.read(url, first.bytes.len() as u64).expect("next part");
    assert_eq!(next.bytes, b"xxx");
    assert_eq!(page.read(url, size as u64).expect("end").bytes, b"");
    assert_eq!(page.read(url, 0), None, "the file is gone");
}

#[test]
fn the_host_reads_data_addresses_and_live_blobs() {
    let mut page = Page::open("<p id=out></p>");
    let data = page.read("data:text/plain;base64,aGk=", 0).expect("data");
    assert_eq!((data.bytes.as_slice(), data.total), (&b"hi"[..], 2));
    page.run("document.getElementById('out').textContent = URL.createObjectURL(new Blob(['pic']))");
    let dom = page.0.dom(page.1).expect("dom");
    let out = dom.iter_slots().find(|node| node.attr("id") == Some("out"));
    let url = dom.text_content(out.expect("out").slot_index);
    assert_eq!(page.read(&url, 0).expect("blob").bytes, b"pic");
    assert_eq!(page.read("blob:axp://999", 0), None);
}

#[test]
fn a_page_saves_one_file_without_the_person() {
    let mut page = Page::open("<a id=a href=f.zip download>file</a>");
    page.run("for (let i = 0; i < 5; i++) document.getElementById('a').click()");
    assert_eq!(page.saved().len(), 1);
}

#[test]
fn a_sandbox_keeps_files_away() {
    for (flags, files) in [("allow-scripts", 0), ("allow-scripts allow-downloads", 1)] {
        let mut page = Page::open(&format!(
            "<iframe id=f sandbox='allow-same-origin {flags}' srcdoc=\"<a id=a href='data:,x' download>f</a>\"></iframe>"
        ));
        page.run("document.getElementById('f').contentDocument.getElementById('a').click()");
        let frame = page.0.frames.get_mut(&page.1).expect("frame");
        assert_eq!(frame.queued_agent_messages.len(), files, "{flags}");
    }
}
