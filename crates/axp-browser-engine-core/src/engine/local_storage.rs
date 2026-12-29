//! `localStorage` partition keys and the changes that the host still has to save.

use std::collections::HashMap;

use axp_browser_ipc::MAX_LOCAL_STORAGE_WRITES;

use super::frame_state::{
    FrameState, diff_local_storage, merge_local_storage_seed, normalized_origin, schemeful_site,
};
use super::renderer::CoreRenderer;

/// Most bytes of keys and values in one report, far below the size limit of an IPC frame.
const MAX_REPORT_BYTES: usize = 4 * 1024 * 1024;

const COOKIE_KEY_PREFIX: &str = "\0axp_cookie";

impl FrameState {
    /// Return the site of the top-level page, which partitions the storage of this frame.
    pub(super) fn storage_site(&self) -> String {
        match &self.remote_page {
            Some(page) => page.top_site.clone(),
            None => schemeful_site(&self.url),
        }
    }

    /// Return the `(top-level site, origin)` key of this frame's `localStorage`.
    pub(super) fn storage_key(&self) -> (String, String) {
        (self.storage_site(), normalized_origin(&self.url))
    }
}

fn apply_writes(map: &mut HashMap<String, String>, writes: Vec<(String, Option<String>)>) {
    for (key, value) in writes {
        match value {
            Some(value) => map.insert(key, value),
            None => map.remove(&key),
        };
    }
}

impl CoreRenderer {
    /// Load the saved entries of `key` from the host and keep changes the host has not saved yet.
    pub(super) fn seed_local_storage(
        &mut self,
        key: &(String, String),
        seed: Vec<(String, String)>,
    ) {
        let current = self.local_storage_by_origin.entry(key.clone()).or_default();
        let saved = self.saved_local_storage.entry(key.clone()).or_default();
        let unsaved = diff_local_storage(saved, current);
        let (cookies, entries): (Vec<_>, Vec<_>) = seed
            .into_iter()
            .partition(|(name, _)| name.starts_with(COOKIE_KEY_PREFIX));
        merge_local_storage_seed(saved, entries);
        current.retain(|name, _| name.starts_with(COOKIE_KEY_PREFIX));
        current.extend(saved.iter().map(|(k, v)| (k.clone(), v.clone())));
        current.extend(cookies);
        apply_writes(current, unsaved);
    }

    /// Append the `localStorage` changes of `frame_id` that the host has not saved to `writes`.
    ///
    /// Changes over the limits stay unsaved and go into the next report.
    pub(super) fn report_local_storage(
        &mut self,
        frame_id: u64,
        writes: &mut Vec<(String, String, Option<String>)>,
    ) {
        let Some(key) = self.frames.get(&frame_id).map(FrameState::storage_key) else {
            return;
        };
        if key.1 == "null" {
            return;
        }
        let Some(current) = self.local_storage_by_origin.get(&key) else {
            return;
        };
        let saved = self.saved_local_storage.entry(key.clone()).or_default();
        let mut bytes = 0usize;
        for (name, value) in diff_local_storage(saved, current) {
            bytes = bytes
                .saturating_add(name.len())
                .saturating_add(value.as_ref().map_or(0, String::len));
            if writes.len() >= MAX_LOCAL_STORAGE_WRITES
                || (bytes > MAX_REPORT_BYTES && !writes.is_empty())
            {
                break;
            }
            apply_writes(saved, vec![(name.clone(), value.clone())]);
            writes.push((key.1.clone(), name, value));
        }
    }
}

#[cfg(test)]
mod tests {
    use axp_browser_ipc::RendererToHost;

    use super::super::oopif_routing::OpenChildFrameArgs;
    use super::*;

    type Writes = Vec<(String, String, Option<String>)>;

    fn frame_of(reply: RendererToHost) -> u64 {
        match reply {
            RendererToHost::Navigated { frame_id, .. } => frame_id,
            other => panic!("expected Navigated, got {other:?}"),
        }
    }

    fn tick(renderer: &mut CoreRenderer, frame: u64, ms: u64) -> Writes {
        match renderer.tick_frame(frame, ms).expect("tick") {
            RendererToHost::TickFrameResult {
                child_storage_writes,
                ..
            } => child_storage_writes,
            other => panic!("expected TickFrameResult, got {other:?}"),
        }
    }

    fn write(origin: &str, key: &str, value: Option<&str>) -> (String, String, Option<String>) {
        (origin.to_owned(), key.to_owned(), value.map(str::to_owned))
    }

    fn child(renderer: &mut CoreRenderer, id: u64, top_url: &str, html: &str) -> u64 {
        frame_of(
            renderer
                .open_child_frame(OpenChildFrameArgs {
                    tab_id: 1,
                    child_frame_id: id,
                    parent_frame_id: id + 1,
                    top_frame_id: id + 1,
                    parent_length: 1,
                    viewport_width: 300,
                    viewport_height: 150,
                    referrer: String::new(),
                    attention: axp_browser_ipc::WirePageAttention::Visible,
                    url: "https://widget.test/w".to_owned(),
                    html: html.to_owned(),
                    top_url: top_url.to_owned(),
                    local_storage_seed: Vec::new(),
                    idb_seed: Vec::new(),
                })
                .expect("open child"),
        )
    }

    #[test]
    fn timer_changes_reach_the_host_once() {
        let mut renderer = CoreRenderer::new();
        let html = "<script>setTimeout(function () {\
            localStorage.setItem('token', 'T'); localStorage.removeItem('old'); }, 50);</script>";
        let seed = vec![("old".to_owned(), "1".to_owned())];
        let frame = frame_of(
            renderer
                .open_url(1, "https://a.test/", Some(html), seed)
                .expect("open"),
        );
        assert_eq!(tick(&mut renderer, frame, 0), Vec::new());
        let origin = "https://a.test";
        assert_eq!(
            tick(&mut renderer, frame, 60),
            vec![
                write(origin, "old", None),
                write(origin, "token", Some("T"))
            ]
        );
        assert_eq!(tick(&mut renderer, frame, 0), Vec::new());
    }

    #[test]
    fn navigation_keeps_unsaved_changes_over_the_seed() {
        let mut renderer = CoreRenderer::new();
        let url = "https://a.test/";
        let seed = |v: &str| vec![("k".to_owned(), v.to_owned())];
        let frame = frame_of(
            renderer
                .open_url(1, url, Some("<p>a</p>"), seed("saved"))
                .expect("open"),
        );
        renderer
            .eval_script(frame, "localStorage.setItem('k', 'new')")
            .expect("eval");
        renderer
            .navigate(1, frame, url, Some("<p>b</p>"), seed("saved"))
            .expect("navigate");
        assert_eq!(
            tick(&mut renderer, frame, 0),
            vec![write("https://a.test", "k", Some("new"))]
        );
    }

    #[test]
    fn one_site_in_two_pages_has_separate_storage() {
        let mut renderer = CoreRenderer::new();
        let set = "<script>localStorage.setItem('id', 'one');</script>";
        let read = "<div id='r'></div><script>\
            document.getElementById('r').textContent = String(localStorage.getItem('id'));</script>";
        child(&mut renderer, 100, "https://a.test/", set);
        let other = child(&mut renderer, 200, "https://b.test/", read);
        match renderer.query_selector_text(other, "#r").expect("query") {
            RendererToHost::QuerySelectorTextResult { text, .. } => {
                assert_eq!(text.as_deref(), Some("null"));
            }
            reply => panic!("unexpected query result: {reply:?}"),
        }
        let again = child(&mut renderer, 300, "https://a.test/x", read);
        match renderer.query_selector_text(again, "#r").expect("query") {
            RendererToHost::QuerySelectorTextResult { text, .. } => {
                assert_eq!(text.as_deref(), Some("one"));
            }
            reply => panic!("unexpected query result: {reply:?}"),
        }
    }
}
