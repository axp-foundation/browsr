//! What new styles mean for the layout that scripts read.

use crate::css::{PseudoStyleMap, StyleMap};
use crate::layout::{StyleDamage, compute_style_damage};

/// Difference between the styles of a kept layout and the present ones.
pub(super) struct StyleChange {
    /// Elements with another style, or another style of a pseudo-element.
    pub(super) slots: Vec<u32>,
    damage: StyleDamage,
}

impl StyleChange {
    /// Compare all elements. A changed element also changes others through selectors and
    /// inheritance, so the elements that a script touched are not enough.
    pub(super) fn between(
        (old, old_pseudos): (&StyleMap, &PseudoStyleMap),
        (new, new_pseudos): (&StyleMap, &PseudoStyleMap),
    ) -> Self {
        let mut change = Self {
            slots: Vec::new(),
            damage: StyleDamage::None,
        };
        new.for_each_change(old, |slot, old_style, new_style| {
            let damage = match (old_style, new_style) {
                (Some(a), Some(b)) => compute_style_damage(a, b),
                _ => StyleDamage::Layout,
            };
            // The styles differ, so an unknown damage counts as the largest one.
            change.add(slot, damage);
        });
        for (key, style) in new_pseudos {
            if old_pseudos.get(key) != Some(style) {
                change.add(key.0, StyleDamage::Layout);
            }
        }
        for key in old_pseudos.keys() {
            if !new_pseudos.contains_key(key) {
                change.add(key.0, StyleDamage::Layout);
            }
        }
        change
    }

    fn add(&mut self, slot: u32, damage: StyleDamage) {
        self.slots.push(slot);
        self.damage = self.damage.merge(match damage {
            StyleDamage::None => StyleDamage::Layout,
            known => known,
        });
    }

    /// Whether each box keeps its size and position after a script touched `roots`.
    ///
    /// A touched element without a new style has another attribute, such as the source of an
    /// image. That can change its size.
    pub(super) fn keeps_geometry(&self, roots: &[u32]) -> bool {
        !self.damage.needs_reposition() && roots.iter().all(|root| self.slots.contains(root))
    }
}
