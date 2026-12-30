//! Process-wide bounded cache of discovered OS fallback fonts.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

use skrifa::FontRef;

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
    mapped: HashMap<PathBuf, browsr_ipc::ReadOnlyFileMap>,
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
            if let Ok(map) = browsr_ipc::ReadOnlyFileMap::open(&entry.path, MAX_FALLBACK_FILE_BYTES)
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

    fn resolve_family_for_char(
        &mut self,
        ch: char,
        family_list: Option<&str>,
        weight: u16,
        italic: bool,
    ) -> Option<String> {
        let candidates: Vec<(PathBuf, String)> = self
            .index
            .fallback_chain(family_list, weight, italic, ch)
            .into_iter()
            .take(MAX_FALLBACK_PROBES_PER_CHAR)
            .map(|entry| (entry.path.clone(), entry.family.clone()))
            .collect();
        for (path, family) in candidates {
            let Some((bytes, font_id)) = self.load_font_bytes(&path) else {
                continue;
            };
            if let Ok(font) = FontRef::from_index(&bytes, 0)
                && crate::opentype_cache::prepared_font_meta(&font, font_id)
                    .map_char(&font, ch)
                    .to_u32()
                    != 0
            {
                return Some(family);
            }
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

/// Resolve cached OS fallback font family name covering `ch`, if any installed font does.
///
/// Passes `family_list` as a preference hint to [`SystemFontFallback::fallback_chain`].
pub(crate) fn resolve_system_fallback_family_for_char(
    ch: char,
    family_list: Option<&str>,
    weight: u16,
    italic: bool,
) -> Option<String> {
    if ch.is_ascii_control() || ch.is_ascii_whitespace() {
        return None;
    }
    let Ok(mut guard) = SYSTEM_FALLBACK_CACHE.lock() else {
        return None;
    };
    guard.resolve_family_for_char(ch, family_list, weight, italic)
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
