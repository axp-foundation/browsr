//! Loading progress of a document and the `<iframe>` elements its `load` event waits for.

use crate::dom::SlabDom;

/// How far a document has loaded.
///
/// `document.readyState` reports [`Self::Interactive`] and [`Self::ContentLoaded`] alike.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum DocumentReadiness {
    /// Parser-inserted classic scripts still run.
    Loading,
    /// Deferred and module scripts run. `DOMContentLoaded` has not fired.
    Interactive,
    /// `DOMContentLoaded` fired. The `load` event waits for child frames.
    ContentLoaded,
    /// The `load` event fired, or the document never loads anything.
    #[default]
    Complete,
}

impl DocumentReadiness {
    /// Return the `document.readyState` keyword.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Interactive | Self::ContentLoaded => "interactive",
            Self::Complete => "complete",
        }
    }
}

/// Return whether an `<iframe src>` value makes the browser fetch a document.
fn src_fetches_document(src: &str) -> bool {
    let src = src.trim();
    !src.is_empty()
        && !["data:", "blob:", "about:", "javascript:"]
            .iter()
            .any(|scheme| {
                src.get(..scheme.len())
                    .is_some_and(|p| p.eq_ignore_ascii_case(scheme))
            })
}

impl SlabDom {
    /// Return `(slot, generation)` of every connected `<iframe>` whose document delays `load`.
    ///
    /// `loading="lazy"` frames never delay it.
    pub(crate) fn load_delaying_iframes(&self) -> Vec<(u32, u32)> {
        let mut frames = Vec::new();
        let mut stack = vec![self.document_slot()];
        while let Some(idx) = stack.pop() {
            let Some(slot) = self.get(idx) else {
                continue;
            };
            // The content of a `<template>` is inert.
            if slot
                .tag()
                .is_some_and(|t| t.eq_ignore_ascii_case("template"))
            {
                continue;
            }
            stack.extend(slot.children.iter().rev().copied());
            let delays_load = slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe"))
                && !slot
                    .attr("loading")
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case("lazy"))
                && (slot.attr("srcdoc").is_some()
                    || slot.attr("src").is_some_and(src_fetches_document));
            if delays_load {
                frames.push((slot.slot_index, slot.generation));
            }
        }
        frames
    }

    /// Return whether the document has images or style sheets that delay its `load` event.
    pub(crate) fn has_load_delaying_resources(&self) -> bool {
        let is_fetched = |value: Option<&str>| {
            let url = value.unwrap_or_default().trim();
            let is_inline = url
                .get(..5)
                .is_some_and(|p| p.eq_ignore_ascii_case("data:"));
            !url.is_empty() && !is_inline
        };
        self.iter_slots().any(|node| match node.tag() {
            Some(tag) if tag.eq_ignore_ascii_case("img") => is_fetched(node.attr("src")),
            Some(tag) if tag.eq_ignore_ascii_case("link") => {
                let rel = node.attr("rel").unwrap_or_default();
                let mut kinds = rel.split_ascii_whitespace();
                kinds.any(|kind| kind.eq_ignore_ascii_case("stylesheet"))
                    && is_fetched(node.attr("href"))
            }
            _ => false,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;

    #[test]
    fn only_fetching_connected_eager_iframes_delay_load() {
        let count = |html: &str| parse_html_chunked(html).load_delaying_iframes().len();
        assert_eq!(count("<iframe src='/a.html'></iframe>"), 1);
        assert_eq!(count("<iframe srcdoc=''></iframe>"), 1);
        for html in [
            "<iframe></iframe>",
            "<iframe src=''></iframe>",
            "<iframe src='about:blank'></iframe>",
            "<iframe src='JavaScript:void 0'></iframe>",
            "<iframe src='data:text/html,x'></iframe>",
            "<iframe src='/a.html' loading='lazy'></iframe>",
            "<template><iframe src='/a.html'></iframe></template>",
        ] {
            assert_eq!(count(html), 0, "{html}");
        }
    }
}
