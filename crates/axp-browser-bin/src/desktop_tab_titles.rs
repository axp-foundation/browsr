//! Tab title fallback resolution and `state://browser/tabs` snapshot enrichment for desktop.

use std::collections::HashMap;

use axp_browser_host::{BrowserServerState, EngineAdapter};
use serde_json::Value;

/// Derive a clean human-readable tab title from the renderer `<title>` and committed URL.
pub(crate) fn resolve_tab_title(doc_title: &str, url: &str) -> String {
    let t = doc_title.trim();
    if !t.is_empty() && t != url.trim() && !t.eq_ignore_ascii_case("about:blank") {
        return t.to_owned();
    }
    let u = url.trim();
    if u.is_empty() || u.eq_ignore_ascii_case("about:blank") {
        return "New Tab".to_owned();
    }
    if let Some(route) = u.strip_prefix("browsr://") {
        let base = route.split(['/', '?', '#']).next().unwrap_or("").trim();
        let mut ch = base.chars();
        return match ch.next() {
            Some(c) if !base.eq_ignore_ascii_case("home") => {
                format!("{}{}", c.to_uppercase(), ch.as_str())
            }
            _ => "New Tab".to_owned(),
        };
    }
    if let Some(rest) = u
        .strip_prefix("https://")
        .or_else(|| u.strip_prefix("http://"))
    {
        let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host = auth.rsplit_once('@').map_or(auth, |(_, h)| h).trim();
        let clean = host
            .strip_prefix("www.")
            .or_else(|| host.strip_prefix("WWW."))
            .unwrap_or(host);
        if !clean.is_empty() {
            return clean.to_owned();
        }
    }
    u.strip_prefix("file://")
        .and_then(|p| p.rsplit('/').find(|s| !s.is_empty()))
        .unwrap_or(u)
        .to_owned()
}

/// Title that a page last reported for its address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PageTitle {
    pub(crate) url: String,
    pub(crate) title: String,
}

/// Enrich a `state://browser/tabs` JSON snapshot with known titles and `pinned`/`muted` flags.
pub(crate) async fn enrich_tabs_snapshot_json<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    titles: &HashMap<u64, PageTitle>,
    raw_json: &str,
) -> String {
    let Ok(mut root) = serde_json::from_str::<Value>(raw_json) else {
        return raw_json.to_owned();
    };
    let Some(tabs) = root.get_mut("tabs").and_then(Value::as_array_mut) else {
        return raw_json.to_owned();
    };
    for item in tabs.iter_mut() {
        let Some(obj) = item.as_object_mut() else {
            continue;
        };
        let Some(tab_id) = obj.get("tab_id").and_then(Value::as_u64) else {
            continue;
        };
        let url = obj
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        // The title of an earlier address says nothing about this one.
        let title = titles
            .get(&tab_id)
            .filter(|known| known.url == url)
            .map_or("", |known| known.title.as_str());
        if let Ok(tab) = state.get_tab(tab_id).await {
            obj.insert("pinned".to_owned(), Value::Bool(tab.pinned));
            obj.insert("muted".to_owned(), Value::Bool(tab.muted));
        }
        obj.insert(
            "title".to_owned(),
            Value::String(resolve_tab_title(title, &url)),
        );
    }
    serde_json::to_string(&root).unwrap_or_else(|_| raw_json.to_owned())
}
