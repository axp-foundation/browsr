//! Sticky positioning offset computation and containing-block clamping.

use crate::css::{ComputedStyle, Length, Position, StyleMap};
use crate::dom::SlabDom;

use super::taffy_bridge::{ExtractCtx, finite_or};
use super::taffy_extract::{resolve_length_px, resolve_viewport_origin};
use super::tree::{LayoutBox, Viewport};

/// Resolve the final `(x, y)` origin for a node, applying sticky clamping when applicable.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_node_origin(
    dom: &SlabDom,
    style: &ComputedStyle,
    ctx: ExtractCtx,
    layout: taffy::Layout,
    viewport: Viewport,
    is_open_dialog: bool,
    styles: &StyleMap,
    boxes: &[LayoutBox],
) -> (f32, f32) {
    let self_h = finite_or(layout.size.height, 0.0).max(0.0);
    if style.position == Position::Sticky {
        resolve_sticky_origin(
            dom,
            style,
            ctx,
            layout.location.x,
            layout.location.y,
            self_h,
            viewport,
            styles,
            boxes,
        )
    } else {
        resolve_viewport_origin(
            style,
            ctx,
            layout.location.x,
            layout.location.y,
            viewport,
            is_open_dialog,
        )
    }
}

/// Resolve the final `(x, y)` origin for a `position: sticky` element, clamping vertical
/// displacement so the sticky box never escapes its containing block (including nested stickies).
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_sticky_origin(
    dom: &SlabDom,
    style: &ComputedStyle,
    ctx: ExtractCtx,
    loc_x: f32,
    loc_y: f32,
    self_h: f32,
    viewport: Viewport,
    styles: &StyleMap,
    boxes: &[LayoutBox],
) -> (f32, f32) {
    let natural_x = finite_or(ctx.origin_x + finite_or(loc_x, 0.0), 0.0);
    let natural_y = finite_or(ctx.origin_y + finite_or(loc_y, 0.0), 0.0);
    if style.top == Length::Auto {
        return (natural_x, natural_y);
    }
    let Some(top_px) = resolve_length_px(style.top, ctx.container_h) else {
        return (natural_x, natural_y);
    };
    let scroll_y = finite_or(viewport.scroll_y, 0.0);
    let desired_y = scroll_y + top_px;
    let is_auto_root_cb = ctx.parent_slot.is_some_and(|slot| {
        dom.get(slot)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case("body") || t.eq_ignore_ascii_case("html"))
            && styles.get(&slot).is_none_or(|ps| ps.height == Length::Auto)
    });
    let clamped_y = if !is_auto_root_cb
        && let Some(parent_box) = ctx.parent_box_idx.and_then(|idx| boxes.get(idx))
    {
        let (border_bottom, pad_bottom) = ctx
            .parent_slot
            .and_then(|slot| styles.get(&slot))
            .map_or((0.0, 0.0), |ps| {
                (
                    ps.border_sides.used_widths()[2],
                    finite_or(ps.padding.bottom, 0.0).max(0.0),
                )
            });
        let cb_bottom = parent_box.bounds.y + parent_box.bounds.height - border_bottom - pad_bottom;
        let max_y = (cb_bottom - self_h.max(0.0)).max(natural_y);
        desired_y.clamp(natural_y, max_y)
    } else {
        natural_y.max(desired_y)
    };
    (finite_or(natural_x, 0.0), finite_or(clamped_y, 0.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::compute_styles;
    use crate::dom::parse_html_chunked;
    use crate::layout::compute_layout;

    fn run_nested_sticky(scroll_y: f32, outer_top: f32, inner_top: f32) -> (f32, f32) {
        let html = format!(
            r#"<!doctype html><style>
                body {{ margin: 0; }}
                .scroller {{ position: relative; width: 100px; height: 200px; overflow: hidden; }}
                .contents {{ height: 500px; width: 100%; }}
                .prepadding {{ height: 100px; width: 100%; }}
                .container {{ height: 300px; width: 100%; }}
                .filler {{ height: 100px; width: 100%; }}
                .sticky {{ position: sticky; top: {outer_top}px; height: 100px; width: 100%; }}
                .inner {{ position: sticky; top: {inner_top}px; height: 50px; width: 100%; }}
            </style>
            <div class="scroller">
              <div class="contents">
                <div class="prepadding"></div>
                <div class="container">
                  <div class="filler"></div>
                  <div id="outer" class="sticky">
                    <div id="inner" class="inner"></div>
                  </div>
                </div>
              </div>
            </div>"#
        );
        let dom = parse_html_chunked(&html);
        let styles = compute_styles(&dom);
        let vp = Viewport {
            width: 800.0,
            height: 600.0,
            scroll_x: 0.0,
            scroll_y,
        };
        let tree = compute_layout(&dom, &styles, vp);
        let slot_of = |id: &str| {
            dom.iter_slots()
                .find(|s| s.attr("id") == Some(id))
                .map(|s| s.slot_index)
                .expect("slot")
        };
        let outer_slot = slot_of("outer");
        let inner_slot = slot_of("inner");
        let outer_top_off = tree.offset_metrics(outer_slot).expect("outer").offset_top;
        let inner_top_off = tree.offset_metrics(inner_slot).expect("inner").offset_top;
        (outer_top_off, inner_top_off)
    }

    #[test]
    fn nested_sticky_top_matches_all_five_scroll_positions() {
        assert_eq!(run_nested_sticky(100.0, 50.0, 60.0), (200.0, 0.0));
        assert_eq!(run_nested_sticky(145.0, 50.0, 60.0), (200.0, 5.0));
        assert_eq!(run_nested_sticky(200.0, 50.0, 60.0), (250.0, 10.0));
        assert_eq!(run_nested_sticky(300.0, 50.0, 60.0), (300.0, 50.0));
        assert_eq!(run_nested_sticky(100.0, 50.0, 300.0), (200.0, 50.0));
    }
}
