//! CSS Grid `grid-auto-flow` and named `grid-template-areas` types and parsers.

use std::hash::{Hash, Hasher};

/// CSS `grid-auto-flow` placement axis and packing density.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct GridAutoFlow {
    /// Axis filled first (`false` = `row`, `true` = `column`).
    pub column: bool,
    /// Whether `dense` packing backfills earlier gaps.
    pub dense: bool,
}

impl GridAutoFlow {
    /// Parse `row | column | dense | [row|column] dense`.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let (mut axis, mut dense) = (None, false);
        for tok in value.split_ascii_whitespace() {
            if tok.eq_ignore_ascii_case("row") && axis.is_none() {
                axis = Some(false);
            } else if tok.eq_ignore_ascii_case("column") && axis.is_none() {
                axis = Some(true);
            } else if tok.eq_ignore_ascii_case("dense") && !dense {
                dense = true;
            } else {
                return None;
            }
        }
        (axis.is_some() || dense).then_some(Self {
            column: axis.unwrap_or(false),
            dense,
        })
    }

    /// Return canonical CSS keyword string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match (self.column, self.dense) {
            (false, false) => "row",
            (true, false) => "column",
            (false, true) => "row dense",
            (true, true) => "column dense",
        }
    }

    /// Hash into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        (self.column, self.dense).hash(h);
    }

    /// Serialize to CSSOM string form.
    #[must_use]
    pub fn to_css(self) -> String {
        self.as_str().to_owned()
    }
}

/// Resolved 1-based CSS Grid area bounds `(row_start, col_start, row_end, col_end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GridAreaBounds {
    /// 1-based start row line.
    pub row_start: u16,
    /// 1-based start column line.
    pub col_start: u16,
    /// 1-based exclusive end row line.
    pub row_end: u16,
    /// 1-based exclusive end column line.
    pub col_end: u16,
}

impl GridAreaBounds {
    /// Return bounds as `(row_start, col_start, row_end, col_end)`.
    #[must_use]
    pub const fn as_tuple(self) -> (u16, u16, u16, u16) {
        (self.row_start, self.col_start, self.row_end, self.col_end)
    }
}

/// Validated named rectangular region inside [`GridTemplateAreas`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NamedGridArea {
    /// Area identifier.
    pub name: String,
    /// 1-based rectangular line bounds.
    pub bounds: GridAreaBounds,
}

/// Parsed CSS `grid-template-areas` definition with rectangle validation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GridTemplateAreas {
    /// Raw cell matrix (`None` represents null `.` cells).
    pub rows: Vec<Vec<Option<String>>>,
    /// Validated rectangular areas in first-appearance order.
    pub areas: Vec<NamedGridArea>,
}

impl GridTemplateAreas {
    /// Parse `none` or quoted row strings, rejecting non-rectangular or uneven rows.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let trimmed = value.trim();
        if trimmed.eq_ignore_ascii_case("none") {
            return Some(Self::default());
        }
        let rows = parse_area_rows(trimmed)?;
        let cols = rows.first()?.len();
        if cols == 0
            || rows.len() >= usize::from(u16::MAX)
            || cols >= usize::from(u16::MAX)
            || rows.iter().any(|r| r.len() != cols)
        {
            return None;
        }
        let mut areas: Vec<NamedGridArea> = Vec::new();
        for (r, row) in rows.iter().enumerate() {
            for (c, cell) in row.iter().enumerate() {
                if let Some(name) = cell.as_deref()
                    && !areas.iter().any(|a| a.name == name)
                {
                    let bounds = scan_area_bounds(&rows, name, r, c)?;
                    areas.push(NamedGridArea {
                        name: name.to_owned(),
                        bounds,
                    });
                }
            }
        }
        Some(Self { rows, areas })
    }

    /// Resolve `grid-area: <area-name>` to `(row_start, col_start, row_end, col_end)`.
    #[must_use]
    pub fn resolve_area(&self, name: &str) -> Option<GridAreaBounds> {
        self.areas.iter().find(|a| a.name == name).map(|a| a.bounds)
    }

    /// Hash into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        (&self.rows, &self.areas).hash(h);
    }

    /// Serialize to canonical CSSOM form (`"none"` when empty).
    #[must_use]
    pub fn to_css(&self) -> String {
        if self.rows.is_empty() {
            return "none".to_owned();
        }
        self.rows
            .iter()
            .map(|r| {
                let c: Vec<&str> = r.iter().map(|x| x.as_deref().unwrap_or(".")).collect();
                format!("\"{}\"", c.join(" "))
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

fn parse_area_rows(src: &str) -> Option<Vec<Vec<Option<String>>>> {
    let (mut rows, mut rest) = (Vec::new(), src.trim());
    while !rest.is_empty() {
        let q = rest.as_bytes().first().copied()?;
        if q != b'"' && q != b'\'' {
            return None;
        }
        let body = &rest[1..];
        let close = body.find(q as char)?;
        let cells = body[..close]
            .split_ascii_whitespace()
            .map(|tok| {
                if tok.bytes().all(|b| b == b'.') {
                    Some(None)
                } else {
                    is_css_ident(tok).then(|| Some(tok.to_owned()))
                }
            })
            .collect::<Option<Vec<_>>>()?;
        if cells.is_empty() {
            return None;
        }
        rows.push(cells);
        rest = body[close + 1..].trim_start();
    }
    (!rows.is_empty()).then_some(rows)
}

fn scan_area_bounds(
    rows: &[Vec<Option<String>>],
    name: &str,
    r0: usize,
    c0: usize,
) -> Option<GridAreaBounds> {
    let (mut r_lo, mut r_hi, mut c_lo, mut c_hi) = (r0, r0, c0, c0);
    for (r, row) in rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            if cell.as_deref() == Some(name) {
                (r_lo, r_hi, c_lo, c_hi) = (r_lo.min(r), r_hi.max(r), c_lo.min(c), c_hi.max(c));
            }
        }
    }
    let ok = rows.get(r_lo..=r_hi)?.iter().all(|row| {
        row.get(c_lo..=c_hi)
            .is_some_and(|s| s.iter().all(|c| c.as_deref() == Some(name)))
    });
    ok.then_some(GridAreaBounds {
        row_start: u16::try_from(r_lo + 1).ok()?,
        col_start: u16::try_from(c_lo + 1).ok()?,
        row_end: u16::try_from(r_hi + 2).ok()?,
        col_end: u16::try_from(c_hi + 2).ok()?,
    })
}

pub(super) fn is_css_ident(tok: &str) -> bool {
    if matches_reserved_custom_ident(tok) {
        return false;
    }
    let mut chars = tok.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let ok = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-' || !c.is_ascii();
    ok(first) && !first.is_ascii_digit() && chars.all(ok)
}

fn matches_reserved_custom_ident(tok: &str) -> bool {
    tok.eq_ignore_ascii_case("initial")
        || tok.eq_ignore_ascii_case("inherit")
        || tok.eq_ignore_ascii_case("unset")
        || tok.eq_ignore_ascii_case("revert")
        || tok.eq_ignore_ascii_case("revert-layer")
        || tok.eq_ignore_ascii_case("default")
}
