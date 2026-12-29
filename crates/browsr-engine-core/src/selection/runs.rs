//! Places of the letters of a document on the page.

use std::cmp::Ordering;
use std::collections::HashMap;

use skrifa::FontRef;
use unicode_segmentation::UnicodeSegmentation;

use crate::css::{ComputedStyle, StyleMap, TextTransform, WhiteSpace};
use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::layout::measure_line_width_with_props;
use crate::layout::{InlineRun, LayoutBox, LayoutTree, Rect, TextLayoutProps};
use crate::shaping_metrics::VariableAxisConfig;
use crate::text_shaping::{TextDirection, detect_base_direction};

use super::caret::is_break;
use super::empty_lines::empty_lines;
use super::model::{SelectedText, TextPoint, utf16_offset};
use super::selectable::is_selectable;

const MAX_ANCESTOR_HOPS: usize = 512;

/// Return the font that shows a run.
pub(crate) type RunFonts<'a, 'f> = &'a dyn Fn(&InlineRun) -> Option<FontRef<'f>>;

/// One run with its place in the text node and on the page.
pub(super) struct PlacedRun<'a> {
    pub(super) run: &'a InlineRun,
    /// Text of the node.
    source: &'a str,
    /// Bytes of the node that the run shows.
    pub(super) start: usize,
    pub(super) end: usize,
    /// Place in the document.
    pub(super) rect: Rect,
    keeps_spaces: bool,
}

/// Step over the character of `source` at `at` that shows as the character `shown`.
///
/// Return where the source character starts and where the next one starts.
fn next_source(source: &str, mut at: usize, shown: char, keeps_spaces: bool) -> (usize, usize) {
    let rest = |at: usize| source.get(at..).unwrap_or_default();
    let is_space = |ch: char| matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{c}');
    if is_space(shown) {
        let skipped = rest(at)
            .find(is_space)
            .filter(|&skipped| rest(at)[..skipped].chars().all(is_hidden))
            .unwrap_or(0);
        at += skipped;
        let mut spaces = rest(at).chars().take_while(|ch| is_space(*ch));
        let len = if keeps_spaces {
            spaces.next().map_or(0, char::len_utf8)
        } else {
            spaces.map(char::len_utf8).sum()
        };
        return (at, at + len);
    }
    let skipped: usize = rest(at)
        .chars()
        .take_while(|&ch| ch != shown && (is_space(ch) || is_hidden(ch)))
        .map(char::len_utf8)
        .sum();
    at += skipped;
    let Some(ch) = rest(at).chars().next() else {
        return (at, at);
    };
    // The page adds these two at the end of a line.
    if ch != shown && matches!(shown, '…' | '-' | '\u{2010}') {
        return (at, at);
    }
    (at, at + ch.len_utf8())
}

/// Return whether a line can leave out `ch`.
fn is_hidden(ch: char) -> bool {
    ch == '\u{ad}' || ch == '\u{200b}' || ch.is_control()
}

impl<'a> PlacedRun<'a> {
    /// Pair each letter of the run with the byte in the node where it starts.
    pub(super) fn letters(&self) -> Vec<(usize, usize)> {
        let mut at = self.start;
        let mut letters = Vec::with_capacity(self.run.text.len() + 1);
        let mut first = '\0';
        for (shown_at, cluster) in self.run.text.grapheme_indices(true) {
            let mut start = None;
            for shown in cluster.chars() {
                let (from, to) = next_source(self.source, at, shown, self.keeps_spaces);
                start.get_or_insert(from);
                // `ß` shows as `SS` in capital letters.
                let is_second = shown == first
                    && !source_matches(self.source, from, shown)
                    && expands(self.source, letters.last().map(|&(_, byte)| byte), shown);
                first = shown;
                if !is_second {
                    at = to;
                }
            }
            letters.push((shown_at, start.unwrap_or(at)));
        }
        letters.push((self.run.text.len(), at));
        letters
    }

    /// Return how many bytes of the run come before the byte `at` of the node.
    fn shown_before(&self, at: usize) -> usize {
        let letters = self.letters();
        let letter = letters.iter().find(|&&(_, byte)| byte >= at);
        letter.map_or(self.run.text.len(), |&(shown_at, _)| shown_at)
    }

    /// Return the line of a caret before the byte `at` of the node.
    pub(super) fn caret_at(&self, at: usize, styles: &StyleMap, fonts: RunFonts) -> Rect {
        let style = styles.get(&self.run.slot_index);
        Rect {
            x: self.x_at(self.shown_before(at), style, fonts),
            width: 0.0,
            ..self.rect
        }
    }

    fn width_to(&self, shown_at: usize, style: Option<&ComputedStyle>, fonts: RunFonts) -> f32 {
        let text = &self.run.text;
        if shown_at == 0 {
            return 0.0;
        }
        if shown_at >= text.len() {
            return self.rect.width;
        }
        let font = fonts(self.run);
        let axes = VariableAxisConfig::from_css(self.run.font_weight, self.run.font_stretch)
            .with_italic(self.run.font_italic);
        let features: Vec<_> = style
            .map(|style| {
                let features = style.font_feature_settings.iter();
                features
                    .map(|feature| (feature.tag, feature.value))
                    .collect()
            })
            .unwrap_or_default();
        let props = TextLayoutProps {
            line_height: style.map(|style| style.line_height).unwrap_or_default(),
            text_transform: TextTransform::None,
            letter_spacing: style.map_or(0.0, |style| style.letter_spacing),
            word_spacing: style.map_or(0.0, |style| style.word_spacing),
            text_indent: 0.0,
            features: &features,
        };
        let measure = |text: &str| {
            measure_line_width_with_props(font.as_ref(), text, self.run.font_size, axes, props)
        };
        let all = measure(text);
        if all <= 0.0 {
            return 0.0;
        }
        (measure(&text[..shown_at]) / all * self.rect.width).clamp(0.0, self.rect.width)
    }

    /// Return the byte of the node whose place is next to `x`.
    pub(super) fn byte_at(&self, x: f32, styles: &StyleMap, fonts: RunFonts) -> usize {
        let style = styles.get(&self.run.slot_index);
        let letters = self.letters();
        let is_rtl = detect_base_direction(&self.run.text) == TextDirection::Rtl;
        // Number of letters whose middle comes before the point.
        let mut low = 0;
        let mut high = letters.len().saturating_sub(1);
        while low < high {
            let middle = (low + high) / 2;
            let left = self.x_at(letters[middle].0, style, fonts);
            let right = self.x_at(letters[middle + 1].0, style, fonts);
            let center = (left + right) * 0.5;
            if (x < center) == is_rtl {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        letters.get(low).map_or(self.end, |&(_, byte)| byte)
    }

    /// Return the horizontal place of `shown_at` in the document.
    fn x_at(&self, shown_at: usize, style: Option<&ComputedStyle>, fonts: RunFonts) -> f32 {
        let width = self.width_to(shown_at, style, fonts);
        if detect_base_direction(&self.run.text) == TextDirection::Rtl {
            self.rect.x + self.rect.width - width
        } else {
            self.rect.x + width
        }
    }
}

fn source_matches(source: &str, at: usize, shown: char) -> bool {
    source.get(at..).and_then(|rest| rest.chars().next()) == Some(shown)
}

/// Return whether the source character at `at` shows as several capital letters with `shown`.
fn expands(source: &str, at: Option<usize>, shown: char) -> bool {
    at.and_then(|at| source.get(at..)?.chars().next())
        .is_some_and(|ch| ch.to_uppercase().len() > 1 && ch.to_uppercase().any(|up| up == shown))
}

/// Place the runs of `layout_box`. `cursors` holds where the next run of each text node starts.
pub(super) fn place_runs<'a>(
    dom: &'a SlabDom,
    layout_box: &'a LayoutBox,
    styles: Option<&StyleMap>,
    cursors: &mut HashMap<u32, usize>,
) -> Vec<PlacedRun<'a>> {
    let runs = layout_box.inline_runs();
    if runs.is_empty() || layout_box.is_pseudo {
        return Vec::new();
    }
    let style = |slot: u32| styles.and_then(|styles| styles.get(&slot));
    // The layout reverses the words of such a line.
    let is_reversed = layout_box.inline_fragments().is_empty()
        && style(layout_box.slot_index).and_then(|style| style.direction)
            == Some(TextDirection::Rtl);
    let mut order: Vec<&InlineRun> = Vec::with_capacity(runs.len());
    for line in runs.chunk_by(|a, b| a.y == b.y) {
        if is_reversed {
            order.extend(line.iter().rev());
        } else {
            order.extend(line);
        }
    }
    let mut placed = Vec::with_capacity(order.len());
    for run in order {
        let Some(NodeKind::Text(source)) = dom.get(run.slot_index).map(|node| &node.kind) else {
            continue;
        };
        let start = cursors.get(&run.slot_index).copied().unwrap_or(0);
        let mut item = PlacedRun {
            run,
            source,
            start,
            end: start,
            rect: Rect {
                x: layout_box.bounds.x + run.x,
                y: layout_box.bounds.y + run.y,
                width: run.width,
                height: run.height,
            },
            keeps_spaces: style(run.slot_index).is_some_and(|style| {
                matches!(
                    style.white_space,
                    WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces
                )
            }),
        };
        let letters = item.letters();
        item.end = letters.last().map_or(start, |&(_, byte)| byte);
        item.start = letters.first().map_or(start, |&(_, byte)| byte);
        cursors.insert(run.slot_index, item.end);
        placed.push(item);
    }
    placed
}

/// Return the parts of `layout_box` behind `selected` text, in document coordinates.
pub(crate) fn box_highlights(
    dom: &SlabDom,
    layout_box: &LayoutBox,
    styles: Option<&StyleMap>,
    selected: &SelectedText,
    fonts: RunFonts,
    cursors: &mut HashMap<u32, usize>,
) -> Vec<Rect> {
    let runs = layout_box.inline_runs();
    if !runs
        .iter()
        .any(|run| selected.part(run.slot_index).is_some())
    {
        return Vec::new();
    }
    place_runs(dom, layout_box, styles, cursors)
        .iter()
        .filter_map(|placed| {
            let range = selected.part(placed.run.slot_index)?;
            let (from, to) = (range.start.max(placed.start), range.end.min(placed.end));
            if from >= to {
                return None;
            }
            let style = styles.and_then(|styles| styles.get(&placed.run.slot_index));
            let x0 = placed.x_at(placed.shown_before(from), style, fonts);
            let x1 = placed.x_at(placed.shown_before(to), style, fonts);
            Some(Rect {
                x: x0.min(x1),
                width: (x1 - x0).abs(),
                ..placed.rect
            })
        })
        .collect()
}

/// Return the parts of the page behind `selected` text, one or more for each line.
pub(crate) fn selected_rects(
    dom: &SlabDom,
    layout: &LayoutTree,
    styles: &StyleMap,
    selected: &SelectedText,
    fonts: RunFonts,
) -> Vec<Rect> {
    let mut cursors = HashMap::new();
    let mut lines: Vec<Rect> = Vec::new();
    for layout_box in layout.boxes() {
        let parts = box_highlights(dom, layout_box, Some(styles), selected, fonts, &mut cursors);
        for part in parts {
            // Words of one line are next to each other.
            if let Some(line) = lines.last_mut()
                && line.y == part.y
                && line.height == part.height
                && (part.x - (line.x + line.width)).abs() < 0.5
            {
                line.width = part.x + part.width - line.x;
            } else {
                lines.push(part);
            }
        }
    }
    lines
}

/// Return the elements around `slot`, from inner to outer, with `slot` first.
pub(super) fn around(dom: &SlabDom, slot: u32) -> impl Iterator<Item = u32> + '_ {
    std::iter::successors(Some(slot), |&cur| {
        let node = dom.get(cur)?;
        if node.parent == NO_NODE {
            node.shadow_host
        } else {
            Some(node.parent)
        }
    })
    .take(MAX_ANCESTOR_HOPS)
}

/// How far text is from a point: steps out of the element, then vertical and horizontal distance.
type Score = (usize, (f32, f32));

/// Return whether the point `(x, y)` of the document is on text of `within` that the user can
/// select.
pub(crate) fn is_over_text(
    dom: &SlabDom,
    layout: &LayoutTree,
    styles: &StyleMap,
    within: u32,
    (x, y): (f32, f32),
) -> bool {
    let boxes = layout.boxes().iter();
    boxes
        .filter(|b| b.visible && !b.is_pseudo)
        .flat_map(|b| b.inline_runs().iter().map(move |run| (b.bounds, run)))
        .any(|(bounds, run)| {
            let rect = Rect {
                x: bounds.x + run.x,
                y: bounds.y + run.y,
                width: run.width,
                height: run.height,
            };
            rect.contains(x, y)
                && around(dom, run.slot_index).any(|slot| slot == within)
                && is_selectable(dom, styles, run.slot_index)
        })
}

/// Return the place in the text next to the point `(x, y)` of the document.
///
/// Text in the element `within` comes first, then text in the elements around it.
pub(crate) fn text_point_at(
    dom: &SlabDom,
    layout: &LayoutTree,
    styles: &StyleMap,
    fonts: RunFonts,
    within: u32,
    (x, y): (f32, f32),
) -> Option<TextPoint> {
    let levels: HashMap<u32, usize> = around(dom, within).zip(0..).collect();
    // Level of each text node. `None` for text that the user cannot select.
    let mut known: HashMap<u32, Option<usize>> = HashMap::new();
    let mut cursors = HashMap::new();
    let mut level_of = |slot: u32| {
        *known.entry(slot).or_insert_with(|| {
            is_selectable(dom, styles, slot)
                .then(|| around(dom, slot).find_map(|slot| levels.get(&slot).copied()))
                .flatten()
        })
    };
    let outside = |at: f32, from: f32, len: f32| (from - at).max(at - from - len).max(0.0);
    let distance = |rect: Rect| {
        (
            outside(y, rect.y, rect.height),
            outside(x, rect.x, rect.width),
        )
    };
    let mut best: Option<(Score, PlacedRun<'_>)> = None;
    for layout_box in layout.boxes().iter().filter(|b| b.visible) {
        for placed in place_runs(dom, layout_box, Some(styles), &mut cursors) {
            let slot = placed.run.slot_index;
            let Some(level) = level_of(slot) else {
                continue;
            };
            let score = (level, distance(placed.rect));
            if best.as_ref().is_none_or(|(least, _)| score < *least) {
                best = Some((score, placed));
            }
        }
    }
    let breaks = dom.iter_slots().map(|node| node.slot_index);
    let breaks = breaks.filter(|&slot| is_break(dom, slot) && level_of(slot).is_some());
    let breaks: Vec<u32> = breaks.collect();
    let empty = empty_lines(dom, layout, styles, fonts, breaks.into_iter())
        .into_iter()
        .filter_map(|line| {
            Some((
                (level_of(line.line_break)?, distance(line.rect)),
                line.point,
            ))
        })
        .min_by(|(a, _), (b, _)| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    if let Some((score, point)) = empty
        && best.as_ref().is_none_or(|(least, _)| score < *least)
    {
        return Some(point);
    }
    let (_, placed) = best?;
    let slot = placed.run.slot_index;
    let byte = placed.byte_at(x, styles, fonts);
    Some(TextPoint {
        slot,
        generation: dom.get(slot)?.generation,
        offset: utf16_offset(placed.source, byte),
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::model::tests::text_point;
    use super::*;
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::fonts::resolve_bundled_web_font;
    use crate::layout::{Viewport, compute_layout};

    pub(crate) struct Page {
        pub(crate) dom: SlabDom,
        pub(crate) styles: StyleMap,
        pub(crate) layout: LayoutTree,
    }

    pub(crate) fn fonts(run: &InlineRun) -> Option<FontRef<'static>> {
        FontRef::new(resolve_bundled_web_font(
            None,
            run.font_weight,
            run.font_italic,
        ))
        .ok()
    }

    pub(crate) fn page(body: &str) -> Page {
        let html = format!("<!doctype html><body style='margin:0;font-size:20px'>{body}</body>");
        let dom = parse_html_chunked(&html);
        let styles = compute_styles(&dom);
        let viewport = Viewport {
            width: 400.0,
            height: 300.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let layout = compute_layout(&dom, &styles, viewport);
        Page {
            dom,
            styles,
            layout,
        }
    }

    impl Page {
        fn rects(&self, from: TextPoint, to: TextPoint) -> Vec<Rect> {
            let text = SelectedText::between(&self.dom, Some(&self.styles), from, to);
            let text = text.expect("text");
            selected_rects(&self.dom, &self.layout, &self.styles, &text, &fonts)
        }

        fn at(&self, x: f32, y: f32) -> TextPoint {
            let body = self.dom.iter_slots().find(|n| n.tag() == Some("body"));
            let body = body.expect("body").slot_index;
            text_point_at(&self.dom, &self.layout, &self.styles, &fonts, body, (x, y))
                .expect("point")
        }
    }

    /// Each place in the text is where its highlight starts, and a click there finds it again.
    fn check_places(page: &Page, id: &str, offsets: &[usize]) {
        for &offset in offsets {
            let from = text_point(&page.dom, id, offset);
            let to = text_point(&page.dom, id, offset + 1);
            let rect = page.rects(from, to)[0];
            assert!(rect.width > 1.0, "offset {offset}: {rect:?}");
            let y = rect.y + rect.height * 0.5;
            assert_eq!(page.at(rect.x + rect.width * 0.2, y), from, "{offset}");
            assert_eq!(page.at(rect.x + rect.width * 0.8, y), to, "{offset}");
        }
    }

    #[test]
    fn a_click_finds_the_letter_under_it() {
        let page = page("<p id=a>  Some\n   plain   text</p>");
        // Offsets 7 to 9 are spaces that show as one with the line break before them.
        check_places(&page, "a", &[2, 3, 4, 5, 10, 13, 18, 21]);
    }

    #[test]
    fn capital_letters_and_preserved_spaces_keep_their_places() {
        let page = page(
            "<p id=a style='text-transform:uppercase'>stra\u{df}e auf</p>\
             <pre id=b>a  b\n  c</pre>",
        );
        check_places(&page, "a", &[0, 3, 5, 7, 9]);
        check_places(&page, "b", &[0, 1, 2, 3, 7]);
    }

    #[test]
    fn a_selection_over_lines_covers_each_line() {
        let page = page("<p id=a style='width:100px'>alpha beta gamma delta</p>");
        let rects = page.rects(
            text_point(&page.dom, "a", 2),
            text_point(&page.dom, "a", 20),
        );
        assert!(rects.len() >= 2, "{rects:?}");
        assert!(rects.windows(2).all(|pair| pair[0].y < pair[1].y));
        assert!(rects[0].x > 0.0 && rects[1].x == 0.0, "{rects:?}");
    }

    #[test]
    fn a_click_beside_the_text_takes_the_nearest_line() {
        let page = page("<p id=a>first</p><p id=b>second</p><p style='user-select:none'>no</p>");
        let line = page.rects(text_point(&page.dom, "b", 0), text_point(&page.dom, "b", 6))[0];
        let middle = line.y + line.height * 0.5;
        assert_eq!(page.at(390.0, middle), text_point(&page.dom, "b", 6));
        assert_eq!(page.at(0.0, 299.0), text_point(&page.dom, "b", 0));
        assert_eq!(page.at(0.0, 0.0), text_point(&page.dom, "a", 0));
    }
}
