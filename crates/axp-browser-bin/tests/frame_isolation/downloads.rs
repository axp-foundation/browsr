//! Files that pages, links and addresses lead to, with real renderer processes.
#![allow(clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axp_browser_host::{
    ActorContext, BrowserServerOptions, ExecOptions, HostError, ProfileRegistry, SaveAddress,
};
use axp_browser_proto::{DownloadProgressEvent, DownloadState, HostEvent};
use tokio::sync::mpsc;

use super::windows::{Browser, page};

type Reply = (String, Vec<(String, String)>, String);

struct Downloads {
    browser: Browser,
    /// Every request for a file, in order.
    asked: Arc<Mutex<Vec<String>>>,
    dir: PathBuf,
}

/// Answer `/file...` with an attachment. The body tells which cookie and referrer came.
fn file(path: &str, request: &str) -> Reply {
    let header = |name: &str| {
        request
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix(name)
                    .map(str::to_owned)
            })
            .unwrap_or_default()
    };
    let headers = vec![
        ("Content-Type".to_owned(), "application/zip".to_owned()),
        (
            "Content-Disposition".to_owned(),
            "attachment; filename=\"named.zip\"".to_owned(),
        ),
    ];
    let body = if path.starts_with("/file/big") {
        "b".repeat(17 * 1024 * 1024)
    } else {
        format!(
            "{path}|{}|{}",
            header("cookie: "),
            header("sec-fetch-site: ")
        )
    };
    ("200 OK".to_owned(), headers, body)
}

impl Downloads {
    async fn start(name: &str, script: &'static str) -> Self {
        Self::start_with(name, script, None).await
    }

    /// Start a browser that sends its events to the window behind `events`.
    async fn start_with(
        name: &str,
        script: &'static str,
        events: Option<mpsc::Sender<HostEvent>>,
    ) -> Self {
        let dir = std::env::temp_dir().join(format!("axp-saved-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("directory");
        let options = BrowserServerOptions {
            allow_loopback_downloads: true,
            download_event_tx: events,
            transfer_root: Some(dir.clone()),
            profile_registry: Some(Arc::new(
                ProfileRegistry::in_memory("default").expect("profiles"),
            )),
            ..BrowserServerOptions::default()
        };
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&asked);
        let browser = Browser::serve_with(options, move |path, request| {
            if path.starts_with("/file") {
                log.lock().expect("log").push(path.clone());
                return file(&path, &request);
            }
            let mut reply = page(script);
            reply
                .1
                .push(("Set-Cookie".to_owned(), "user=me; Path=/".to_owned()));
            reply
        })
        .await;
        Self {
            browser,
            asked,
            dir,
        }
    }

    /// Wait until `count` files are complete and return them.
    async fn files(&self, count: usize) -> Vec<DownloadProgressEvent> {
        let manager = self.browser.state.download_manager();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        let mut files = Vec::new();
        while tokio::time::Instant::now() < deadline {
            files = manager.lock().await.list().await;
            let is_done = |file: &DownloadProgressEvent| file.state == DownloadState::Completed;
            if files.len() == count && files.iter().all(is_done) {
                return files;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("{count} files expected: {files:?}");
    }

    fn requests(&self) -> Vec<String> {
        let mut asked = self.asked.lock().expect("log").clone();
        asked.sort();
        asked
    }

    async fn one_file(&self) -> (String, String) {
        let files = self.files(1).await;
        let body = std::fs::read_to_string(&files[0].dest_path).expect("saved file");
        (files[0].filename.clone(), body)
    }

    async fn stop(self) {
        self.browser.stop().await;
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The page stays, and the file comes with the cookies of the person.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_link_to_an_attachment_saves_it_and_keeps_the_page() {
    let saved = Downloads::start(
        "link",
        "onPress(function () { location.href = '/file/a'; put('state', 'asked'); });",
    )
    .await;
    saved.browser.press().await;
    let (name, body) = saved.one_file().await;
    assert_eq!(name, "named.zip");
    assert!(body.starts_with("/file/a|user=me|"), "{body}");
    let tab = saved.browser.first_tab;
    saved.browser.expect_text(tab, "state", "asked").await;
    assert_eq!(saved.requests(), ["/file/a"], "the answer goes to the disk");
    saved.stop().await;
}

/// The tab that a link opened for a file goes away again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_tab_for_a_file_closes() {
    let saved = Downloads::start(
        "tab",
        "onPress(function () { window.open('/file/b'); put('state', 'asked'); });",
    )
    .await;
    saved.browser.press().await;
    let (_, body) = saved.one_file().await;
    assert!(body.starts_with("/file/b|user=me|"), "{body}");
    assert_eq!(saved.browser.expect_tabs(1).await, saved.browser.first_tab);
    saved.stop().await;
}

/// The attribute names the file, but the name of the server comes first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn download_links_and_blobs_reach_the_disk() {
    let saved = Downloads::start(
        "blob",
        "function save(href, name) {
           var a = document.createElement('a');
           a.href = href; a.download = name; a.click();
         }
         onPress(function () {
           save('/file/c', 'mine.zip');
           var url = URL.createObjectURL(new Blob(['v'.repeat(5000000)], {type: 'video/mp4'}));
           save(url, 'clip');
           URL.revokeObjectURL(url);
           save('data:text/plain,short', 'note.txt');
         });",
    )
    .await;
    saved.browser.press().await;
    let mut files: Vec<_> = saved
        .files(3)
        .await
        .into_iter()
        .map(|file| {
            let size = std::fs::metadata(&file.dest_path).expect("file").len();
            (file.filename, size == file.bytes_received, size)
        })
        .collect();
    files.sort();
    assert_eq!(files[0], ("clip.mp4".to_owned(), true, 5_000_000));
    assert_eq!(files[1].0, "named.zip");
    assert_eq!(files[2], ("note.txt".to_owned(), true, 5));
    saved.stop().await;
}

/// A file that is larger than any page, and one in an `<iframe>`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn large_files_and_iframe_files_are_saved() {
    let saved = Downloads::start(
        "large",
        "onPress(function () {
           var f = document.createElement('iframe');
           f.src = '/file/frame';
           document.body.appendChild(f);
           setTimeout(function () { location.href = '/file/big'; }, 300);
         });",
    )
    .await;
    saved.browser.press().await;
    let mut sizes: Vec<u64> = saved
        .files(2)
        .await
        .iter()
        .map(|file| file.bytes_received)
        .collect();
    sizes.sort_unstable();
    assert_eq!(sizes[1], 17 * 1024 * 1024);
    assert!(sizes[0] < 100, "{sizes:?}");
    // A page of that size stops early, so the file needs a second request.
    let asked = ["/file/big", "/file/big", "/file/frame"];
    assert_eq!(saved.requests(), asked);
    saved.stop().await;
}

/// The person chooses the place, and an agent learns that an address is a file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chosen_place_and_an_agent_that_opens_a_file() {
    let saved = Downloads::start("place", "put('state', 'open');").await;
    let commands = saved.browser.state.commands();
    let (tab, options) = (saved.browser.first_tab, ExecOptions::default());
    let place = saved.dir.join("my file.bin");
    std::fs::write(&place, "old").expect("old file");
    let save = SaveAddress {
        url: format!("{}/file/d", saved.browser.base.trim_end_matches('/')),
        destination: Some(place.clone()),
        ..SaveAddress::default()
    };
    let url = save.url.clone();
    commands
        .save_address(&ActorContext::Human, tab, save, &options)
        .await
        .expect("save");
    saved.files(1).await;
    let body = std::fs::read_to_string(&place).expect("chosen place");
    assert!(body.starts_with("/file/d|user=me|"), "{body}");

    let lost = SaveAddress {
        url: url.clone(),
        destination: Some(saved.dir.join("missing/x.bin")),
        ..SaveAddress::default()
    };
    let refused = commands.save_address(&ActorContext::Human, tab, lost, &options);
    assert!(refused.await.is_err());

    // The config of the person decides where the next file goes.
    let chosen = saved.dir.join("chosen");
    let set = |value| commands.set_setting(&ActorContext::Human, "download_dir", value, &options);
    assert!(set("not/absolute".into()).is_err());
    set(chosen.display().to_string().into()).expect("directory");
    let opened = commands.navigate(&ActorContext::Human, tab, &url, &options);
    assert!(matches!(
        opened.await,
        Err(HostError::BecameDownload { .. })
    ));
    let files = saved.files(2).await;
    let is_there =
        |file: &DownloadProgressEvent| PathBuf::from(&file.dest_path).starts_with(&chosen);
    assert!(files.iter().any(is_there), "{files:?}");
    saved.browser.expect_text(tab, "state", "open").await;
    saved.stop().await;
}

/// An `<iframe>` keeps its document when it loads a file. Its sandbox can refuse files.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_iframe_keeps_its_document_and_its_sandbox_refuses_files() {
    let saved = Downloads::start(
        "sandbox",
        "function frame(id, sandbox, src) {
           var f = document.createElement('iframe');
           f.id = id;
           if (sandbox !== null) f.setAttribute('sandbox', sandbox);
           f.src = src;
           document.body.appendChild(f);
           return f;
         }
         if (location.pathname === '/') {
           var kept = frame('kept', null, '/inner');
           kept.onload = function () {
             kept.onload = null;
             frame('no', 'allow-same-origin', '/file/no');
             frame('yes', 'allow-same-origin allow-downloads', '/file/yes');
             kept.contentWindow.location.href = '/file/kept';
             setTimeout(function () {
               put('inner', kept.contentWindow.location.pathname);
             }, 1500);
           };
         }",
    )
    .await;
    let files = saved.files(2).await;
    let mut urls: Vec<&str> = files
        .iter()
        .filter_map(|file| file.url.rsplit('/').next())
        .collect();
    urls.sort_unstable();
    assert_eq!(urls, ["kept", "yes"]);
    let tab = saved.browser.first_tab;
    saved.browser.expect_text(tab, "inner", "/inner").await;
    assert_eq!(saved.files(2).await.len(), 2);
    let texts = saved.browser.texts(tab).await;
    assert!(
        !texts.iter().any(|text| text.contains("/file/no")),
        "{texts:?}"
    );
    assert_eq!(saved.requests(), ["/file/kept", "/file/no", "/file/yes"]);
    saved.stop().await;
}

/// "Save link as" and the config "Ask where to save" ask with the name that the server gives.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_window_asks_for_the_place_of_a_file() {
    let (events, mut received) = mpsc::channel(256);
    let script = "onPress(function () { location.href = '/file/asked'; });";
    let saved = Downloads::start_with("asks", script, Some(events)).await;
    let mut question = async || loop {
        let event = tokio::time::timeout(Duration::from_secs(15), received.recv()).await;
        if let HostEvent::DownloadNeedsPlace { id, path } = event.expect("in time").expect("event")
        {
            return (id, PathBuf::from(path));
        }
    };
    let commands = saved.browser.state.commands();
    let options = ExecOptions::default();
    let save = SaveAddress {
        url: format!("{}/file/menu", saved.browser.base.trim_end_matches('/')),
        asks_place: true,
        ..SaveAddress::default()
    };
    let tab = saved.browser.first_tab;
    let menu = commands.save_address(&ActorContext::Human, tab, save, &options);
    menu.await.expect("save");
    let manager = saved.browser.state.download_manager();
    let (id, proposed) = question().await;
    assert!(proposed.ends_with("downloads/named.zip"), "{proposed:?}");
    let first = saved.dir.join("first.zip");
    manager
        .lock()
        .await
        .place(id, first.clone())
        .await
        .expect("place");
    saved.files(1).await;
    assert!(first.exists() && !proposed.exists());

    commands
        .set_setting(
            &ActorContext::Human,
            "ask_download_location",
            true.into(),
            &options,
        )
        .expect("config");
    saved.browser.press().await;
    let (id, _) = question().await;
    let second = saved.dir.join("second.zip");
    manager
        .lock()
        .await
        .place(id, second.clone())
        .await
        .expect("place");
    saved.files(2).await;
    assert!(second.exists());
    saved.stop().await;
}
