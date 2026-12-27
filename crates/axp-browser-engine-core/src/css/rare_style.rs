//! Copy-on-write rare CSS longhand storage behind `Option<Arc<RareStyle>>`.
//!
//! Elements that only use core layout/paint properties keep `rare: None` and pay
//! zero heap allocation, zero atomic ops, and zero copy/drop overhead during cascade.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use super::color::parse_color_with_current;
use super::longhands::{LONGHAND_PROPERTIES, LonghandDef, LonghandKind, lookup_longhand};
use super::types::{Color, Length};
use super::units::{LengthContext, parse_length_percentage};

/// Sparse, sorted table of overridden rare longhand property values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RareStyle {
    entries: Vec<(u16, Arc<str>)>,
    has_non_inherited: bool,
}

impl RareStyle {
    /// Return the stored value for longhand table index `idx`, if overridden.
    #[must_use]
    pub fn get_by_index(&self, idx: u16) -> Option<&str> {
        let pos = self.entries.binary_search_by_key(&idx, |(k, _)| *k).ok()?;
        self.entries.get(pos).map(|(_, v)| v.as_ref())
    }

    /// Return the stored shared `Arc<str>` for longhand table index `idx`, if overridden.
    #[must_use]
    pub(super) fn get_arc_by_index(&self, idx: u16) -> Option<&Arc<str>> {
        let pos = self.entries.binary_search_by_key(&idx, |(k, _)| *k).ok()?;
        self.entries.get(pos).map(|(_, v)| v)
    }

    /// Return the stored value for kebab-case longhand `name`, if overridden.
    #[allow(dead_code)]
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        let (idx, _) = lookup_longhand(name)?;
        self.get_by_index(u16::try_from(idx).ok()?)
    }

    /// Return `true` when this store contains zero overrides.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn set_entry(&mut self, idx: u16, value: Arc<str>, inherited: bool) {
        match self.entries.binary_search_by_key(&idx, |(k, _)| *k) {
            Ok(pos) => {
                if let Some((_, slot)) = self.entries.get_mut(pos) {
                    *slot = value;
                }
            }
            Err(pos) => {
                self.entries.insert(pos, (idx, value));
                if !inherited {
                    self.has_non_inherited = true;
                }
            }
        }
    }

    fn remove_entry(&mut self, idx: u16) -> bool {
        let Ok(pos) = self.entries.binary_search_by_key(&idx, |(k, _)| *k) else {
            return false;
        };
        let _ = self.entries.remove(pos);
        if self.has_non_inherited {
            self.has_non_inherited = self.entries.iter().any(|(k, _)| {
                LONGHAND_PROPERTIES
                    .get(*k as usize)
                    .is_some_and(|d| !d.inherited)
            });
        }
        true
    }
}

/// Share or filter a parent's [`RareStyle`] for a child element.
///
/// - When `parent` is `None`: returns `None` immediately (zero work).
/// - When `parent` holds only inherited overrides: returns `Arc::clone` (O(1), zero alloc).
/// - When `parent` also holds non-inherited overrides: clones only inherited entries.
#[must_use]
pub(super) fn inherit_rare_from_parent(parent: &Option<Arc<RareStyle>>) -> Option<Arc<RareStyle>> {
    let Some(parent_arc) = parent else {
        return None;
    };
    if !parent_arc.has_non_inherited {
        return Some(Arc::clone(parent_arc));
    }
    let inherited: Vec<(u16, Arc<str>)> = parent_arc
        .entries
        .iter()
        .filter(|(k, _)| {
            LONGHAND_PROPERTIES
                .get(*k as usize)
                .is_some_and(|def| def.inherited)
        })
        .map(|(k, v)| (*k, Arc::clone(v)))
        .collect();
    if inherited.is_empty() {
        None
    } else {
        Some(Arc::new(RareStyle {
            entries: inherited,
            has_non_inherited: false,
        }))
    }
}

/// Copy-on-write setter for a rare longhand property by index.
pub(super) fn set_rare_by_index(
    rare: &mut Option<Arc<RareStyle>>,
    idx: u16,
    value: Arc<str>,
    def: &LonghandDef,
) {
    if value.as_ref() == def.initial {
        remove_rare_by_index(rare, idx);
        return;
    }
    let arc = rare.get_or_insert_with(|| Arc::new(RareStyle::default()));
    if arc.get_by_index(idx) == Some(value.as_ref()) {
        return;
    }
    Arc::make_mut(arc).set_entry(idx, value, def.inherited);
}

/// Copy-on-write setter for a rare longhand property by pre-resolved index,
/// reusing the caller's `Arc<str>` when no normalization rewriting is needed.
#[allow(dead_code)]
pub(super) fn set_rare_from_arc(
    rare: &mut Option<Arc<RareStyle>>,
    idx: u16,
    raw: &Arc<str>,
    current_color: Option<Color>,
) {
    let Some(def) = LONGHAND_PROPERTIES.get(idx as usize) else {
        return;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    if trimmed == def.initial {
        remove_rare_by_index(rare, idx);
        return;
    }
    if trimmed.len() == raw.len()
        && matches!(
            def.kind,
            LonghandKind::Keyword | LonghandKind::Transform | LonghandKind::Raw
        )
    {
        set_rare_by_index(rare, idx, Arc::clone(raw), def);
        return;
    }
    if let Some(normalized) = normalize_rare_value(def, trimmed, current_color) {
        set_rare_by_index(rare, idx, normalized, def);
    }
}

/// Copy-on-write setter for a rare longhand property by pre-resolved index.
pub(super) fn set_rare_by_id(
    rare: &mut Option<Arc<RareStyle>>,
    idx: u16,
    raw_value: &str,
    current_color: Option<Color>,
) {
    let Some(def) = LONGHAND_PROPERTIES.get(idx as usize) else {
        return;
    };
    let trimmed = raw_value.trim();
    if trimmed.is_empty() {
        return;
    }
    if trimmed == def.initial {
        remove_rare_by_index(rare, idx);
        return;
    }
    if let Some(normalized) = normalize_rare_value(def, trimmed, current_color) {
        set_rare_by_index(rare, idx, normalized, def);
    }
}

/// Copy-on-write setter for a rare longhand property by kebab-case name.
pub(super) fn set_rare_value(
    rare: &mut Option<Arc<RareStyle>>,
    name: &str,
    raw_value: &str,
    current_color: Option<Color>,
) -> bool {
    let Some((idx, def)) = lookup_longhand(name) else {
        return false;
    };
    let Ok(idx_u16) = u16::try_from(idx) else {
        return false;
    };
    let trimmed = raw_value.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed == def.initial {
        remove_rare_by_index(rare, idx_u16);
        return true;
    }
    let Some(normalized) = normalize_rare_value(def, trimmed, current_color) else {
        return false;
    };
    set_rare_by_index(rare, idx_u16, normalized, def);
    true
}

/// Remove a rare longhand override, dropping the `Arc` when it becomes empty.
pub(super) fn remove_rare_by_index(rare: &mut Option<Arc<RareStyle>>, idx: u16) {
    let should_clear = match rare {
        Some(arc) if arc.get_by_index(idx).is_some() => {
            let inner = Arc::make_mut(arc);
            let _ = inner.remove_entry(idx);
            inner.is_empty()
        }
        _ => false,
    };
    if should_clear {
        *rare = None;
    }
}

/// Normalize a raw CSS value according to a [`LonghandDef`].
#[must_use]
pub(super) fn normalize_rare_value(
    def: &LonghandDef,
    raw: &str,
    current_color: Option<Color>,
) -> Option<Arc<str>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let out = match def.kind {
        LonghandKind::Color => {
            if trimmed.eq_ignore_ascii_case("auto") {
                "auto".to_owned()
            } else if trimmed.eq_ignore_ascii_case("currentcolor") {
                format_color(current_color.unwrap_or(BLACK))
            } else if let Some(color) = parse_color_with_current(trimmed, current_color) {
                format_color(color)
            } else {
                trimmed.to_owned()
            }
        }
        LonghandKind::Length | LonghandKind::LengthOrAuto | LonghandKind::LengthOrNone => {
            normalize_length_value(trimmed)
        }
        LonghandKind::Number => {
            if let Ok(n) = trimmed.parse::<f32>()
                && n.is_finite()
            {
                format_num(n)
            } else {
                trimmed.to_owned()
            }
        }
        LonghandKind::Keyword | LonghandKind::Transform | LonghandKind::Raw => trimmed.to_owned(),
    };
    Some(Arc::from(out))
}

fn normalize_length_value(trimmed: &str) -> String {
    if matches!(
        trimmed,
        "auto" | "none" | "normal" | "medium" | "thin" | "thick"
    ) {
        return match trimmed {
            "thin" => "1px".to_owned(),
            "medium" => "3px".to_owned(),
            "thick" => "5px".to_owned(),
            other => other.to_owned(),
        };
    }
    match parse_length_percentage(trimmed, &LengthContext::default()).unwrap_or(Length::Auto) {
        Length::Px(px) => format_px(px),
        Length::Percent(pct) => format!("{}%", format_num(pct)),
        Length::Vw(v) => format!("{}vw", format_num(v)),
        Length::Vh(v) => format!("{}vh", format_num(v)),
        Length::Vmin(v) => format!("{}vmin", format_num(v)),
        Length::Vmax(v) => format!("{}vmax", format_num(v)),
        Length::Calc { px, pct } => format!("calc({}% + {}px)", format_num(pct), format_num(px)),
        Length::Math(id) => super::calc_expr::format_calc(id),
        Length::MinContent => "min-content".to_owned(),
        Length::MaxContent => "max-content".to_owned(),
        Length::FitContent(None) => "fit-content".to_owned(),
        Length::FitContent(Some(id)) => {
            format!("fit-content({})", super::calc_expr::format_calc(id))
        }
        Length::Auto => trimmed.to_owned(),
    }
}

/// Default CSS black color (`rgb(0, 0, 0)`).
pub(crate) const BLACK: Color = Color {
    r: 0,
    g: 0,
    b: 0,
    a: 255,
};

/// Format a [`Color`] using canonical CSS `rgb(...)` or `rgba(...)` syntax.
#[must_use]
pub fn format_color(c: Color) -> String {
    if c.a == 255 {
        format!("rgb({}, {}, {})", c.r, c.g, c.b)
    } else {
        format!(
            "rgba({}, {}, {}, {})",
            c.r,
            c.g,
            c.b,
            format_num(f32::from(c.a) / 255.0)
        )
    }
}

/// Format a CSS pixel value (`<n>px`).
#[must_use]
pub fn format_px(n: f32) -> String {
    format!("{}px", format_num(n))
}

/// Format a finite floating-point number with up to 3 decimal places.
#[must_use]
pub fn format_num(n: f32) -> String {
    if !n.is_finite() {
        return "0".to_owned();
    }
    let rounded = (n * 1000.0).round() / 1000.0;
    if (rounded - rounded.trunc()).abs() < 1e-6 {
        format!("{}", rounded as i64)
    } else {
        format!("{rounded:.3}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

pub(super) fn hash_rare<H: Hasher>(rare: Option<&RareStyle>, h: &mut H) {
    match rare {
        None => 0u8.hash(h),
        Some(r) => {
            1u8.hash(h);
            r.entries.len().hash(h);
            for (k, v) in &r.entries {
                k.hash(h);
                v.as_ref().hash(h);
            }
        }
    }
}

pub(super) fn rare_eq_bits(a: Option<&Arc<RareStyle>>, b: Option<&Arc<RareStyle>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => Arc::ptr_eq(x, y) || x.entries == y.entries,
        _ => false,
    }
}
