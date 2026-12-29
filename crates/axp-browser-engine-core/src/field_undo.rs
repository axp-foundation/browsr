//! Undo and redo in text fields.

use crate::dom::{SlabDom, TextSelection};

/// Most steps that one field keeps.
const MAX_STEPS: usize = 200;

/// Largest text for which a field keeps its steps.
const MAX_TEXT_BYTES: usize = 256 * 1024;

/// Text and selection of a field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FieldState {
    pub(crate) value: String,
    pub(crate) selection: TextSelection,
}

#[derive(Debug, Clone)]
struct Step {
    before: FieldState,
    after: FieldState,
    /// The next typed text joins this step.
    is_typing: bool,
}

/// Steps of one text field.
#[derive(Debug, Clone)]
struct FieldSteps {
    slot: u32,
    generation: u32,
    done: Vec<Step>,
    undone: Vec<Step>,
}

/// Steps of the text fields of one document. The last one is the field that changed last.
#[derive(Debug, Clone, Default)]
pub(crate) struct FieldHistory(Vec<FieldSteps>);

/// Most fields that keep their steps.
const MAX_FIELDS: usize = 32;

impl SlabDom {
    /// Keep a change that the user or an editing command made in the field `slot`.
    pub(crate) fn keep_field_step(
        &mut self,
        slot: u32,
        before: FieldState,
        after: FieldState,
        is_typing: bool,
    ) {
        let Some(generation) = self.get(slot).map(|node| node.generation) else {
            return;
        };
        let fields = &mut self.field_history.0;
        let known = fields
            .iter()
            .position(|field| (field.slot, field.generation) == (slot, generation));
        let mut field = match known {
            Some(index) => fields.remove(index),
            None => FieldSteps {
                slot,
                generation,
                done: Vec::new(),
                undone: Vec::new(),
            },
        };
        if fields.len() >= MAX_FIELDS {
            fields.remove(0);
        }
        field.undone.clear();
        if field
            .done
            .last()
            .is_some_and(|step| step.after.value != before.value)
        {
            // A script set another text, so the old steps do not fit any more.
            field.done.clear();
        }
        if before.value.len().max(after.value.len()) > MAX_TEXT_BYTES {
            return;
        }
        match field.done.last_mut() {
            Some(last) if is_typing && last.is_typing && last.after == before => last.after = after,
            _ => field.done.push(Step {
                before,
                after,
                is_typing,
            }),
        }
        if field.done.len() > MAX_STEPS {
            field.done.remove(0);
        }
        fields.push(field);
    }

    /// Return whether the field `slot` has a step to take back, or to do again for `redo`.
    pub(crate) fn has_field_step(&self, slot: u32, value: &str, redo: bool) -> bool {
        let Some(node) = self.get(slot) else {
            return false;
        };
        let mut fields = self.field_history.0.iter();
        let field = fields.find(|f| (f.slot, f.generation) == (slot, node.generation));
        field.is_some_and(|field| {
            let step = if redo {
                field.undone.last().map(|step| &step.before)
            } else {
                field.done.last().map(|step| &step.after)
            };
            step.is_some_and(|state| state.value == value)
        })
    }

    /// Return the state after the last step of the field `slot` is taken back, or done again.
    pub(crate) fn take_field_step(
        &mut self,
        slot: u32,
        value: &str,
        redo: bool,
    ) -> Option<FieldState> {
        let generation = self.get(slot)?.generation;
        let mut fields = self.field_history.0.iter_mut();
        let field = fields.find(|f| (f.slot, f.generation) == (slot, generation))?;
        let (from, to) = if redo {
            (&mut field.undone, &mut field.done)
        } else {
            (&mut field.done, &mut field.undone)
        };
        let mut step = from.pop()?;
        let now = if redo { &step.before } else { &step.after };
        if now.value != value {
            field.done.clear();
            field.undone.clear();
            return None;
        }
        step.is_typing = false;
        let shown = if redo {
            step.after.clone()
        } else {
            step.before.clone()
        };
        to.push(step);
        Some(shown)
    }
}
