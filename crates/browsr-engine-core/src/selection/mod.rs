//! Text that the user or a script selected in a document.

mod caret;
mod empty_lines;
mod model;
mod motion;
mod runs;
mod selectable;
mod units;

pub(crate) use caret::{Caret, caret_at, caret_rect, run_font};
pub(crate) use model::{
    PageSelection, SelectedText, SlabDomSelectionExt, TextPoint, shown_children,
};
pub(crate) use motion::{CaretPage, Motion};
pub(crate) use runs::{box_highlights, is_over_text, selected_rects, text_point_at};
pub(crate) use selectable::is_selectable;
pub(crate) use units::{Unit, unit_around, whole_node, word_range};
