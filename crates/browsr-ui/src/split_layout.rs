//! Canonical window-independent split-pane layout tree shared across UI, host, and shell.

use serde::{Deserialize, Serialize};

use crate::layout_types::PixelRect;

/// Orientation of a split-view divider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitAxis {
    /// First pane on the left, second pane on the right.
    Horizontal,
    /// First pane on top, second pane on the bottom.
    Vertical,
}

/// Recursive binary tree defining split-view tab panes using integer milli-ratios (`100..=900`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SplitNode {
    /// Leaf pane rendering a single tab.
    Leaf {
        /// Tab displayed inside this leaf.
        tab_id: u64,
    },
    /// Internal split node dividing bounds between two subtrees.
    Split {
        /// Split orientation.
        axis: SplitAxis,
        /// Fraction allocated to `first` in milli-units (`100..=900`, representing `0.1..=0.9`).
        ratio_milli: u16,
        /// First child subtree.
        first: Box<SplitNode>,
        /// Second child subtree.
        second: Box<SplitNode>,
    },
}

impl SplitNode {
    /// Minimum split fraction in milli-units (`0.1`).
    pub const MIN_RATIO_MILLI: u16 = 100;
    /// Default split fraction in milli-units (`0.5`).
    pub const DEFAULT_RATIO_MILLI: u16 = 500;
    /// Maximum split fraction in milli-units (`0.9`).
    pub const MAX_RATIO_MILLI: u16 = 900;

    /// Clamp a floating-point split ratio into `100..=900` milli-units.
    #[must_use]
    pub fn clamp_ratio_milli(ratio: f32) -> u16 {
        if !ratio.is_finite() {
            return Self::DEFAULT_RATIO_MILLI;
        }
        let scaled = (ratio * 1000.0).round();
        if !scaled.is_finite() || scaled <= 0.0 {
            return Self::MIN_RATIO_MILLI;
        }
        (scaled as u16).clamp(Self::MIN_RATIO_MILLI, Self::MAX_RATIO_MILLI)
    }

    /// Convert a milli-unit ratio into `0.1..=0.9` float space.
    #[must_use]
    pub fn ratio_f32(ratio_milli: u16) -> f32 {
        f32::from(ratio_milli.clamp(Self::MIN_RATIO_MILLI, Self::MAX_RATIO_MILLI)) / 1000.0
    }

    /// Return `true` when `tab_id` appears in any leaf of this split tree.
    #[must_use]
    pub fn contains_tab(&self, tab_id: u64) -> bool {
        match self {
            Self::Leaf { tab_id: id } => *id == tab_id,
            Self::Split { first, second, .. } => {
                first.contains_tab(tab_id) || second.contains_tab(tab_id)
            }
        }
    }

    /// Return all unique leaf `tab_id`s in deterministic left-to-right / top-to-bottom order.
    #[must_use]
    pub fn leaf_tab_ids(&self) -> Vec<u64> {
        let mut out = Vec::new();
        self.collect_leaf_tab_ids(&mut out);
        out
    }

    fn collect_leaf_tab_ids(&self, out: &mut Vec<u64>) {
        match self {
            Self::Leaf { tab_id } => {
                if !out.contains(tab_id) {
                    out.push(*tab_id);
                }
            }
            Self::Split { first, second, .. } => {
                first.collect_leaf_tab_ids(out);
                second.collect_leaf_tab_ids(out);
            }
        }
    }

    /// Compute the `(tab_id, PixelRect)` list for all leaves strictly clamped inside `bounds`.
    #[must_use]
    pub fn layout_pixel_rects(&self, bounds: PixelRect) -> Vec<(u64, PixelRect)> {
        let mut out = Vec::new();
        self.collect_pixel_rects(bounds, &mut out);
        out
    }

    fn collect_pixel_rects(&self, bounds: PixelRect, out: &mut Vec<(u64, PixelRect)>) {
        if !bounds.is_non_empty() {
            return;
        }
        match self {
            Self::Leaf { tab_id } => out.push((*tab_id, bounds)),
            Self::Split {
                axis,
                ratio_milli,
                first,
                second,
            } => {
                let milli =
                    u32::from((*ratio_milli).clamp(Self::MIN_RATIO_MILLI, Self::MAX_RATIO_MILLI));
                let (rect_a, rect_b) = match axis {
                    SplitAxis::Horizontal => {
                        let w1 = (bounds.width.saturating_mul(milli) / 1000).min(bounds.width);
                        let w2 = bounds.width.saturating_sub(w1);
                        (
                            PixelRect {
                                x: bounds.x,
                                y: bounds.y,
                                width: w1,
                                height: bounds.height,
                            },
                            PixelRect {
                                x: bounds.x.saturating_add(w1),
                                y: bounds.y,
                                width: w2,
                                height: bounds.height,
                            },
                        )
                    }
                    SplitAxis::Vertical => {
                        let h1 = (bounds.height.saturating_mul(milli) / 1000).min(bounds.height);
                        let h2 = bounds.height.saturating_sub(h1);
                        (
                            PixelRect {
                                x: bounds.x,
                                y: bounds.y,
                                width: bounds.width,
                                height: h1,
                            },
                            PixelRect {
                                x: bounds.x,
                                y: bounds.y.saturating_add(h1),
                                width: bounds.width,
                                height: h2,
                            },
                        )
                    }
                };
                first.collect_pixel_rects(rect_a, out);
                second.collect_pixel_rects(rect_b, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_node_layouts_non_overlapping_clamped_rects() {
        let tree = SplitNode::Split {
            axis: SplitAxis::Horizontal,
            ratio_milli: 500,
            first: Box::new(SplitNode::Leaf { tab_id: 1 }),
            second: Box::new(SplitNode::Split {
                axis: SplitAxis::Vertical,
                ratio_milli: 400,
                first: Box::new(SplitNode::Leaf { tab_id: 2 }),
                second: Box::new(SplitNode::Leaf { tab_id: 3 }),
            }),
        };
        let bounds = PixelRect {
            x: 10,
            y: 20,
            width: 1000,
            height: 600,
        };
        let rects = tree.layout_pixel_rects(bounds);
        assert_eq!(rects.len(), 3);
        assert_eq!(rects[0].0, 1);
        assert_eq!(rects[0].1.width, 500);
        assert_eq!(rects[1].0, 2);
        assert_eq!(rects[1].1.height, 240);
        assert_eq!(rects[2].0, 3);
        assert_eq!(rects[2].1.height, 360);
    }

    #[test]
    fn contains_tab_and_leaf_tab_ids_cover_leaf_pair_and_nested() {
        let leaf = SplitNode::Leaf { tab_id: 7 };
        assert!(leaf.contains_tab(7));
        assert!(!leaf.contains_tab(8));
        assert_eq!(leaf.leaf_tab_ids(), vec![7]);

        let pair = SplitNode::Split {
            axis: SplitAxis::Horizontal,
            ratio_milli: 500,
            first: Box::new(SplitNode::Leaf { tab_id: 3 }),
            second: Box::new(SplitNode::Leaf { tab_id: 1 }),
        };
        assert!(pair.contains_tab(3) && pair.contains_tab(1));
        assert!(!pair.contains_tab(2));
        assert_eq!(pair.leaf_tab_ids(), vec![3, 1]);

        let nested = SplitNode::Split {
            axis: SplitAxis::Vertical,
            ratio_milli: 400,
            first: Box::new(pair),
            second: Box::new(SplitNode::Leaf { tab_id: 9 }),
        };
        assert!(nested.contains_tab(9));
        assert!(!nested.contains_tab(4));
        assert_eq!(nested.leaf_tab_ids(), vec![3, 1, 9]);
    }
}
