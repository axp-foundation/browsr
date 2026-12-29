//! Document-level fallback font style extraction from `body`/`html`/`:root`.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

use skrifa::FontRef;

use crate::dom::SlabDom;
use crate::font_fallback::SystemFontFallback;
use crate::fonts::FontId;

/// Maximum number of OS fallback font files kept in memory.
const MAX_LOADED_FALLBACK_FILES: usize = 16;
/// Maximum size of a single fallback font file read from disk (24 MiB).
const MAX_FALLBACK_FILE_BYTES: u64 = 24 * 1024 * 1024;
/// Maximum number of candidate fallback files probed per missing codepoint.
const MAX_FALLBACK_PROBES_PER_CHAR: usize = 32;
/// Maximum number of `(char, weight, italic)` entries cached for default fallback lookups.
const MAX_CHAR_CACHE_ENTRIES: usize = 2048;

type CachedFontBytes = (Arc<[u8]>, FontId);

/// Bounded process-wide cache of discovered OS fallback fonts.
#[derive(Debug)]
struct FallbackFontCache {
    index: SystemFontFallback,
    /// Font files that this process mapped before it entered its sandbox.
    #[cfg(unix)]
    mapped: HashMap<PathBuf, axp_browser_ipc::ReadOnlyFileMap>,
    bytes: HashMap<PathBuf, Option<CachedFontBytes>>,
    order: VecDeque<PathBuf>,
    char_cache: HashMap<(char, u16, bool), Option<PathBuf>>,
}

impl FallbackFontCache {
    fn discover() -> Self {
        Self {
            index: SystemFontFallback::discover(),
            #[cfg(unix)]
            mapped: HashMap::new(),
            bytes: HashMap::new(),
            order: VecDeque::new(),
            char_cache: HashMap::new(),
        }
    }

    #[cfg(unix)]
    fn map_all(&mut self) {
        for entry in self.index.entries() {
            if let Ok(map) =
                axp_browser_ipc::ReadOnlyFileMap::open(&entry.path, MAX_FALLBACK_FILE_BYTES)
            {
                self.mapped.insert(entry.path.clone(), map);
            }
        }
    }

    fn read_font_file(&self, path: &PathBuf) -> Option<Vec<u8>> {
        #[cfg(unix)]
        if let Some(map) = self.mapped.get(path) {
            return Some(map.to_vec());
        }
        std::fs::metadata(path)
            .ok()
            .filter(|meta| meta.is_file() && meta.len() <= MAX_FALLBACK_FILE_BYTES)
            .and_then(|_| std::fs::read(path).ok())
    }

    fn load_font_bytes(&mut self, path: &PathBuf) -> Option<(Arc<[u8]>, FontId)> {
        if let Some(cached) = self.bytes.get(path) {
            return cached.clone();
        }
        let loaded = self
            .read_font_file(path)
            .filter(|raw| FontRef::from_index(raw, 0).is_ok())
            .map(|raw| (Arc::<[u8]>::from(raw), FontId::next()));

        while self.order.len() >= MAX_LOADED_FALLBACK_FILES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.bytes.remove(&oldest);
            self.char_cache
                .retain(|_, cached| cached.as_ref() != Some(&oldest));
        }
        self.order.push_back(path.clone());
        self.bytes.insert(path.clone(), loaded.clone());
        loaded
    }

    fn record_char_cache(&mut self, key: (char, u16, bool), path: Option<PathBuf>) {
        if self.char_cache.len() >= MAX_CHAR_CACHE_ENTRIES {
            self.char_cache.clear();
        }
        self.char_cache.insert(key, path);
    }

    fn resolve_for_char(
        &mut self,
        ch: char,
        family_list: Option<&str>,
        weight: u16,
        italic: bool,
    ) -> Option<(Arc<[u8]>, FontId)> {
        let cache_key = family_list.is_none().then_some((ch, weight, italic));
        if let Some(key) = cache_key
            && let Some(cached_path) = self.char_cache.get(&key).cloned()
        {
            return cached_path.and_then(|path| self.load_font_bytes(&path));
        }
        let candidates: Vec<PathBuf> = self
            .index
            .fallback_chain(family_list, weight, italic, ch)
            .into_iter()
            .take(MAX_FALLBACK_PROBES_PER_CHAR)
            .map(|entry| entry.path.clone())
            .collect();
        for path in candidates {
            let Some((bytes, font_id)) = self.load_font_bytes(&path) else {
                continue;
            };
            if let Ok(font) = FontRef::from_index(&bytes, 0)
                && crate::opentype_cache::prepared_font_meta(&font, font_id)
                    .map_char(&font, ch)
                    .to_u32()
                    != 0
            {
                if let Some(key) = cache_key {
                    self.record_char_cache(key, Some(path));
                }
                return Some((bytes, font_id));
            }
        }
        if let Some(key) = cache_key {
            self.record_char_cache(key, None);
        }
        None
    }
}

static SYSTEM_FALLBACK_CACHE: LazyLock<Mutex<FallbackFontCache>> =
    LazyLock::new(|| Mutex::new(FallbackFontCache::discover()));

/// Make the installed fonts of the system available to this process after it enters its sandbox.
///
/// Call this before the sandbox closes. The sandbox denies every file access, so later no font
/// file can open.
#[cfg(unix)]
pub fn preload_system_fonts() {
    if let Ok(mut cache) = SYSTEM_FALLBACK_CACHE.lock() {
        cache.map_all();
    }
}

/// Resolve cached OS fallback font bytes and load-time [`FontId`] covering `ch`.
///
/// Passes `family_list` as a preference hint to [`SystemFontFallback::fallback_chain`].
pub(crate) fn resolve_system_fallback_with_id_for_char(
    ch: char,
    family_list: Option<&str>,
    weight: u16,
    italic: bool,
) -> Option<(Arc<[u8]>, FontId)> {
    if ch.is_ascii_control() || ch.is_ascii_whitespace() {
        return None;
    }
    let Ok(mut guard) = SYSTEM_FALLBACK_CACHE.lock() else {
        return None;
    };
    guard.resolve_for_char(ch, family_list, weight, italic)
}

/// Resolve cached OS fallback font bytes that cover `ch`, if any installed font does.
///
/// Passes `family_list` as a preference hint to [`SystemFontFallback::fallback_chain`].
#[allow(dead_code)]
pub(crate) fn resolve_system_fallback_for_char(
    ch: char,
    family_list: Option<&str>,
    weight: u16,
    italic: bool,
) -> Option<Arc<[u8]>> {
    resolve_system_fallback_with_id_for_char(ch, family_list, weight, italic)
        .map(|(bytes, _)| bytes)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DocumentFontStyle {
    pub(super) family: Option<String>,
    pub(super) weight: u16,
    pub(super) italic: bool,
}

#[derive(Debug, Default)]
struct PartialFontStyle {
    family: Option<String>,
    weight: Option<u16>,
    italic: Option<bool>,
}

impl PartialFontStyle {
    fn fill_from(&mut self, fallback: Self) {
        if self.family.is_none() {
            self.family = fallback.family;
        }
        if self.weight.is_none() {
            self.weight = fallback.weight;
        }
        if self.italic.is_none() {
            self.italic = fallback.italic;
        }
    }
}

pub(super) fn primary_document_font_style(dom: &SlabDom) -> DocumentFontStyle {
    let mut style = element_inline_font_style(dom, "body");
    style.fill_from(stylesheet_font_style(dom, "body"));
    style.fill_from(element_inline_font_style(dom, "html"));
    style.fill_from(stylesheet_font_style(dom, "html"));
    style.fill_from(stylesheet_font_style(dom, ":root"));
    DocumentFontStyle {
        family: style.family,
        weight: style.weight.unwrap_or(400),
        italic: style.italic.unwrap_or(false),
    }
}

fn element_inline_font_style(dom: &SlabDom, tag: &str) -> PartialFontStyle {
    let mut out = PartialFontStyle::default();
    if let Some(decls) = dom
        .iter_slots()
        .find(|slot| slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)))
        .and_then(|slot| slot.attr("style"))
    {
        extract_font_decls(decls, &mut out);
    }
    out
}

fn stylesheet_font_style(dom: &SlabDom, target_selector: &str) -> PartialFontStyle {
    let mut out = PartialFontStyle::default();
    for slot in dom.iter_slots() {
        if !slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("style")) {
            continue;
        }
        let css = dom.text_content(slot.slot_index);
        extract_rule_font_style(&css, target_selector, &mut out);
    }
    out
}

fn extract_rule_font_style(css: &str, target_selector: &str, out: &mut PartialFontStyle) {
    let mut rest = css;
    while let Some((prelude, after_open)) = rest.split_once('{') {
        let Some((body, after_close)) = after_open.split_once('}') else {
            break;
        };
        rest = after_close;
        let matches_target = prelude
            .split(',')
            .any(|sel| sel.trim().eq_ignore_ascii_case(target_selector));
        if matches_target {
            extract_font_decls(body, out);
        }
    }
}

fn extract_font_decls(decls: &str, out: &mut PartialFontStyle) {
    for decl in crate::css::split_declarations(decls) {
        let Some((prop, raw_val)) = decl.split_once(':') else {
            continue;
        };
        let prop = prop.trim();
        if prop.eq_ignore_ascii_case("font-family") {
            if let Some(family) = parse_primary_font_family(raw_val) {
                out.family = Some(family);
            }
        } else if prop.eq_ignore_ascii_case("font-weight") {
            if let Some(weight) = parse_font_weight(raw_val) {
                out.weight = Some(weight);
            }
        } else if prop.eq_ignore_ascii_case("font-style")
            && let Some(italic) = parse_font_style(raw_val)
        {
            out.italic = Some(italic);
        }
    }
}

fn parse_primary_font_family(raw_val: &str) -> Option<String> {
    let without_important = strip_css_important(raw_val.trim());
    let first = without_important.split(',').next()?.trim();
    let unquoted = first
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| first.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(first)
        .trim();
    (!unquoted.is_empty()).then(|| unquoted.to_owned())
}

fn parse_font_weight(raw_val: &str) -> Option<u16> {
    let value = strip_css_important(raw_val.trim()).trim();
    if value.eq_ignore_ascii_case("bold") || value.eq_ignore_ascii_case("bolder") {
        return Some(700);
    }
    if value.eq_ignore_ascii_case("normal") {
        return Some(400);
    }
    if value.eq_ignore_ascii_case("lighter") {
        return Some(300);
    }
    value
        .parse::<u16>()
        .ok()
        .filter(|weight| (100..=900).contains(weight))
}

fn parse_font_style(raw_val: &str) -> Option<bool> {
    let value = strip_css_important(raw_val.trim())
        .split_ascii_whitespace()
        .next()?;
    if value.eq_ignore_ascii_case("italic") || value.eq_ignore_ascii_case("oblique") {
        return Some(true);
    }
    if value.eq_ignore_ascii_case("normal") {
        return Some(false);
    }
    None
}

fn strip_css_important(value: &str) -> &str {
    let trimmed = value.trim_end();
    if let Some(idx) = trimmed.len().checked_sub(9)
        && trimmed
            .get(idx..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case("important"))
        && let Some(before) = trimmed
            .get(..idx)
            .and_then(|head| head.trim_end().strip_suffix('!'))
    {
        return before.trim_end();
    }
    trimmed
}

#[cfg(target_os = "linux")]
pub(super) fn find_font_in_slab<'a>(
    slab: &'a axp_browser_ipc::SharedFontSlab,
    family_list: &str,
    weight: u16,
    italic: bool,
) -> Option<&'a [u8]> {
    use crate::fonts::web_font_slab_candidates;
    let normalized_weight = if weight >= 600 { 700 } else { 400 };
    for raw_candidate in family_list.split(',') {
        let trimmed = raw_candidate.trim();
        let candidate = trimmed
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| {
                trimmed
                    .strip_prefix('\'')
                    .and_then(|s| s.strip_suffix('\''))
            })
            .unwrap_or(trimmed)
            .trim();
        if candidate.is_empty() {
            continue;
        }
        let mapped_candidates = web_font_slab_candidates(candidate);
        if !mapped_candidates.is_empty() {
            for mapped in mapped_candidates {
                if let Some(bytes) = slab
                    .find_font(mapped, weight, italic)
                    .or_else(|| slab.find_font(mapped, normalized_weight, italic))
                    .or_else(|| {
                        italic
                            .then(|| slab.find_font(mapped, normalized_weight, false))
                            .flatten()
                    })
                {
                    return Some(bytes);
                }
            }
            continue;
        }
        if let Some(bytes) = slab.find_font(candidate, weight, italic) {
            return Some(bytes);
        }
    }
    None
}
