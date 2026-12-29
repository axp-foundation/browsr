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
    if dom.top_layer_place(slot.slot_index).is_some() {
        let computed = style.computed_colors.get_or_insert_with(Box::default);
        computed.insert("overlay".to_owned(), "auto".to_owned());
    }
}

/// Take an element above the document out of the flow, whatever the page asks for.
pub(super) fn lift_top_layer(dom: &SlabDom, slot: &NodeSlot, style: &mut ComputedStyle) {
    let is_in_flow = !matches!(style.position, Position::Absolute | Position::Fixed);
    if is_in_flow && dom.top_layer_place(slot.slot_index).is_some() {
        style.position = Position::Absolute;
    }
}

#[cfg(test)]
mod tests {
    use super::super::border_props::BorderSideStyle;
    use super::super::types::{BoxEdges, Color, Display, Length, MarginAuto, Overflow};
    use super::*;
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;

    /// Return the look of the element `#e` in `html` after it opened as `kind`.
    fn look(html: &str, kind: Option<LayerKind>) -> ComputedStyle {
        let mut dom = parse_html_chunked(html);
        let element = dom.iter_slots().find(|s| s.attr("id") == Some("e"));
        let slot = element.expect("element").slot_index;
        if let Some(kind) = kind {
            dom.open_layer(slot, kind);
        }
        compute_styles(&dom).get(&slot).expect("style").clone()
    }

    fn assert_common(style: &ComputedStyle, padding: f32) {
        let auto = MarginAuto {
            top: true,
            right: true,
            bottom: true,
            left: true,
        };
        let edges = BoxEdges {
            top: padding,
            right: padding,
            bottom: padding,
            left: padding,
        };
        let gray = |v| {
            Some(Color {
                r: v,
                g: v,
                b: v,
                a: 255,
            })
        };
        assert_eq!(style.display, Display::Block);
        assert_eq!(
            (style.left, style.right),
            (Length::Px(0.0), Length::Px(0.0))
        );
        assert_eq!(style.width, Length::FitContent(None));
        assert_eq!(style.height, Length::FitContent(None));
        assert_eq!(style.margin_auto, auto);
        assert_eq!(style.padding, edges);
        assert_eq!(style.border_sides.top.style, BorderSideStyle::Solid);
        assert!((style.border_sides.top.width - 3.0).abs() < 1e-3);
        assert_eq!((style.background, style.color), (gray(255), gray(0)));
    }

    fn overlay(style: &ComputedStyle) -> Option<&str> {
        let computed = style.computed_colors.as_deref()?;
        computed.get("overlay").map(String::as_str)
    }

    #[test]
    fn a_dialog_in_the_page_and_a_modal_one() {
        let html = "<dialog id=e open>x</dialog>";
        for kind in [None, Some(LayerKind::Dialog)] {
            let style = look(html, kind);
            assert_common(&style, 16.0);
            assert_eq!(style.position, Position::Absolute);
            assert_eq!(overlay(&style), None);
        }
        let modal = look(html, Some(LayerKind::Modal));
        assert_common(&modal, 16.0);
        assert_eq!(modal.position, Position::Fixed);
        assert_eq!(
            (modal.top, modal.bottom),
            (Length::Px(0.0), Length::Px(0.0))
        );
        let limit = Length::Calc {
            px: -38.0,
            pct: 100.0,
        };
        assert_eq!((modal.max_width, modal.max_height), (limit, limit));
        assert_eq!(modal.overflow_x, Overflow::Auto);
        assert_eq!(modal.overflow_y, Overflow::Auto);
        assert_eq!(overlay(&modal), Some("auto"));
    }

    #[test]
    fn a_closed_popover_and_an_open_one() {
        let html = "<div id=e popover>x</div>";
        assert_eq!(look(html, None).display, Display::None);
        let open = look(html, Some(LayerKind::AutoPopover));
        assert_common(&open, 4.0);
        assert_eq!(open.position, Position::Fixed);
        assert_eq!((open.top, open.bottom), (Length::Px(0.0), Length::Px(0.0)));
        assert_eq!(open.overflow_x, Overflow::Auto);
        assert_eq!(open.overflow_y, Overflow::Auto);
        assert_eq!(overlay(&open), Some("auto"));
    }
}
