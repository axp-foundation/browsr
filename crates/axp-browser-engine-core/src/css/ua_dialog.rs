//! Default look of `<dialog>` elements and popovers.

use std::sync::OnceLock;

use super::MediaEnv;
use super::Position;
use super::container_style::apply_two_pass_layered_decls;
use super::parser::parse_declaration_list;
use super::types::{ComputedStyle, Declaration, InheritedFlags};
use crate::dom::{NodeSlot, SlabDom};
use crate::dom_top_layer::LayerKind;

const DIALOG: &str = "position: absolute; left: 0; right: 0; width: fit-content; \
    height: fit-content; margin: auto; border: solid; padding: 1em; color: CanvasText; \
    background-color: Canvas";
const MODAL: &str = "position: fixed; overflow: auto; top: 0; bottom: 0; visibility: visible; \
    max-width: calc(100% - 6px - 2em); max-height: calc(100% - 6px - 2em)";
const POPOVER: &str = "position: fixed; top: 0; right: 0; bottom: 0; left: 0; width: fit-content; \
    height: fit-content; margin: auto; border: solid; padding: 0.25em; overflow: auto; \
    color: CanvasText; background-color: Canvas";

static DIALOG_RULES: OnceLock<Vec<Declaration>> = OnceLock::new();
static MODAL_RULES: OnceLock<Vec<Declaration>> = OnceLock::new();
static POPOVER_RULES: OnceLock<Vec<Declaration>> = OnceLock::new();

/// Add the default look of a dialog or popover in `slot` to `style`.
pub(super) fn apply_dialog_defaults(
    dom: &SlabDom,
    slot: &NodeSlot,
    tag: &str,
    parent: &ComputedStyle,
    env: &MediaEnv,
    style: &mut ComputedStyle,
) {
    let mut decls: Vec<&Declaration> = Vec::new();
    let mut add = |rules: &'static OnceLock<Vec<Declaration>>, css| {
        decls.extend(rules.get_or_init(|| parse_declaration_list(css)));
    };
    if tag == "dialog" {
        add(&DIALOG_RULES, DIALOG);
    }
    if slot.attr("popover").is_some() {
        add(&POPOVER_RULES, POPOVER);
    }
    if tag == "dialog" && dom.layer_kind(slot.slot_index) == Some(LayerKind::Modal) {
        add(&MODAL_RULES, MODAL);
    }
    if decls.is_empty() {
        return;
    }
    let ordered: Vec<_> = decls.into_iter().map(|decl| ((0, 0, 0), decl)).collect();
    let before = style.clone();
    let mut flags = InheritedFlags {
        direction_set: true,
        font_size_set: true,
        ..InheritedFlags::default()
    };
    let direction = style.direction;
    apply_two_pass_layered_decls(
        style,
        &mut flags,
        parent,
        &before,
        &ordered,
        None,
        &[],
        env,
        false,
        None,
    );
    style.direction = direction;
}

/// Take an element above the document out of the flow, whatever the page asks for.
pub(super) fn lift_top_layer(dom: &SlabDom, slot: &NodeSlot, style: &mut ComputedStyle) {
    let is_in_flow = !matches!(style.position, Position::Absolute | Position::Fixed);
    if is_in_flow && dom.top_layer_place(slot.slot_index).is_some() {
        style.position = Position::Absolute;
    }
}
