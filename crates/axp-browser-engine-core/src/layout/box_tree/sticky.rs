//! Sticky-position scrollport, containing-block, and axis clamping helpers.

use crate::css::{Display, Length, Overflow, StyleMap};
use crate::dom::SlabDom;
use crate::layout::{Rect, Viewport};

pub(super) fn enclosing_table_cb(dom: &SlabDom, slot: u32, styles: &StyleMap) -> Option<u32> {
    let is_part = styles
        .get(&slot)
        .is_some_and(|s| matches!(s.display, Display::TableCell | Display::TableRow))
        || dom.get(slot).and_then(|n| n.tag()).is_some_and(|t| {
            matches!(
                t.to_ascii_lowercase().as_str(),
                "td" | "th" | "tr" | "tbody" | "thead" | "tfoot"
            )
        });
    if !is_part {
        return None;
    }
    let mut cur = slot;
    for _ in 0..256 {
        if styles
            .get(&cur)
            .is_some_and(|s| s.display == Display::Table)
            || dom
                .get(cur)
                .and_then(|n| n.tag())
                .is_some_and(|t| t.eq_ignore_ascii_case("table"))
        {
            return Some(cur);
        }
        cur = dom.get(cur)?.parent;
        if cur == crate::dom::NO_NODE {
            break;
        }
    }
    None
}

pub(super) struct StickyContext {
    pub(super) scrollport: (f32, f32, f32, f32),
    pub(super) cb_rect: (f32, f32, f32, f32),
    pub(super) unbounded: (bool, bool),
    pub(super) cb_rtl: bool,
}

fn find_scrollport_axes(
    dom: &SlabDom,
    parent_slot: Option<u32>,
    styles: &StyleMap,
    clip: Option<Rect>,
    vp: Viewport,
) -> (f32, f32, f32, f32) {
    let (mut sx, mut sw) = clip
        .filter(|c| c.width < 1.0e8)
        .map_or((0.0, vp.width.max(0.0)), |c| (c.x, c.width.max(0.0)));
    let (mut sy, mut sh) = clip
        .filter(|c| c.height < 1.0e8)
        .map_or((0.0, vp.height.max(0.0)), |c| (c.y, c.height.max(0.0)));
    let is_scroll_axis = |o: Overflow| !matches!(o, Overflow::Visible | Overflow::Clip);
    let (mut found_x, mut found_y) = (false, false);
    let mut cur = parent_slot;
    for _ in 0..256 {
        let Some(slot) = cur else { break };
        if let Some(ps) = styles.get(&slot) {
            let bw = ps.border_sides.used_widths();
            if !found_x && is_scroll_axis(ps.overflow_x) {
                sx += bw[3].max(0.0);
                sw = (sw - bw[3].max(0.0) - bw[1].max(0.0)).max(0.0);
                found_x = true;
            }
            if !found_y && is_scroll_axis(ps.overflow_y) {
                sy += bw[0].max(0.0);
                sh = (sh - bw[0].max(0.0) - bw[2].max(0.0)).max(0.0);
                found_y = true;
            }
            if found_x && found_y {
                break;
            }
        }
        cur = dom
            .get(slot)
            .and_then(|n| (n.parent != crate::dom::NO_NODE).then_some(n.parent));
    }
    (sx, sy, sw, sh)
}

pub(super) fn sticky_scrollport_and_cb(
    dom: &SlabDom,
    dom_slot: Option<u32>,
    parent_slot: Option<u32>,
    parent_pos: (f32, f32, f32),
    clip: Option<Rect>,
    styles: &StyleMap,
    vp: Viewport,
) -> StickyContext {
    let (sx, sy, sw, sh) = find_scrollport_axes(dom, parent_slot, styles, clip, vp);
    let table_cb = dom_slot.and_then(|s| enclosing_table_cb(dom, s, styles));
    let table_is_parent = table_cb.is_some() && table_cb == parent_slot;
    let cb_slot = table_cb.or(parent_slot);
    let cb_s = cb_slot.and_then(|s| styles.get(&s));
    let is_root = cb_slot.is_some_and(|s| {
        dom.get(s)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case("body") || t.eq_ignore_ascii_case("html"))
    });
    let bw = cb_s.map_or([0.0; 4], |p| p.border_sides.used_widths());
    let (pt, pr, pb, pl) = cb_s.map_or((0.0, 0.0, 0.0, 0.0), |p| {
        (
            p.padding.top.max(0.0),
            p.padding.right.max(0.0),
            p.padding.bottom.max(0.0),
            p.padding.left.max(0.0),
        )
    });
    let unb_x = is_root && cb_s.is_none_or(|p| p.width == Length::Auto);
    let unb_y = ((table_cb.is_some() && !table_is_parent) || is_root)
        && cb_s.is_none_or(|p| p.height == Length::Auto);
    let res = |len: Length, base: f32, sub: f32| {
        len.resolve_with_viewport(base, vp.width, vp.height)
            .filter(|v| v.is_finite())
            .map(|v| {
                if cb_s.is_some_and(|p| p.border_box_sizing) {
                    (v - sub).max(0.0)
                } else {
                    v.max(0.0)
                }
            })
    };
    let (h_bp, v_bp) = (
        bw[3].max(0.0) + bw[1].max(0.0) + pl + pr,
        bw[0].max(0.0) + bw[2].max(0.0) + pt + pb,
    );
    let cb_w = cb_s
        .and_then(|p| res(p.width, sw, h_bp))
        .unwrap_or_else(|| (sw - h_bp).max(0.0));
    let cb_h = if table_cb.is_some() && !table_is_parent {
        cb_s.and_then(|p| res(p.height, sh, v_bp)).unwrap_or(sh)
    } else if unb_y {
        sh
    } else {
        (parent_pos.2 - v_bp).max(0.0)
    };
    let cb_rtl = cb_s.is_some_and(|p| p.direction == Some(crate::text_shaping::TextDirection::Rtl));
    StickyContext {
        scrollport: (sx, sy, sw, sh),
        cb_rect: (
            parent_pos.0 + bw[3].max(0.0) + pl,
            parent_pos.1 + bw[0].max(0.0) + pt,
            cb_w,
            cb_h,
        ),
        unbounded: (unb_x, unb_y),
        cb_rtl,
    }
}

pub(super) fn resolve_sticky_axis(
    insets: (Length, Length),
    item: (f32, f32),
    cb: (f32, f32, bool),
    vis: (f32, f32),
    end_wins: bool,
    vp: Viewport,
) -> f32 {
    let resolve_opt = |l: Length| match l {
        Length::Auto => None,
        other => other
            .resolve_with_viewport(vis.1, vp.width, vp.height)
            .filter(|v| v.is_finite()),
    };
    let start = resolve_opt(insets.0);
    let end = resolve_opt(insets.1);
    let (in_flow, size) = item;
    let (cb_start, cb_size, unb) = cb;
    let apply_start = |p: f32, i: f32| {
        let min_p = vis.0 + i;
        if p >= min_p {
            p
        } else if unb {
            min_p
        } else {
            min_p.min((cb_start + cb_size - size).max(p))
        }
    };
    let apply_end = |p: f32, i: f32| {
        let max_p = vis.0 + vis.1 - i - size;
        if p <= max_p {
            p
        } else if unb {
            max_p
        } else {
            max_p.max(cb_start.min(p))
        }
    };
    let pos = match (end_wins, start, end) {
        (true, s, e) => e.map_or(s.map_or(in_flow, |v| apply_start(in_flow, v)), |v| {
            apply_end(s.map_or(in_flow, |sv| apply_start(in_flow, sv)), v)
        }),
        (false, s, e) => s.map_or(e.map_or(in_flow, |v| apply_end(in_flow, v)), |v| {
            apply_start(e.map_or(in_flow, |ev| apply_end(in_flow, ev)), v)
        }),
    };
    pos - in_flow
}
