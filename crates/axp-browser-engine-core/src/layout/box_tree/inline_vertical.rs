//! Lines of vertical text: they are laid out like horizontal ones and turned afterwards.

use super::fc::Fragment;
use super::inline_fc::LineBox;
use super::inline_metrics::transpose_fragment_for_vertical;
use crate::css::ComputedStyle;

pub(super) fn vertical_line_centers(lines: &[LineBox]) -> (Option<f32>, Option<f32>) {
    let is_line = |l: &&LineBox| l.height > 0.0 || !l.items.is_empty();
    let first = lines.iter().find(is_line).map(|l| l.y + l.height * 0.5);
    let last = lines
        .iter()
        .rev()
        .find(is_line)
        .map(|l| l.y + l.height * 0.5);
    (first, last)
}

pub(super) fn transpose_inline_fragment_vertical(
    frag: &mut Fragment,
    has_definite_inline: bool,
    container_style: &ComputedStyle,
) {
    if frag.inline_runs.is_empty() && frag.children.is_empty() {
        return;
    }
    let (first_c, last_c) = (frag.baseline, frag.last_baseline);
    if !has_definite_inline {
        frag.width = frag.overflow_width;
    }
    transpose_fragment_for_vertical(frag);
    let block_rtl = container_style.writing_mode.is_block_rtl();
    frag.baseline = first_c.map(|c| if block_rtl { frag.width - c } else { c });
    frag.last_baseline = last_c.map(|c| if block_rtl { frag.width - c } else { c });
}
