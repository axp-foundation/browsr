//! Look of scroll bars: `scrollbar-width`, `scrollbar-color`, and `::-webkit-scrollbar`.

use std::sync::Arc;

use crate::dom::SlabDom;

use super::at_rules::MediaEnv;
use super::cascade::{important_sort_key, normal_sort_key};
use super::color::parse_color_with_current;
use super::flex_grid::split_top_level_whitespace;
use super::intern::ElementAtomCache;
use super::intern_match::selector_matches_slot_indexed;
use super::pseudo_props::PseudoElementKind;
use super::rule_index::{CompiledRuleSet, get_or_compile_ruleset};
use super::style_map::StyleMap;
use super::types::{Color, ComputedStyle, Declaration, StyleRule};

/// Look of the scroll bars of one element.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ScrollBarStyle {
    /// Whether the element requests a thin scrollbar width.
    pub is_thin: bool,
    /// Color of the thumb that the page asks for.
    pub thumb: Option<Color>,
    /// Color of the scrollbar track that the page asks for.
    pub track: Option<Color>,
}

/// Rules of one document that change its scroll bars.
pub struct ScrollBarStyles<'a> {
    dom: &'a SlabDom,
    styles: &'a StyleMap,
    rules: Arc<CompiledRuleSet>,
    /// Rules for `::-webkit-scrollbar` and for `::-webkit-scrollbar-thumb`.
    bars: Vec<usize>,
    thumbs: Vec<usize>,
}

fn asked<'s>(style: Option<&'s ComputedStyle>, name: &str) -> Option<&'s str> {
    let value = style?.computed_colors.as_deref()?.get(name)?;
    Some(value.as_str()).filter(|value| *value != "auto")
}

/// Return whether `value` is a length of zero.
fn is_zero(value: &str) -> bool {
    let number = value
        .trim()
        .trim_end_matches(|ch: char| ch.is_ascii_alphabetic());
    number.parse::<f32>() == Ok(0.0)
}

impl<'a> ScrollBarStyles<'a> {
    /// Collect the rules for a document in a viewport of `size`.
    pub fn new(dom: &'a SlabDom, styles: &'a StyleMap, size: (f32, f32)) -> Self {
        let env = MediaEnv {
            viewport_width: size.0,
            viewport_height: size.1,
            ..MediaEnv::default()
        };
        let rules = get_or_compile_ruleset(dom, &env, &[]);
        let of = |kind| {
            let is_wanted = |rule: &StyleRule| rule.selector.pseudo_element == Some(kind);
            let found = rules.rules.iter().enumerate();
            found
                .filter(|(_, rule)| is_wanted(rule))
                .map(|(index, _)| index)
                .collect()
        };
        Self {
            dom,
            styles,
            bars: of(PseudoElementKind::ScrollBar),
            thumbs: of(PseudoElementKind::ScrollBarThumb),
            rules,
        }
    }

    /// Return the look of the bars of `slot`. `None` hides them.
    pub fn of(&self, slot: u32) -> Option<ScrollBarStyle> {
        let style = self.styles.get(&slot);
        let width = asked(style, "scrollbar-width");
        if width == Some("none") {
            return None;
        }
        let colors = asked(style, "scrollbar-color");
        if width.is_some() || colors.is_some() {
            let current = style.and_then(|style| style.color);
            let mut colors = split_top_level_whitespace(colors.unwrap_or_default())
                .into_iter()
                .map(|color| parse_color_with_current(color, current));
            return Some(ScrollBarStyle {
                is_thin: width == Some("thin"),
                thumb: colors.next().flatten(),
                track: colors.next().flatten(),
            });
        }
        let is_hidden = self.last(&self.bars, slot, &["display"]).as_deref() == Some("none")
            || ["width", "height"].iter().any(|side| {
                self.last(&self.bars, slot, &[side])
                    .is_some_and(|value| is_zero(&value))
            });
        if is_hidden {
            return None;
        }
        let thumb = self
            .last(&self.thumbs, slot, &["background-color", "background"])
            .and_then(|value| parse_color_with_current(&value, None))
            .filter(|color| color.a > 0);
        Some(ScrollBarStyle {
            thumb,
            ..ScrollBarStyle::default()
        })
    }

    /// Return the look of the bars of the page, which the root element or the body decides.
    pub fn of_page(&self) -> Option<ScrollBarStyle> {
        let slot = |tag: &str| {
            let is_tag = |t: &str| t.eq_ignore_ascii_case(tag);
            self.dom
                .iter_slots()
                .find(|node| node.tag().is_some_and(is_tag))
                .map(|node| node.slot_index)
        };
        let Some(html) = slot("html") else {
            return Some(ScrollBarStyle::default());
        };
        let own = self.of(html)?;
        if own != ScrollBarStyle::default() || self.bars.is_empty() && self.thumbs.is_empty() {
            return Some(own);
        }
        slot("body").map_or(Some(own), |body| self.of(body))
    }

    /// Return the value that wins for the first of `names` in the rules at `indices`.
    fn last(&self, indices: &[usize], slot: u32, names: &[&str]) -> Option<String> {
        if indices.is_empty() {
            return None;
        }
        let state = self.dom.interaction_state();
        let mut atoms = ElementAtomCache::default();
        let mut found: Option<(_, String)> = None;
        for &index in indices {
            let (Some(rule), Some(selector)) = (
                self.rules.rules.get(index),
                self.rules.rule_set.compiled.get(index),
            ) else {
                continue;
            };
            let interner = &self.rules.rule_set.interner;
            if !selector_matches_slot_indexed(
                self.dom, slot, selector, interner, &mut atoms, &state, None,
            ) {
                continue;
            }
            let is_wanted = |decl: &&Declaration| {
                !decl.has_var
                    && names
                        .iter()
                        .any(|name| decl.property.eq_ignore_ascii_case(name))
            };
            for (at, decl) in rule
                .declarations
                .iter()
                .enumerate()
                .filter(|(_, d)| is_wanted(d))
            {
                let key = if decl.important {
                    (None, Some(important_sort_key(rule, usize::MAX)), at)
                } else {
                    (Some(normal_sort_key(rule, usize::MAX)), None, at)
                };
                let rank = |key: &(Option<_>, Option<_>, usize)| (key.1.is_some(), *key);
                if found
                    .as_ref()
                    .is_none_or(|(old, _)| rank(old) <= rank(&key))
                {
                    found = Some((key, decl.value.trim().to_ascii_lowercase()));
                }
            }
        }
        found.map(|(_, value)| value)
    }
}

/// Return whether `value` is `auto` or the colors of the thumb and the track.
pub(super) fn is_valid_scrollbar_color(value: &str) -> bool {
    let colors = split_top_level_whitespace(value);
    let is_color = |color: &&str| super::validate_property_value("caret-color", color);
    value == "auto" || colors.len() == 2 && !colors.contains(&"auto") && colors.iter().all(is_color)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compute_styles;
    use crate::dom::parse_html_chunked;

    fn look(css: &str) -> Option<ScrollBarStyle> {
        let dom = parse_html_chunked(&format!("<style>{css}</style><div id=a class=b></div>"));
        let styles = compute_styles(&dom);
        let slot = dom
            .iter_slots()
            .find(|node| node.attr("id") == Some("a"))
            .map(|node| node.slot_index)
            .expect("a");
        ScrollBarStyles::new(&dom, &styles, (800.0, 600.0)).of(slot)
    }

    const fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color { r, g, b, a: 255 }
    }

    #[test]
    fn a_page_hides_its_scroll_bars() {
        assert_eq!(look(""), Some(ScrollBarStyle::default()));
        assert_eq!(look("#a{scrollbar-width:none}"), None);
        for rule in [
            "display:none",
            "width:0",
            "width:0px;height:0px",
            "height:0 !important",
        ] {
            assert_eq!(
                look(&format!(".b::-webkit-scrollbar{{{rule}}}")),
                None,
                "{rule}"
            );
        }
        assert!(look(".c::-webkit-scrollbar{display:none}").is_some());
        // The rule with the higher weight wins, and the standard property wins over both.
        let css = "#a::-webkit-scrollbar{width:8px} ::-webkit-scrollbar{width:0}";
        assert!(look(css).is_some());
        assert!(look("#a{scrollbar-width:thin}::-webkit-scrollbar{width:0}").is_some());
    }

    #[test]
    fn the_colors_come_from_the_parent_and_the_width_does_not() {
        let look = |css: &str| look(&format!("html{{{css}}}"));
        let style = look("scrollbar-color:red blue;scrollbar-width:none").expect("bars");
        assert_eq!(style.thumb, Some(rgb(255, 0, 0)));
        assert!(!style.is_thin);
        let css = "scrollbar-color:red blue}#a{scrollbar-color:initial";
        assert_eq!(look(css), Some(ScrollBarStyle::default()));
    }

    #[test]
    fn only_valid_values_count() {
        let is_valid = crate::validate_property_value;
        for value in ["auto", "red blue", "currentcolor rgb(1 2 3 / 50%)"] {
            assert!(is_valid("scrollbar-color", value), "{value}");
        }
        for value in ["red", "red blue green", "auto auto", "red 3px"] {
            assert!(!is_valid("scrollbar-color", value), "{value}");
        }
        assert!(is_valid("scrollbar-width", "thin"));
        assert!(!is_valid("scrollbar-width", "3px"));
        assert!(is_valid("scrollbar-gutter", "stable both-edges"));
    }

    #[test]
    fn a_page_chooses_the_colors() {
        let style = look("#a{scrollbar-color:rgb(1, 2, 3) red}").expect("bars");
        assert_eq!(style.thumb, Some(rgb(1, 2, 3)));
        assert_eq!(style.track, Some(rgb(255, 0, 0)));
        let style = look("::-webkit-scrollbar-thumb{background:#010203}").expect("bars");
        assert_eq!(style.thumb, Some(rgb(1, 2, 3)));
    }
}
