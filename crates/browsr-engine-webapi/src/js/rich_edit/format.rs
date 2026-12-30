//! Bold text, links, colors, and other styles of single letters.

use crate::dom::{NodeKind, SlabDom};

use super::delete::{byte_at, insert_at, set_text};
use super::insert::split_up_to;
use super::tree::{
    Editor, Point, child_toward, children, has_tag, is_block, is_space, place, text, text_len,
};

const MAX_NESTED_FORMATS: usize = 64;

/// Elements that `removeFormat` removes.
const FORMAT_TAGS: &[&str] = &[
    "acronym", "b", "bdo", "big", "cite", "code", "dfn", "em", "font", "i", "ins", "kbd", "mark",
    "nobr", "q", "s", "samp", "small", "span", "strike", "strong", "sub", "sup", "tt", "u", "var",
];

/// Style of single letters that a command turns on and off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Bold text.
    Bold,
    /// Italic text.
    Italic,
    /// Underlined text.
    Underline,
    /// Strikethrough text.
    Strike,
    /// Subscript text.
    Subscript,
    /// Superscript text.
    Superscript,
}

impl Format {
    /// Return the elements for the format. New ones get the first tag.
    const fn tags(self) -> &'static [&'static str] {
        match self {
            Self::Bold => &["b", "strong"],
            Self::Italic => &["i", "em"],
            Self::Underline => &["u", "ins"],
            Self::Strike => &["strike", "s", "del"],
            Self::Subscript => &["sub"],
            Self::Superscript => &["sup"],
        }
    }

    pub(super) const fn input_type(self) -> &'static str {
        match self {
            Self::Bold => "formatBold",
            Self::Italic => "formatItalic",
            Self::Underline => "formatUnderline",
            Self::Strike => "formatStrikeThrough",
            Self::Subscript => "formatSubscript",
            Self::Superscript => "formatSuperscript",
        }
    }

    /// Return whether a CSS declaration gives the format.
    fn is_declared(self, name: &str, value: &str) -> bool {
        let has = |word: &str| {
            value
                .split_whitespace()
                .any(|v| v.eq_ignore_ascii_case(word))
        };
        let is = |wanted: &str| name.eq_ignore_ascii_case(wanted);
        let is_line = is("text-decoration") || is("text-decoration-line");
        match self {
            Self::Bold => {
                is("font-weight")
                    && (has("bold") || value.trim().parse().is_ok_and(|w: f32| w >= 600.0))
            }
            Self::Italic => is("font-style") && (has("italic") || has("oblique")),
            Self::Underline => is_line && has("underline"),
            Self::Strike => is_line && has("line-through"),
            Self::Subscript => is("vertical-align") && has("sub"),
            Self::Superscript => is("vertical-align") && has("super"),
        }
    }
}

/// What a command does with the selected letters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Style {
    /// Toggle an inline format flag.
    Toggle(Format),
    /// Link to an address.
    Link(String),
    /// Remove wrapping link elements.
    Unlink,
    /// Attribute of a `<font>` element with its value.
    Font(&'static str, String),
    /// CSS property with its value.
    Css(&'static str, String),
    /// Remove inline formatting.
    Clear,
}

fn declarations(style: &str) -> impl Iterator<Item = (&str, &str)> {
    crate::css::split_declarations(style).filter_map(|part| part.split_once(':'))
}

/// Return whether the element `slot` itself gives `format`.
fn gives(dom: &SlabDom, slot: u32, format: Format) -> bool {
    has_tag(dom, slot, format.tags())
        || dom
            .get(slot)
            .and_then(|node| node.attr("style"))
            .is_some_and(|style| {
                declarations(style).any(|(name, value)| format.is_declared(name.trim(), value))
            })
}

/// Put the children of `slot` in its place.
fn unwrap(dom: &mut SlabDom, slot: u32, removed: &mut Vec<u32>) -> Option<()> {
    let (parent, index) = place(dom, slot)?;
    for (shift, child) in children(dom, slot).to_vec().into_iter().enumerate() {
        insert_at(dom, parent, index + shift, child);
    }
    dom.detach(slot);
    removed.push(slot);
    Some(())
}

pub(super) fn set_attribute(dom: &mut SlabDom, slot: u32, name: &str, value: Option<&str>) {
    let old = dom.get(slot).and_then(|node| node.attr(name));
    if old == value {
        return;
    }
    if let Some(node) = dom.get_mut(slot) {
        node.attrs
            .retain(|(known, _)| !known.eq_ignore_ascii_case(name));
        if let Some(value) = value {
            node.attrs.push((name.to_owned(), value.to_owned()));
        }
    }
}

/// Set one CSS property in the `style` attribute of `slot`. `None` removes it.
pub(super) fn set_css(dom: &mut SlabDom, slot: u32, property: &str, value: Option<&str>) {
    let old = dom
        .get(slot)
        .and_then(|node| node.attr("style"))
        .unwrap_or_default();
    let kept = declarations(old).filter(|(name, _)| !name.trim().eq_ignore_ascii_case(property));
    let mut style: Vec<String> = kept
        .map(|(name, value)| format!("{}: {};", name.trim(), value.trim()))
        .collect();
    if let Some(value) = value {
        style.push(format!("{property}: {value};"));
    }
    let style = style.join(" ");
    set_attribute(
        dom,
        slot,
        "style",
        (!style.is_empty()).then_some(style.as_str()),
    );
}

/// Make the text at `point` two nodes. Return the point between them.
fn split_text(dom: &mut SlabDom, point: Point) -> Option<Point> {
    let Some(value) = text(dom, point.slot) else {
        return Some(point);
    };
    let byte = byte_at(value, point.offset);
    if byte == 0 || byte == value.len() {
        return Some(point);
    }
    let (head, tail) = (value[..byte].to_owned(), value[byte..].to_owned());
    let (parent, index) = place(dom, point.slot)?;
    set_text(dom, point.slot, head);
    let rest = dom.alloc_slot(NodeKind::Text(tail), Vec::new());
    insert_at(dom, parent, index + 1, rest);
    Some(Point {
        slot: rest,
        offset: 0,
    })
}

impl Editor {
    /// Return the text nodes between two points. The first and the last can be there in part.
    pub(super) fn texts_between(self, dom: &SlabDom, start: Point, end: Point) -> Vec<u32> {
        let mut found = Vec::new();
        let mut stack = vec![(self.host, 0)];
        let mut is_inside = false;
        while let Some((slot, index)) = stack.pop() {
            let here = Point {
                slot,
                offset: index,
            };
            is_inside |= here == start;
            if here == end {
                break;
            }
            let Some(&child) = children(dom, slot).get(index) else {
                continue;
            };
            stack.push((slot, index + 1));
            if text(dom, child).is_none() {
                stack.push((child, 0));
                continue;
            }
            let length = text_len(dom, child);
            is_inside |= child == start.slot;
            let is_start_edge = child == start.slot && start.offset == length;
            let is_end_edge = child == end.slot && end.offset == 0;
            if is_inside && !is_start_edge && !is_end_edge && length > 0 {
                found.push(child);
            }
            if child == end.slot {
                break;
            }
        }
        // White space between blocks is not a letter.
        found.retain(|&slot| {
            self.keeps_spaces
                || text(dom, slot).is_some_and(|text| !text.chars().all(is_space))
                || dom
                    .get(slot)
                    .is_some_and(|node| !is_block(dom, node.parent))
        });
        found
    }

    /// Return whether the text at `slot` has `format`.
    pub(super) fn has_format(self, dom: &SlabDom, slot: u32, format: Format) -> bool {
        super::tree::ancestors(dom, slot)
            .take_while(|&cur| cur != self.host)
            .any(|cur| gives(dom, cur, format))
    }

    /// Give the letters between two points a style. Return their new places.
    pub(super) fn set_style(
        self,
        dom: &mut SlabDom,
        (start, end): (Point, Point),
        style: &Style,
        turn_on: Option<bool>,
        removed: &mut Vec<u32>,
    ) -> Option<(Point, Point)> {
        let (start, end) = self.widen_to_link(dom, (start, end), style);
        // The end comes first, because it keeps the place of the start.
        let mut end = end;
        if text(dom, end.slot).is_some() {
            split_text(dom, end)?;
        }
        let new_start = split_text(dom, start)?;
        if new_start != start && end.slot == start.slot {
            end = Point {
                slot: new_start.slot,
                offset: end.offset.saturating_sub(start.offset),
            };
        }
        let texts = self.texts_between(dom, new_start, end);
        let (first, last) = (*texts.first()?, *texts.last()?);
        match style {
            Style::Toggle(format) => {
                let is_on = texts
                    .iter()
                    .all(|&slot| self.has_format(dom, slot, *format));
                if turn_on.unwrap_or(!is_on) {
                    let mut rest = texts;
                    rest.retain(|&slot| !self.has_format(dom, slot, *format));
                    self.wrap(dom, &rest, true, format.tags()[0], &[]);
                } else {
                    self.clear_format(dom, &texts, *format, removed)?;
                }
            }
            Style::Link(address) => {
                self.remove_around(dom, &texts, &["a"], removed)?;
                self.wrap(dom, &texts, true, "a", &[("href", address)]);
            }
            Style::Unlink => self.remove_around(dom, &texts, &["a"], removed)?,
            Style::Font(attribute, value) => {
                self.wrap(dom, &texts, false, "font", &[(attribute, value)]);
            }
            Style::Css(property, value) => {
                let css = format!("{property}: {value};");
                self.wrap(dom, &texts, false, "span", &[("style", &css)]);
            }
            Style::Clear => self.remove_around(dom, &texts, FORMAT_TAGS, removed)?,
        }
        let start = Point {
            slot: first,
            offset: 0,
        };
        let end = Point {
            slot: last,
            offset: text_len(dom, last),
        };
        Some((start, end))
    }

    /// Return the whole link for a command that removes the link around the caret.
    fn widen_to_link(
        self,
        dom: &SlabDom,
        (start, end): (Point, Point),
        style: &Style,
    ) -> (Point, Point) {
        if start != end || *style != Style::Unlink {
            return (start, end);
        }
        let link = super::tree::ancestors(dom, start.slot)
            .take_while(|&slot| slot != self.host)
            .find(|&slot| has_tag(dom, slot, &["a"]));
        link.map_or((start, end), |slot| {
            let offset = children(dom, slot).len();
            (Point { slot, offset: 0 }, Point { slot, offset })
        })
    }

    /// Return an inline element of which all children are in `nodes`.
    fn full_parent(self, dom: &SlabDom, nodes: &[u32]) -> Option<u32> {
        nodes.iter().find_map(|&slot| {
            let parent = dom.get(slot)?.parent;
            let is_full = parent != self.host
                && !is_block(dom, parent)
                && children(dom, parent)
                    .iter()
                    .all(|child| nodes.contains(child));
            is_full.then_some(parent)
        })
    }

    /// Put new elements around `nodes`. With `lifts`, one element holds as much as it can.
    fn wrap(
        self,
        dom: &mut SlabDom,
        nodes: &[u32],
        lifts: bool,
        tag: &str,
        attributes: &[(&str, &str)],
    ) {
        let mut nodes = nodes.to_vec();
        // An inline element that is selected with all its children goes into the new one.
        while let Some(parent) = self.full_parent(dom, &nodes).filter(|_| lifts) {
            let first = nodes
                .iter()
                .position(|&slot| children(dom, parent).contains(&slot));
            nodes.retain(|slot| !children(dom, parent).contains(slot));
            nodes.insert(first.unwrap_or(0).min(nodes.len()), parent);
        }
        let mut current: Option<(u32, u32)> = None;
        for slot in nodes {
            let previous = dom.get(slot).map(|node| node.prev_sibling);
            if let Some((wrapper, last)) = current
                && previous == Some(wrapper)
                && lifts
            {
                debug_assert_ne!(last, slot);
                dom.append_child(wrapper, slot);
                current = Some((wrapper, slot));
                continue;
            }
            let Some((parent, index)) = place(dom, slot) else {
                continue;
            };
            let kind = NodeKind::Element {
                tag: tag.to_owned(),
            };
            let attributes = attributes
                .iter()
                .map(|&(name, value)| (name.to_owned(), value.to_owned()))
                .collect();
            let wrapper = dom.alloc_slot(kind, attributes);
            insert_at(dom, parent, index, wrapper);
            dom.append_child(wrapper, slot);
            current = Some((wrapper, slot));
        }
    }

    /// Give the element around `node` at `outer` its own copy that holds nothing else.
    fn isolate(self, dom: &mut SlabDom, node: u32, outer: u32) -> Option<u32> {
        let (parent, _) = place(dom, outer)?;
        let (inner, index) = place(dom, node)?;
        let after = Point {
            slot: inner,
            offset: index + 1,
        };
        split_up_to(dom, after, parent)?;
        let (inner, index) = place(dom, node)?;
        let before = Point {
            slot: inner,
            offset: index,
        };
        split_up_to(dom, before, parent)?;
        child_toward(dom, parent, node)
    }

    fn clear_format(
        self,
        dom: &mut SlabDom,
        texts: &[u32],
        format: Format,
        removed: &mut Vec<u32>,
    ) -> Option<()> {
        for &slot in texts {
            for _ in 0..MAX_NESTED_FORMATS {
                let around = super::tree::ancestors(dom, slot)
                    .take_while(|&cur| cur != self.host)
                    .find(|&cur| gives(dom, cur, format));
                let Some(around) = around else {
                    break;
                };
                let alone = self.isolate(dom, slot, around)?;
                if has_tag(dom, alone, format.tags()) {
                    unwrap(dom, alone, removed)?;
                    continue;
                }
                let style = dom.get(alone)?.attr("style")?.to_owned();
                let names: Vec<&str> = declarations(&style)
                    .filter(|(name, value)| format.is_declared(name.trim(), value))
                    .map(|(name, _)| name.trim())
                    .collect();
                for name in names {
                    set_css(dom, alone, name, None);
                }
                if has_tag(dom, alone, &["span"]) && dom.get(alone)?.attrs.is_empty() {
                    unwrap(dom, alone, removed)?;
                }
            }
        }
        Some(())
    }

    fn remove_around(
        self,
        dom: &mut SlabDom,
        texts: &[u32],
        tags: &[&str],
        removed: &mut Vec<u32>,
    ) -> Option<()> {
        for &slot in texts {
            for _ in 0..MAX_NESTED_FORMATS {
                let around = super::tree::ancestors(dom, slot)
                    .take_while(|&cur| cur != self.host)
                    .find(|&cur| has_tag(dom, cur, tags));
                let Some(around) = around else {
                    break;
                };
                let alone = self.isolate(dom, slot, around)?;
                unwrap(dom, alone, removed)?;
            }
        }
        Some(())
    }
}
