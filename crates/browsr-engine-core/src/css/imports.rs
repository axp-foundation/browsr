//! CSS `@import` resolution, cycle/depth guards, and per-document import storage.

use std::collections::{HashMap, HashSet};

use crate::dom::SlabDom;
use crate::hash::FxHashMap;

use super::at_rules::{MediaEnv, media_query_matches};
use super::at_rules_ext::eval_supports_query;
use super::rule_index::{media_env_key, parse_stylesheet_cached};

/// Maximum nested `@import` chain depth allowed for a document.
pub(crate) const MAX_IMPORT_DEPTH: usize = 8;

/// Per-document CSS `@import` state attached lazily to [`SlabDom`].
#[derive(Debug, Clone, Default)]
pub(crate) struct CssImportStore {
    document_base_url: Option<String>,
    style_base_urls: FxHashMap<u32, String>,
    imported_stylesheets: HashMap<String, String>,
    import_depths: HashMap<String, usize>,
    pending_import_urls: HashSet<String>,
    revision: u64,
}

impl crate::attachments::DomAttachment for CssImportStore {
    fn clone_box(&self) -> Box<dyn crate::attachments::DomAttachment> {
        Box::new(self.clone())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

impl CssImportStore {
    /// Return the document base URL used to resolve inline `<style>` `@import` rules.
    pub(crate) fn document_base_url(&self) -> Option<&str> {
        self.document_base_url.as_deref()
    }

    /// Return the resolved stylesheet URL associated with `<style>` slot `slot`, if any.
    pub(crate) fn style_base_url(&self, slot: u32) -> Option<&str> {
        self.style_base_urls.get(&slot).map(String::as_str)
    }

    /// Return the raw CSS body for a fetched `@import` stylesheet URL.
    pub(crate) fn imported_stylesheet(&self, url: &str) -> Option<&str> {
        self.imported_stylesheets.get(url).map(String::as_str)
    }

    /// Return the recorded import depth for `url` (1 for direct `@import` of root CSS).
    pub(crate) fn import_depth(&self, url: &str) -> Option<usize> {
        self.import_depths.get(url).copied()
    }

    /// Return whether `url` was requested via an `@import` rule.
    pub(crate) fn is_pending_import(&self, url: &str) -> bool {
        self.pending_import_urls.contains(url)
    }

    /// Return a monotonically increasing revision incremented on stylesheet inserts.
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// Record a request to fetch `url` at `depth`. Returns `true` if newly queued
    /// within [`MAX_IMPORT_DEPTH`].
    pub(crate) fn record_import_request(&mut self, url: String, depth: usize) -> bool {
        if depth > MAX_IMPORT_DEPTH {
            return false;
        }
        if self.imported_stylesheets.contains_key(&url) {
            return false;
        }
        if !self.pending_import_urls.insert(url.clone()) {
            return false;
        }
        self.import_depths.entry(url).or_insert(depth);
        true
    }
}

/// Resolve a CSS `@import` target `raw` against `base_url`.
pub(crate) fn resolve_import_url(base_url: &str, raw: &str) -> String {
    let trimmed = raw.trim();
    if url::Url::parse(trimmed).is_ok() {
        return trimmed.to_owned();
    }
    url::Url::parse(base_url)
        .ok()
        .and_then(|base| base.join(trimmed).ok())
        .map_or_else(|| trimmed.to_owned(), |u| u.to_string())
}

/// Store the document base URL on `dom`'s lazy [`CssImportStore`].
pub(crate) fn set_document_base_url(dom: &mut SlabDom, url: String) {
    let store = dom.css_imports.get_or_insert_with(CssImportStore::default);
    store.document_base_url = Some(url);
}

/// Associate an external `<style>` element slot with its resolved stylesheet URL.
pub(crate) fn set_style_base_url(dom: &mut SlabDom, slot: u32, url: String) {
    let store = dom.css_imports.get_or_insert_with(CssImportStore::default);
    store.style_base_urls.insert(slot, url);
}

/// Insert or replace an imported stylesheet body on `dom` and invalidate style caches.
pub(crate) fn insert_imported_stylesheet(dom: &mut SlabDom, url: String, css: String) {
    let store = dom.css_imports.get_or_insert_with(CssImportStore::default);
    store.imported_stylesheets.insert(url, css);
    store.revision = store.revision.wrapping_add(1);
    dom.style_epoch = dom.style_epoch.wrapping_add(1);
    dom.mark_full_style_dirty();
}

/// Return resolved `@import` URLs declared in `css` whose media and `@supports`
/// conditions match `env`, preserving declaration order.
pub(crate) fn extract_matching_import_urls(
    css: &str,
    base_url: &str,
    env: &MediaEnv,
) -> Vec<String> {
    if !css.contains("@import") && !css.contains("@IMPORT") {
        return Vec::new();
    }
    let sheet = parse_stylesheet_cached(css, env, media_env_key(env));
    if sheet.imports.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(sheet.imports.len());
    let mut seen = HashSet::new();
    for imp in &sheet.imports {
        let raw = imp.url.trim();
        if raw.is_empty()
            || raw
                .get(..5)
                .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
        {
            continue;
        }
        if let Some(ref media) = imp.media
            && !media_query_matches(media, env)
        {
            continue;
        }
        if let Some(ref cond) = imp.supports
            && !eval_supports_query(cond)
        {
            continue;
        }
        let resolved = resolve_import_url(base_url, raw);
        if seen.insert(resolved.clone()) {
            out.push(resolved);
        }
    }
    out
}

/// Discover `@import` URLs from connected `<style>` elements in `dom`, record them
/// in `dom`'s import store at depth 1, and return newly queued resolved URLs.
pub(crate) fn collect_doc_import_hints(
    dom: &mut SlabDom,
    doc_url: &str,
    env: &MediaEnv,
) -> Vec<String> {
    let style_texts = super::single_style::collect_style_texts_fast(dom);
    if style_texts.is_empty() {
        return Vec::new();
    }
    let mut discovered = Vec::new();
    for css in &style_texts {
        for resolved in extract_matching_import_urls(css, doc_url, env) {
            discovered.push(resolved);
        }
    }
    if discovered.is_empty() {
        return Vec::new();
    }
    set_document_base_url(dom, doc_url.to_owned());
    let store = dom.css_imports.get_or_insert_with(CssImportStore::default);
    let mut out = Vec::new();
    for resolved in discovered {
        if store.record_import_request(resolved.clone(), 1) {
            out.push(resolved);
        }
    }
    out
}

/// Record nested `@import` URLs found in an ingested stylesheet at `parent_depth`
/// and return newly queued resolved URLs within [`MAX_IMPORT_DEPTH`].
pub(crate) fn collect_nested_import_hints(
    dom: &mut SlabDom,
    css: &str,
    stylesheet_url: &str,
    parent_depth: usize,
    env: &MediaEnv,
) -> Vec<String> {
    let child_depth = parent_depth.saturating_add(1);
    if child_depth > MAX_IMPORT_DEPTH {
        return Vec::new();
    }
    let urls = extract_matching_import_urls(css, stylesheet_url, env);
    if urls.is_empty() {
        return Vec::new();
    }
    let store = dom.css_imports.get_or_insert_with(CssImportStore::default);
    let mut out = Vec::new();
    for resolved in urls {
        if store.record_import_request(resolved.clone(), child_depth) {
            out.push(resolved);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::{Color, compute_styles_with_media};
    use crate::dom::parse_html_chunked;

    fn find_slot_by_tag(dom: &SlabDom, tag: &str) -> u32 {
        dom.iter_slots()
            .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)))
            .map(|s| s.slot_index)
            .expect("element present")
    }

    #[test]
    fn extracts_url_and_string_imports_relative_to_stylesheet() {
        let css = r#"
            @import url("debian.css");
            @import "other.css";
            @import url("print-only.css") print;
            @import url("data:text/css,body{color:red}");
            body { color: black; }
        "#;
        let urls = extract_matching_import_urls(
            css,
            "https://www.debian.org/css/debhome.css",
            &MediaEnv::default(),
        );
        assert_eq!(
            urls,
            vec![
                "https://www.debian.org/css/debian.css".to_owned(),
                "https://www.debian.org/css/other.css".to_owned(),
            ]
        );
    }

    #[test]
    fn cascades_imported_rules_before_importing_sheet() {
        let html = r#"<!doctype html><html><head><style>
            @import url("base.css");
            p { color: #0000ff; }
        </style></head><body><p>Hello</p></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let env = MediaEnv::default();
        let hints = collect_doc_import_hints(&mut dom, "https://example.test/page.html", &env);
        assert_eq!(hints, vec!["https://example.test/base.css".to_owned()]);

        let base_css = "p { color: #ff0000; background-color: #00ff00; }";
        insert_imported_stylesheet(
            &mut dom,
            "https://example.test/base.css".to_owned(),
            base_css.to_owned(),
        );
        let styles = compute_styles_with_media(&dom, &env);
        let p_slot = find_slot_by_tag(&dom, "p");
        let p_style = styles.get(&p_slot).expect("p style");
        // Importing sheet wins equal-specificity `color`.
        assert_eq!(
            p_style.color,
            Some(Color {
                r: 0,
                g: 0,
                b: 255,
                a: 255
            })
        );
        // Non-conflicting imported declaration still applies.
        assert_eq!(
            p_style.background,
            Some(Color {
                r: 0,
                g: 255,
                b: 0,
                a: 255
            })
        );
    }

    #[test]
    fn cascades_nested_imports_a_b_c_in_order() {
        let html = r#"<!doctype html><html><head><style>
            @import url("b.css");
            p { color: #0000ff; }
        </style></head><body><p>Nested</p></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let env = MediaEnv::default();
        let _ = collect_doc_import_hints(&mut dom, "https://example.test/index.html", &env);

        let b_css = r#"
            @import url("sub/c.css");
            p { color: #00ff00; margin-top: 10px; }
        "#;
        let nested =
            collect_nested_import_hints(&mut dom, b_css, "https://example.test/b.css", 1, &env);
        assert_eq!(nested, vec!["https://example.test/sub/c.css".to_owned()]);

        let c_css = "p { color: #ff0000; margin-top: 4px; margin-bottom: 8px; }";
        insert_imported_stylesheet(
            &mut dom,
            "https://example.test/b.css".to_owned(),
            b_css.to_owned(),
        );
        insert_imported_stylesheet(
            &mut dom,
            "https://example.test/sub/c.css".to_owned(),
            c_css.to_owned(),
        );

        let styles = compute_styles_with_media(&dom, &env);
        let p_slot = find_slot_by_tag(&dom, "p");
        let p_style = styles.get(&p_slot).expect("p style");
        // Order: C -> B -> A(inline).
        assert_eq!(
            p_style.color,
            Some(Color {
                r: 0,
                g: 0,
                b: 255,
                a: 255
            })
        );
        assert_eq!(p_style.margin.top, 10.0);
        assert_eq!(p_style.margin.bottom, 8.0);
    }

    #[test]
    fn terminates_cleanly_on_import_cycles_and_enforces_max_depth() {
        let html = r#"<!doctype html><html><head><style>
            @import url("a.css");
        </style></head><body><p>Cycle</p></body></html>"#;
        let mut dom = parse_html_chunked(html);
        let env = MediaEnv::default();
        let initial = collect_doc_import_hints(&mut dom, "https://example.test/index.html", &env);
        assert_eq!(initial, vec!["https://example.test/a.css".to_owned()]);

        let a_css = r#"@import url("b.css"); p { color: #112233; }"#;
        let b_css = r#"@import url("a.css"); p { margin-bottom: 12px; }"#;
        let from_a =
            collect_nested_import_hints(&mut dom, a_css, "https://example.test/a.css", 1, &env);
        assert_eq!(from_a, vec!["https://example.test/b.css".to_owned()]);
        let from_b =
            collect_nested_import_hints(&mut dom, b_css, "https://example.test/b.css", 2, &env);
        assert!(from_b.is_empty());

        // Max depth guard rejects requests past MAX_IMPORT_DEPTH.
        let deep = collect_nested_import_hints(
            &mut dom,
            r#"@import url("too-deep.css");"#,
            "https://example.test/deep.css",
            MAX_IMPORT_DEPTH,
            &env,
        );
        assert!(deep.is_empty());

        insert_imported_stylesheet(
            &mut dom,
            "https://example.test/a.css".to_owned(),
            a_css.to_owned(),
        );
        insert_imported_stylesheet(
            &mut dom,
            "https://example.test/b.css".to_owned(),
            b_css.to_owned(),
        );
        let styles = compute_styles_with_media(&dom, &env);
        let p_slot = find_slot_by_tag(&dom, "p");
        let p_style = styles.get(&p_slot).expect("p style");
        assert_eq!(
            p_style.color,
            Some(Color {
                r: 0x11,
                g: 0x22,
                b: 0x33,
                a: 255
            })
        );
        assert_eq!(p_style.margin.bottom, 12.0);
    }
}
