//! CSS Tables Level 3 formatting properties (`table-layout`, `border-collapse`,
//! `border-spacing`, `caption-side`, `empty-cells`).

use std::hash::{Hash, Hasher};

use super::units::{LengthContext, parse_px_length};

/// CSS `table-layout` column sizing algorithm (`auto` or `fixed`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum TableLayoutMode {
    /// Content-driven sizing (`auto`).
    #[default]
    Auto,
    /// First-row and `<col>`-driven sizing (`fixed`).
    Fixed,
}

/// CSS `border-collapse` table border model (`separate` or `collapse`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum BorderCollapse {
    /// Separate borders spaced by `border-spacing`.
    #[default]
    Separate,
    /// Collapsed borders shared between adjacent cells.
    Collapse,
}

/// CSS `caption-side` placement (`top` or `bottom`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum CaptionSide {
    /// Above the table grid (`top`).
    #[default]
    Top,
    /// Below the table grid (`bottom`).
    Bottom,
}

/// CSS `empty-cells` rendering mode (`show` or `hide`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum EmptyCells {
    /// Draw borders and backgrounds on empty cells (`show`).
    #[default]
    Show,
    /// Hide borders and backgrounds on empty cells (`hide`).
    Hide,
}

/// CSS `border-spacing` horizontal and vertical gaps in CSS pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BorderSpacing {
    /// Horizontal gap between adjacent cells (`>= 0.0`).
    pub horizontal: f32,
    /// Vertical gap between adjacent cells (`>= 0.0`).
    pub vertical: f32,
}

impl BorderSpacing {
    /// Parse `<length>{1,2}`, rejecting percentages and negative lengths.
    #[must_use]
    pub fn parse(value: &str, parse_len: &impl Fn(&str) -> Option<f32>) -> Option<Self> {
        let cleaned = if value.contains("/**/") {
            std::borrow::Cow::Owned(value.replace("/**/", " "))
        } else {
            std::borrow::Cow::Borrowed(value)
        };
        let parts: Vec<&str> = cleaned.split_ascii_whitespace().collect();
        let (h, v) = match parts.as_slice() {
            [both] => {
                let px = parse_len(both)?;
                (px, px)
            }
            [hx, vy] => (parse_len(hx)?, parse_len(vy)?),
            _ => return None,
        };
        (h.is_finite() && v.is_finite() && h >= 0.0 && v >= 0.0).then_some(Self {
            horizontal: h,
            vertical: v,
        })
    }

    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        (self.horizontal.to_bits(), self.vertical.to_bits()).hash(h);
    }

    /// Compare using float bit equality.
    #[must_use]
    pub fn eq_bits(&self, other: &Self) -> bool {
        (self.horizontal.to_bits(), self.vertical.to_bits())
            == (other.horizontal.to_bits(), other.vertical.to_bits())
    }

    /// Serialize to CSSOM form (`"hpx"` when equal, otherwise `"hpx vpx"`).
    #[must_use]
    pub fn to_css(self) -> String {
        let h = fmt_num(self.horizontal);
        let v = fmt_num(self.vertical);
        if h == v {
            format!("{h}px")
        } else {
            format!("{h}px {v}px")
        }
    }
}

/// Grouped CSS table formatting properties.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TableStyleProps {
    /// Column sizing algorithm (`auto` or `fixed`).
    pub table_layout: TableLayoutMode,
    /// Border model (`separate` or `collapse`).
    pub border_collapse: BorderCollapse,
    /// Cell spacing for separated borders.
    pub border_spacing: BorderSpacing,
    /// Caption placement (`top` or `bottom`).
    pub caption_side: CaptionSide,
    /// Empty-cell visibility (`show` or `hide`).
    pub empty_cells: EmptyCells,
}

impl TableStyleProps {
    /// Apply a table CSS declaration; return `true` when `property` is recognized.
    pub(super) fn apply_declaration(
        &mut self,
        property: &str,
        v: &str,
        ctx: &LengthContext,
    ) -> bool {
        match property {
            "table-layout" => {
                if let Some(m) = match_kw(
                    v,
                    &[
                        ("auto", TableLayoutMode::Auto),
                        ("fixed", TableLayoutMode::Fixed),
                    ],
                ) {
                    self.table_layout = m;
                }
            }
            "border-collapse" => {
                if let Some(m) = match_kw(
                    v,
                    &[
                        ("separate", BorderCollapse::Separate),
                        ("collapse", BorderCollapse::Collapse),
                    ],
                ) {
                    self.border_collapse = m;
                }
            }
            "border-spacing" => {
                if let Some(sp) = BorderSpacing::parse(v, &|s| parse_px_length(s, ctx)) {
                    self.border_spacing = sp;
                }
            }
            "caption-side" => {
                if let Some(m) = match_kw(
                    v,
                    &[("top", CaptionSide::Top), ("bottom", CaptionSide::Bottom)],
                ) {
                    self.caption_side = m;
                }
            }
            "empty-cells" => {
                if let Some(m) =
                    match_kw(v, &[("show", EmptyCells::Show), ("hide", EmptyCells::Hide)])
                {
                    self.empty_cells = m;
                }
            }
            _ => return false,
        }
        true
    }

    /// Serialize one table CSS property in canonical CSSOM form.
    #[must_use]
    pub fn serialize_property(&self, property: &str) -> Option<String> {
        Some(match property {
            "table-layout" => if self.table_layout == TableLayoutMode::Auto {
                "auto"
            } else {
                "fixed"
            }
            .to_owned(),
            "border-collapse" => if self.border_collapse == BorderCollapse::Separate {
                "separate"
            } else {
                "collapse"
            }
            .to_owned(),
            "border-spacing" => self.border_spacing.to_css(),
            "caption-side" => if self.caption_side == CaptionSide::Top {
                "top"
            } else {
                "bottom"
            }
            .to_owned(),
            "empty-cells" => if self.empty_cells == EmptyCells::Show {
                "show"
            } else {
                "hide"
            }
            .to_owned(),
            _ => return None,
        })
    }

    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        (
            self.table_layout as u8,
            self.border_collapse as u8,
            self.caption_side as u8,
            self.empty_cells as u8,
        )
            .hash(h);
        self.border_spacing.hash_into(h);
    }

    /// Compare using float bit equality for `border_spacing`.
    #[must_use]
    pub fn eq_bits(&self, other: &Self) -> bool {
        (
            self.table_layout,
            self.border_collapse,
            self.caption_side,
            self.empty_cells,
        ) == (
            other.table_layout,
            other.border_collapse,
            other.caption_side,
            other.empty_cells,
        ) && self.border_spacing.eq_bits(&other.border_spacing)
    }
}

fn match_kw<T: Copy>(v: &str, table: &[(&str, T)]) -> Option<T> {
    let t = v.trim();
    table
        .iter()
        .find_map(|&(k, val)| t.eq_ignore_ascii_case(k).then_some(val))
}

fn fmt_num(n: f32) -> String {
    if !n.is_finite() {
        return "0".to_owned();
    }
    let r = (n * 1000.0).round() / 1000.0;
    if (r - r.trunc()).abs() < 1e-6 {
        format!("{}", r as i64)
    } else {
        format!("{r:.3}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_props_parse_and_serialize() {
        let ctx = LengthContext::default();
        let mut t = TableStyleProps::default();
        assert!(t.apply_declaration("table-layout", "fixed", &ctx));
        assert!(t.apply_declaration("border-collapse", "collapse", &ctx));
        assert!(t.apply_declaration("border-spacing", "8px 4px", &ctx));
        assert!(t.apply_declaration("caption-side", "bottom", &ctx));
        assert!(t.apply_declaration("empty-cells", "hide", &ctx));
        assert_eq!(
            t.serialize_property("table-layout").as_deref(),
            Some("fixed")
        );
        assert_eq!(
            t.serialize_property("border-collapse").as_deref(),
            Some("collapse")
        );
        assert_eq!(
            t.serialize_property("border-spacing").as_deref(),
            Some("8px 4px")
        );
        assert_eq!(
            t.serialize_property("caption-side").as_deref(),
            Some("bottom")
        );
        assert_eq!(t.serialize_property("empty-cells").as_deref(), Some("hide"));
        assert!(BorderSpacing::parse("-2px", &|s| parse_px_length(s, &ctx)).is_none());
        assert!(BorderSpacing::parse("10%", &|s| parse_px_length(s, &ctx)).is_none());
        assert!(t.apply_declaration("border-spacing", "20px", &ctx));
        assert_eq!(
            t.serialize_property("border-spacing").as_deref(),
            Some("20px")
        );
        assert!(t.apply_declaration("border-spacing", "23px/**/59px", &ctx));
        assert_eq!(
            t.serialize_property("border-spacing").as_deref(),
            Some("23px 59px")
        );
        assert!(BorderSpacing::parse("20/**/px", &|s| parse_px_length(s, &ctx)).is_none());
    }
}
