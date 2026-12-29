//! Arena-backed layout box tree separate from `SlabDom`.

use std::collections::HashMap;
use std::ops::Range;

use crate::css::{ComputedStyle, Float, Length, Position, StyleMap};

/// Sentinel value indicating no box maps to a DOM slot.
pub(super) const ABSENT_BOX: u32 = u32::MAX;

/// Compact index handle to a [`LayoutBoxNode`] inside a [`BoxTree`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BoxId(pub u32);

impl BoxId {
    /// Return the underlying arena index as `usize`.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Structural classification of a layout box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BoxKind {
    /// Block-level container box.
    Block,
    /// Non-replaced inline box.
    Inline,
    /// Inline-level box establishing a block formatting context (`display: inline-block`).
    InlineBlock,
    /// Leaf text run box.
    Text,
    /// CSS Flexible Box container.
    Flex,
    /// Inline-level CSS Flexible Box container (`display: inline-flex`).
    InlineFlex,
    /// CSS Grid container.
    Grid,
    /// Inline-level CSS Grid container (`display: inline-grid`).
    InlineGrid,
    /// Table wrapper container.
    Table,
    /// Table row group, header group, or footer group.
    TableSection,
    /// Table row box.
    TableRow,
    /// Table cell box.
    TableCell,
    /// Table caption box.
    TableCaption,
    /// Replaced element (`img`, `svg`, `canvas`, `video`, form controls).
    Replaced,
    /// Anonymous block box wrapping inline/text runs adjacent to block siblings.
    AnonymousBlock,
    /// List-item marker box (`::marker`).
    Marker,
    /// Generated pseudo-element box (`::before` or `::after`).
    Pseudo,
}

impl BoxKind {
    /// Return `true` when this box participates as a block-level box inside a BFC.
    #[must_use]
    pub const fn is_block_level(self) -> bool {
        matches!(
            self,
            Self::Block
                | Self::Flex
                | Self::Grid
                | Self::Table
                | Self::TableSection
                | Self::TableRow
                | Self::TableCaption
                | Self::AnonymousBlock
        )
    }

    /// Return `true` when this box participates as an inline-level box inside an IFC.
    #[must_use]
    pub const fn is_inline_level(self) -> bool {
        matches!(
            self,
            Self::Inline
                | Self::InlineBlock
                | Self::InlineFlex
                | Self::InlineGrid
                | Self::Text
                | Self::Replaced
                | Self::Marker
                | Self::Pseudo
        )
    }

    /// Return `true` when this box is an internal table part needing a table wrapper.
    #[must_use]
    pub const fn is_table_part(self) -> bool {
        matches!(
            self,
            Self::TableSection | Self::TableRow | Self::TableCell | Self::TableCaption
        )
    }
}

/// Formatting context established or used by a layout box.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum FormattingContext {
    /// Block formatting context.
    #[default]
    Block,
    /// Inline formatting context.
    Inline,
    /// Flex formatting context.
    Flex,
    /// Grid formatting context.
    Grid,
    /// Table formatting context.
    Table,
    /// Multi-column formatting context.
    Columns,
    /// Replaced element sizing.
    Replaced,
    /// Leaf box with no formatting context (text, empty marker).
    None,
}

/// Pseudo-element origin for generated boxes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PseudoKind {
    /// Generated `::before` box.
    Before,
    /// Generated `::after` box.
    After,
    /// Generated list-item `::marker` box.
    Marker,
}

/// Single node inside [`BoxTree`].
///
/// One DOM node may produce zero, one, or multiple `LayoutBoxNode` entries
/// (for example anonymous wrappers, `::before`/`::after`, or `::marker`).
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutBoxNode {
    /// Source `SlabDom` slot index, or `None` for anonymous boxes.
    pub dom_slot: Option<u32>,
    /// Source `SlabDom` slot generation (`0` for anonymous boxes).
    pub slot_generation: u32,
    /// Box kind.
    pub kind: BoxKind,
    /// Formatting context used to lay out this box's children.
    pub formatting_context: FormattingContext,
    /// Whether this box establishes a new independent Block Formatting Context.
    pub is_bfc: bool,
    /// Out-of-flow positioning scheme (`Absolute` or `Fixed`), if any.
    pub out_of_flow: Option<Position>,
    /// Floating alignment mode.
    pub float: Float,
    /// Pseudo-element kind if this box is `::before`, `::after`, or `::marker`.
    pub pseudo: Option<PseudoKind>,
    /// Text content for `Text`, `Pseudo`, or `Marker` leaf boxes.
    pub text: Option<String>,
    /// Parent box id, or `None` for the root box.
    pub parent: Option<BoxId>,
    /// Contiguous range of child ids in `BoxTree`'s flat child arena.
    pub children: Range<usize>,
}

/// Table row-group ordering role (`<thead>`, `<tbody>`, `<tfoot>`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum TableSectionKind {
    /// Header row group (`<thead>` / `table-header-group`).
    Header,
    /// Body row group (`<tbody>` / `table-row-group`).
    #[default]
    Body,
    /// Footer row group (`<tfoot>` / `table-footer-group`).
    Footer,
}

/// Cell spanning metadata for a `<td>`, `<th>`, or `display: table-cell` box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TableCellMeta {
    /// Number of columns spanned (`>= 1`).
    pub colspan: u32,
    /// Number of rows spanned (`>= 1`).
    pub rowspan: u32,
}

impl Default for TableCellMeta {
    fn default() -> Self {
        Self {
            colspan: 1,
            rowspan: 1,
        }
    }
}

/// Column definition extracted from `<col>` or `<colgroup>` elements inside a table.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableColSpec {
    /// Number of consecutive columns this spec applies to (`>= 1`).
    pub span: u32,
    /// Declared column width (`Length::Auto` when unspecified).
    pub width: Length,
    /// Effective multiplicative CSS `zoom` factor inherited from the table and column group.
    pub zoom: f32,
}

/// Classification of a replaced or form-control element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReplacedKind {
    /// `<img>` image element.
    Img,
    /// `<svg>` vector element.
    Svg,
    /// `<canvas>` bitmap surface.
    Canvas,
    /// `<video>` media element.
    Video,
    /// `<audio>` media element.
    Audio,
    /// `<iframe>` nested browsing context.
    Iframe,
    /// `<embed>` or `<object>` plugin element.
    Embed,
    /// `<input>` form control.
    Input,
    /// `<button>` form control (may contain children).
    Button,
    /// `<select>` dropdown form control.
    Select,
    /// `<textarea>` multi-line text control.
    Textarea,
}

/// Intrinsic and HTML-attribute sizing metadata captured from `SlabDom` for replaced elements.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReplacedMeta {
    /// Element kind.
    pub kind: ReplacedKind,
    /// Explicit HTML `width` attribute in CSS px, if numeric.
    pub attr_width: Option<f32>,
    /// Explicit HTML `height` attribute in CSS px, if numeric.
    pub attr_height: Option<f32>,
    /// Natural intrinsic width in CSS px, if known.
    pub natural_width: Option<f32>,
    /// Natural intrinsic height in CSS px, if known.
    pub natural_height: Option<f32>,
    /// Intrinsic width/height ratio (e.g. from SVG `viewBox` or image dimensions).
    pub natural_ratio: Option<f32>,
    /// Whether `controls` attribute is present (for `<audio>`/`<video>`).
    pub has_controls: bool,
    /// Whether `<input>` is a checkbox or radio button (`13x13` default).
    pub is_check_or_radio: bool,
    /// Whether one line of text stands in the middle of the control.
    pub has_text_line: bool,
    /// HTML `size` / `cols` attribute count, if specified.
    pub text_cols: Option<u32>,
    /// HTML `rows` attribute count, if specified (`<textarea>`).
    pub text_rows: Option<u32>,
}

/// Text of a `<textarea>` as the user edits it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TextAreaText {
    pub(super) text: String,
    /// Whether `wrap=off` keeps each line on one line.
    pub(super) is_unwrapped: bool,
}

/// Minimal HTML-element layout behavior hints kept out of `LayoutBoxNode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum HtmlLayoutHint {
    Center,
    Fieldset,
    Legend,
    Br,
    ClosedDetails,
    Summary,
    /// Editor without content. It is one line high, so that the caret has a place.
    EmptyEditor,
    /// Modal dialog or open popover. Nothing around it holds or clips it.
    TopLayer,
}

/// Arena-allocated layout box tree built from a `SlabDom` and `StyleMap`.
#[derive(Debug, Clone, Default)]
pub struct BoxTree {
    pub(super) boxes: Vec<LayoutBoxNode>,
    pub(super) child_ids: Vec<BoxId>,
    pub(super) root: Option<BoxId>,
    pub(super) by_dom_slot: Vec<u32>,
    pub(super) table_cells: HashMap<u32, TableCellMeta>,
    pub(super) table_cols: HashMap<u32, Vec<TableColSpec>>,
    pub(super) table_sections: HashMap<u32, TableSectionKind>,
    pub(super) replaced_meta: HashMap<u32, ReplacedMeta>,
    pub(super) select_options: HashMap<u32, Vec<String>>,
    pub(super) textarea_text: HashMap<u32, TextAreaText>,
    /// Text on the buttons that are `<input>` elements.
    pub(super) button_labels: HashMap<u32, String>,
    pub(super) pseudo_styles: HashMap<(u32, PseudoKind), ComputedStyle>,
    pub(super) html_hints: HashMap<u32, HtmlLayoutHint>,
    pub(super) quirks_mode: bool,
}

impl BoxTree {
    /// Return the root box id, if the document produced a box.
    #[must_use]
    pub const fn root(&self) -> Option<BoxId> {
        self.root
    }

    /// Return `true` when the source document was parsed in quirks mode.
    #[must_use]
    pub const fn quirks_mode(&self) -> bool {
        self.quirks_mode
    }

    /// Return the total number of boxes in the tree.
    #[must_use]
    pub fn len(&self) -> usize {
        self.boxes.len()
    }

    /// Return `true` when the tree contains no boxes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.boxes.is_empty()
    }

    /// Return a reference to the node for `id`, if valid.
    #[must_use]
    pub fn get(&self, id: BoxId) -> Option<&LayoutBoxNode> {
        self.boxes.get(id.index())
    }

    /// Return a mutable reference to the node for `id`, if valid.
    #[must_use]
    pub(super) fn get_mut(&mut self, id: BoxId) -> Option<&mut LayoutBoxNode> {
        self.boxes.get_mut(id.index())
    }

    /// Return the ordered child [`BoxId`] slice for `id`.
    #[must_use]
    pub fn children(&self, id: BoxId) -> &[BoxId] {
        let Some(node) = self.get(id) else {
            return &[];
        };
        self.child_ids.get(node.children.clone()).unwrap_or(&[])
    }

    /// Return the primary [`BoxId`] generated for `dom_slot`, if any.
    #[must_use]
    pub fn box_for_slot(&self, dom_slot: u32) -> Option<BoxId> {
        let &raw = self.by_dom_slot.get(dom_slot as usize)?;
        (raw != ABSENT_BOX).then_some(BoxId(raw))
    }

    /// Return whether the box is a modal dialog or an open popover.
    pub(super) fn is_on_top(&self, id: BoxId) -> bool {
        self.html_hint(id) == Some(HtmlLayoutHint::TopLayer)
    }

    /// Return the HTML layout hint for `id`, if any.
    #[must_use]
    pub(super) fn html_hint(&self, id: BoxId) -> Option<HtmlLayoutHint> {
        self.html_hints.get(&id.0).copied()
    }

    /// Return cell spanning metadata for `id`, defaulting to `1x1`.
    #[must_use]
    pub fn table_cell_meta(&self, id: BoxId) -> TableCellMeta {
        self.table_cells.get(&id.0).copied().unwrap_or_default()
    }

    /// Return `<col>` / `<colgroup>` specifications collected for table box `id`.
    #[must_use]
    pub fn table_cols(&self, id: BoxId) -> &[TableColSpec] {
        self.table_cols.get(&id.0).map_or(&[], Vec::as_slice)
    }

    /// Return the row-group ordering role for table section box `id`.
    #[must_use]
    pub fn table_section_kind(&self, id: BoxId) -> TableSectionKind {
        self.table_sections.get(&id.0).copied().unwrap_or_default()
    }

    /// Return intrinsic/attribute sizing metadata for replaced box `id`, if recorded.
    #[must_use]
    pub fn replaced_meta(&self, id: BoxId) -> Option<&ReplacedMeta> {
        self.replaced_meta.get(&id.0)
    }

    /// Return collected `<option>` labels for a `<select>` box `id`, if any.
    #[must_use]
    pub(super) fn select_options(&self, id: BoxId) -> Option<&[String]> {
        self.select_options.get(&id.0).map(Vec::as_slice)
    }

    /// Return the text of the `<textarea>` box `id`, if it has some.
    #[must_use]
    pub(super) fn textarea_text(&self, id: BoxId) -> Option<&TextAreaText> {
        self.textarea_text.get(&id.0)
    }

    /// Return the resolved [`ComputedStyle`] for `node`, checking pseudo-element styles first.
    #[must_use]
    pub(super) fn node_style<'a>(
        &'a self,
        node: &LayoutBoxNode,
        styles: &'a StyleMap,
        default_style: &'a ComputedStyle,
    ) -> &'a ComputedStyle {
        if let Some(pseudo) = node.pseudo
            && let Some(slot) = node.dom_slot
            && let Some(ps) = self.pseudo_styles.get(&(slot, pseudo))
        {
            return ps;
        }
        node.dom_slot
            .and_then(|s| styles.get(&s))
            .unwrap_or(default_style)
    }

    /// Return the resolved [`ComputedStyle`] for `box_id`, checking pseudo-element styles first.
    #[must_use]
    pub(super) fn box_style_of<'a>(
        &'a self,
        box_id: BoxId,
        styles: &'a StyleMap,
        default_style: &'a ComputedStyle,
    ) -> &'a ComputedStyle {
        let Some(node) = self.get(box_id) else {
            return default_style;
        };
        self.node_style(node, styles, default_style)
    }

    /// Iterate over all boxes in arena allocation order.
    pub fn iter(&self) -> impl Iterator<Item = (BoxId, &LayoutBoxNode)> {
        self.boxes.iter().enumerate().filter_map(|(idx, node)| {
            let id = u32::try_from(idx).ok()?;
            Some((BoxId(id), node))
        })
    }

    /// Allocate a new [`LayoutBoxNode`] and return its [`BoxId`].
    pub(super) fn alloc(&mut self, node: LayoutBoxNode) -> Option<BoxId> {
        let raw = u32::try_from(self.boxes.len()).ok()?;
        if raw == ABSENT_BOX {
            return None;
        }
        let id = BoxId(raw);
        if let Some(slot) = node.dom_slot
            && node.pseudo.is_none()
            && let Some(entry) = self.by_dom_slot.get_mut(slot as usize)
            && *entry == ABSENT_BOX
        {
            *entry = raw;
        }
        self.boxes.push(node);
        Some(id)
    }

    /// Attach `children` to `parent`, recording each child's `parent` link.
    pub(super) fn set_children(&mut self, parent: BoxId, children: &[BoxId]) {
        let start = self.child_ids.len();
        self.child_ids.extend_from_slice(children);
        let end = self.child_ids.len();
        for &child in children {
            if let Some(child_node) = self.get_mut(child) {
                child_node.parent = Some(parent);
            }
        }
        if let Some(parent_node) = self.get_mut(parent) {
            parent_node.children = start..end;
        }
    }
}
