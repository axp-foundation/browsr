//! Text that the user or a script selected in a document.

mod caret;
mod empty_lines;
mod model;
mod motion;
mod runs;
mod selectable;
mod units;

pub use caret::{Caret, caret_at, caret_rect, run_font};
pub use model::{PageSelection, SelectedText, SlabDomSelectionExt, TextPoint, shown_children};
pub use motion::{CaretPage, Motion};
pub use runs::{box_highlights, is_over_text, selected_rects, text_point_at};
pub use selectable::is_selectable;
pub use units::{Unit, unit_around, whole_node, word_range};
