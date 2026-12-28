//! Split-view panes of a workspace.

/// Orientation of a split-view divider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitAxis {
    /// First pane on the left, second pane on the right.
    Horizontal,
    /// First pane on top, second pane on the bottom.
    Vertical,
}

/// Axis-aligned floating-point rectangle representing a pane region.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaneRect {
    /// Left coordinate.
    pub x: f32,
    /// Top coordinate.
    pub y: f32,
    /// Width of the pane.
    pub width: f32,
    /// Height of the pane.
    pub height: f32,
}

impl PaneRect {
    /// Return `true` if `(x, y)` lies inside `[self.x, self.x + width) x [self.y, self.y + height)`.
    #[must_use]
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }
}

/// Recursive binary tree defining split-view tab panes.
#[derive(Debug, Clone, PartialEq)]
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
        /// Fraction allocated to `first` (clamped to `0.1..=0.9`).
        ratio: f32,
        /// First child subtree.
        first: Box<SplitNode>,
        /// Second child subtree.
        second: Box<SplitNode>,
    },
}

impl SplitNode {
    /// Clamp a split ratio into the safe `0.1..=0.9` range.
    #[must_use]
    pub fn clamp_ratio(ratio: f32) -> f32 {
        if !ratio.is_finite() {
            return 0.5;
        }
        ratio.clamp(0.1, 0.9)
    }

    /// Compute the `(tab_id, PaneRect)` list for all leaves within `bounds`.
    #[must_use]
    pub fn layout_rects(&self, bounds: PaneRect) -> Vec<(u64, PaneRect)> {
        let mut out = Vec::new();
        self.collect_rects(bounds, &mut out);
        out
    }

    fn collect_rects(&self, bounds: PaneRect, out: &mut Vec<(u64, PaneRect)>) {
        match self {
            Self::Leaf { tab_id } => out.push((*tab_id, bounds)),
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let r = Self::clamp_ratio(*ratio);
                let (rect_a, rect_b) = match axis {
                    SplitAxis::Horizontal => {
                        let w1 = bounds.width * r;
                        (
                            PaneRect {
                                x: bounds.x,
                                y: bounds.y,
                                width: w1,
                                height: bounds.height,
                            },
                            PaneRect {
                                x: bounds.x + w1,
                                y: bounds.y,
                                width: (bounds.width - w1).max(0.0),
                                height: bounds.height,
                            },
                        )
                    }
                    SplitAxis::Vertical => {
                        let h1 = bounds.height * r;
                        (
                            PaneRect {
                                x: bounds.x,
                                y: bounds.y,
                                width: bounds.width,
                                height: h1,
                            },
                            PaneRect {
                                x: bounds.x,
                                y: bounds.y + h1,
                                width: bounds.width,
                                height: (bounds.height - h1).max(0.0),
                            },
                        )
                    }
                };
                first.collect_rects(rect_a, out);
                second.collect_rects(rect_b, out);
            }
        }
    }

    /// Locate the leaf pane containing point `(x, y)` inside `bounds`.
    #[must_use]
    pub fn pane_at_point(&self, bounds: PaneRect, x: f32, y: f32) -> Option<(u64, PaneRect)> {
        self.layout_rects(bounds)
            .into_iter()
            .find(|(_, rect)| rect.contains(x, y))
    }

    /// Split the leaf matching `target_tab_id` into `target_tab_id` and `new_tab_id`.
    ///
    /// Returns `true` if `target_tab_id` was found and split.
    pub fn split_tab(
        &mut self,
        target_tab_id: u64,
        new_tab_id: u64,
        axis: SplitAxis,
        ratio: f32,
    ) -> bool {
        if target_tab_id == new_tab_id {
            return false;
        }
        match self {
            Self::Leaf { tab_id } if *tab_id == target_tab_id => {
                *self = Self::Split {
                    axis,
                    ratio: Self::clamp_ratio(ratio),
                    first: Box::new(Self::Leaf {
                        tab_id: target_tab_id,
                    }),
                    second: Box::new(Self::Leaf { tab_id: new_tab_id }),
                };
                true
            }
            Self::Leaf { .. } => false,
            Self::Split { first, second, .. } => {
                first.split_tab(target_tab_id, new_tab_id, axis, ratio)
                    || second.split_tab(target_tab_id, new_tab_id, axis, ratio)
            }
        }
    }

    /// Remove `target_tab_id` from the split tree, collapsing single-child splits.
    ///
    /// Returns `Some(updated_tree)` when at least one leaf remains, or `None` when empty.
    #[must_use]
    pub fn remove_tab(self, target_tab_id: u64) -> Option<Self> {
        match self {
            Self::Leaf { tab_id } => {
                if tab_id == target_tab_id {
                    None
                } else {
                    Some(self)
                }
            }
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let first_opt = first.remove_tab(target_tab_id);
                let second_opt = second.remove_tab(target_tab_id);
                match (first_opt, second_opt) {
                    (Some(f), Some(s)) => Some(Self::Split {
                        axis,
                        ratio: Self::clamp_ratio(ratio),
                        first: Box::new(f),
                        second: Box::new(s),
                    }),
                    (Some(only), None) | (None, Some(only)) => Some(only),
                    (None, None) => None,
                }
            }
        }
    }
}
