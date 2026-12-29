//! CSS Display Level 3 multi-keyword parsing, canonical serialization, and blockification.

use super::presentation::Float;
use super::types::Position;

/// Canonicalize a CSS Display 3 `display` value into its computed serialization.
///
/// Returns `None` when `raw` is not a valid CSS Display 3 keyword combination.
#[must_use]
pub fn normalize_display_value(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parts: Vec<&str> = trimmed.split_ascii_whitespace().collect();
    if parts.len() == 1 {
        return normalize_single_display(parts[0]);
    }
    if parts.len() > 3 {
        return None;
    }
    normalize_multi_display(&parts)
}

fn normalize_single_display(tok: &str) -> Option<&'static str> {
    let lower = tok.to_ascii_lowercase();
    match lower.as_str() {
        "none" => Some("none"),
        "contents" => Some("contents"),
        "block" | "flow" => Some("block"),
        "inline" => Some("inline"),
        "run-in" => Some("run-in"),
        "flow-root" => Some("flow-root"),
        "flex" => Some("flex"),
        "grid" => Some("grid"),
        "ruby" => Some("ruby"),
        "table" => Some("table"),
        "inline-block" => Some("inline-block"),
        "inline-flex" => Some("inline-flex"),
        "inline-grid" => Some("inline-grid"),
        "inline-table" => Some("inline-table"),
        "list-item" => Some("list-item"),
        "table-row-group" => Some("table-row-group"),
        "table-header-group" => Some("table-header-group"),
        "table-footer-group" => Some("table-footer-group"),
        "table-row" => Some("table-row"),
        "table-cell" => Some("table-cell"),
        "table-column-group" => Some("table-column-group"),
        "table-column" => Some("table-column"),
        "table-caption" => Some("table-caption"),
        "ruby-base" => Some("ruby-base"),
        "ruby-text" => Some("ruby-text"),
        "ruby-base-container" => Some("ruby-base-container"),
        "ruby-text-container" => Some("ruby-text-container"),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outer {
    Block,
    Inline,
    RunIn,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Inner {
    Flow,
    FlowRoot,
    Flex,
    Grid,
    Table,
    Ruby,
}

fn normalize_multi_display(parts: &[&str]) -> Option<&'static str> {
    let mut outer: Option<Outer> = None;
    let mut inner: Option<Inner> = None;
    let mut list_item = false;

    for raw in parts {
        let lower = raw.to_ascii_lowercase();
        match lower.as_str() {
            "block" => set_once(&mut outer, Outer::Block)?,
            "inline" => set_once(&mut outer, Outer::Inline)?,
            "run-in" => set_once(&mut outer, Outer::RunIn)?,
            "flow" => set_once(&mut inner, Inner::Flow)?,
            "flow-root" => set_once(&mut inner, Inner::FlowRoot)?,
            "flex" => set_once(&mut inner, Inner::Flex)?,
            "grid" => set_once(&mut inner, Inner::Grid)?,
            "table" => set_once(&mut inner, Inner::Table)?,
            "ruby" => set_once(&mut inner, Inner::Ruby)?,
            "list-item" if !list_item => list_item = true,
            _ => return None,
        }
    }

    if list_item {
        let inner = inner.unwrap_or(Inner::Flow);
        if !matches!(inner, Inner::Flow | Inner::FlowRoot) {
            return None;
        }
        return Some(match (outer.unwrap_or(Outer::Block), inner) {
            (Outer::Block, Inner::Flow) => "list-item",
            (Outer::Block, Inner::FlowRoot) => "flow-root list-item",
            (Outer::Inline, Inner::Flow) => "inline list-item",
            (Outer::Inline, Inner::FlowRoot) => "inline flow-root list-item",
            (Outer::RunIn, Inner::Flow) => "run-in list-item",
            (Outer::RunIn, Inner::FlowRoot) => "run-in flow-root list-item",
            _ => return None,
        });
    }

    let outer = outer?;
    let inner = inner?;
    Some(match (outer, inner) {
        (Outer::Block, Inner::Flow) => "block",
        (Outer::Block, Inner::FlowRoot) => "flow-root",
        (Outer::Block, Inner::Flex) => "flex",
        (Outer::Block, Inner::Grid) => "grid",
        (Outer::Block, Inner::Table) => "table",
        (Outer::Block, Inner::Ruby) => "block ruby",
        (Outer::Inline, Inner::Flow) => "inline",
        (Outer::Inline, Inner::FlowRoot) => "inline-block",
        (Outer::Inline, Inner::Flex) => "inline-flex",
        (Outer::Inline, Inner::Grid) => "inline-grid",
        (Outer::Inline, Inner::Table) => "inline-table",
        (Outer::Inline, Inner::Ruby) => "ruby",
        (Outer::RunIn, Inner::Flow) => "run-in",
        (Outer::RunIn, Inner::FlowRoot) => "run-in flow-root",
        (Outer::RunIn, Inner::Flex) => "run-in flex",
        (Outer::RunIn, Inner::Grid) => "run-in grid",
        (Outer::RunIn, Inner::Table) => "run-in table",
        (Outer::RunIn, Inner::Ruby) => "run-in ruby",
    })
}

fn set_once<T>(slot: &mut Option<T>, val: T) -> Option<()> {
    if slot.replace(val).is_some() {
        None
    } else {
        Some(())
    }
}

/// Apply CSS 2.1 §9.7 / Display 3 blockification for out-of-flow or floated boxes.
#[allow(dead_code)]
#[must_use]
pub fn blockify_display_str(display: &str, position: Position, float: Float) -> &'static str {
    let norm = normalize_display_value(display).unwrap_or("block");
    let force_block =
        matches!(position, Position::Absolute | Position::Fixed) || !matches!(float, Float::None);
    if !force_block {
        return norm;
    }
    blockify_display_value(norm)
}

/// Blockify a normalized CSS `display` value per CSS Display Level 3 §2.7.
#[must_use]
pub(super) fn blockify_display_value(norm: &str) -> &'static str {
    match norm {
        "inline"
        | "inline-block"
        | "table-row-group"
        | "table-column"
        | "table-column-group"
        | "table-header-group"
        | "table-footer-group"
        | "table-row"
        | "table-cell"
        | "table-caption"
        | "ruby-base"
        | "ruby-text"
        | "ruby-base-container"
        | "ruby-text-container" => "block",
        "inline-table" => "table",
        "inline-flex" => "flex",
        "inline-grid" => "grid",
        "inline list-item" => "list-item",
        "inline flow-root list-item" => "flow-root list-item",
        "ruby" => "block ruby",
        other => normalize_single_display(other).unwrap_or("block"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_display3_multi_keywords() {
        assert_eq!(normalize_display_value("flow"), Some("block"));
        assert_eq!(normalize_display_value("block flow"), Some("block"));
        assert_eq!(normalize_display_value("flow block"), Some("block"));
        assert_eq!(normalize_display_value("inline flow"), Some("inline"));
        assert_eq!(
            normalize_display_value("inline flow-root"),
            Some("inline-block")
        );
        assert_eq!(
            normalize_display_value("flow-root inline"),
            Some("inline-block")
        );
        assert_eq!(normalize_display_value("inline flex"), Some("inline-flex"));
        assert_eq!(normalize_display_value("grid inline"), Some("inline-grid"));
        assert_eq!(
            normalize_display_value("table inline"),
            Some("inline-table")
        );
        assert_eq!(normalize_display_value("inline ruby"), Some("ruby"));
        assert_eq!(normalize_display_value("block ruby"), Some("block ruby"));
        assert_eq!(
            normalize_display_value("block list-item"),
            Some("list-item")
        );
        assert_eq!(
            normalize_display_value("list-item flow-root"),
            Some("flow-root list-item")
        );
        assert_eq!(
            normalize_display_value("list-item inline flow-root"),
            Some("inline flow-root list-item")
        );
        assert_eq!(
            normalize_display_value("run-in flow-root list-item"),
            Some("run-in flow-root list-item")
        );
        assert_eq!(normalize_display_value("block inline"), None);
        assert_eq!(normalize_display_value("flex list-item"), None);
    }

    #[test]
    fn blockifies_positioned_and_floated_boxes() {
        assert_eq!(
            blockify_display_str("inline-table", Position::Absolute, Float::None),
            "table"
        );
        assert_eq!(
            blockify_display_str("inline-flex", Position::Fixed, Float::None),
            "flex"
        );
        assert_eq!(
            blockify_display_str("inline-grid", Position::Static, Float::Left),
            "grid"
        );
        assert_eq!(
            blockify_display_str("inline-block", Position::Static, Float::Right),
            "block"
        );
        assert_eq!(
            blockify_display_str("contents", Position::Absolute, Float::None),
            "contents"
        );
    }
}
