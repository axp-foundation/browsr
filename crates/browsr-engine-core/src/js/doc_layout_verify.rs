//! Extended verification helpers for `AXP_CHECK_LAYOUT_REUSE=1`.

use std::collections::{BTreeSet, HashMap};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::css::Position;
use crate::dom::SlabDom;
use crate::layout::{BoxKind, BoxTree, LayoutTree, PlacedChild, PseudoKind, Rect};

static MISMATCH_COUNT: AtomicU64 = AtomicU64::new(0);

const GEOM_EPSILON: f32 = 0.5;

pub(super) fn check_layout_reuse_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("AXP_CHECK_LAYOUT_REUSE").is_some_and(|v| v == "1"))
}

pub(super) fn check_layout_reuse_panic_enabled() -> bool {
    static PANIC: OnceLock<bool> = OnceLock::new();
    *PANIC
        .get_or_init(|| std::env::var_os("AXP_CHECK_LAYOUT_REUSE_PANIC").is_some_and(|v| v == "1"))
}

#[derive(Debug, Clone, PartialEq)]
struct PseudoRecord<'a> {
    text: Option<&'a str>,
    rect: Rect,
    inline_runs: Vec<(&'a str, Rect)>,
}

type TextRunMap<'a> = HashMap<u32, Vec<(&'a str, Rect)>>;
type PseudoMap<'a> = HashMap<(u32, PseudoKind), PseudoRecord<'a>>;

pub(super) fn verify_layout_reuse_result(
    dom: &SlabDom,
    reused_tree: &LayoutTree,
    fresh_tree: &LayoutTree,
    reused_pseudo: Option<(&BoxTree, &PlacedChild)>,
    fresh_pseudo: Option<(&BoxTree, &PlacedChild)>,
) {
    let mut mismatched = false;
    mismatched |= compare_element_boxes(dom, reused_tree, fresh_tree);
    mismatched |= compare_inline_fragments(dom, reused_tree, fresh_tree);
    mismatched |= compare_text_runs(reused_tree, fresh_tree);
    if let (Some((rt, rp)), Some((ft, fp))) = (reused_pseudo, fresh_pseudo) {
        mismatched |= compare_pseudos(dom, rt, rp, ft, fp);
    }
    if mismatched && check_layout_reuse_panic_enabled() {
        std::process::exit(1);
    }
}

fn compare_element_boxes(dom: &SlabDom, reused: &LayoutTree, fresh: &LayoutTree) -> bool {
    let reused_boxes = collect_element_boxes(reused);
    let fresh_boxes = collect_element_boxes(fresh);
    let mut mismatched = false;
    for slot in dom.iter_slots() {
        let Some(tag) = slot.tag() else {
            continue;
        };
        if !dom.is_connected(slot.slot_index) {
            continue;
        }
        let r_list = reused_boxes
            .get(&slot.slot_index)
            .map_or(&[][..], Vec::as_slice);
        let f_list = fresh_boxes
            .get(&slot.slot_index)
            .map_or(&[][..], Vec::as_slice);
        if r_list.len() != f_list.len() {
            record_mismatch(
                "box",
                slot.slot_index,
                &format!(
                    "tag={tag} len reused={} fresh={}",
                    r_list.len(),
                    f_list.len()
                ),
            );
            mismatched = true;
            continue;
        }
        for (idx, (&rr, &fr)) in r_list.iter().zip(f_list.iter()).enumerate() {
            if !rects_match(rr, fr) {
                record_mismatch(
                    "box",
                    slot.slot_index,
                    &format!(
                        "tag={tag} idx={idx} reused={} fresh={}",
                        fmt_rect(rr),
                        fmt_rect(fr)
                    ),
                );
                mismatched = true;
            }
        }
    }
    mismatched
}

fn compare_inline_fragments(dom: &SlabDom, reused: &LayoutTree, fresh: &LayoutTree) -> bool {
    let mut mismatched = false;
    for slot in dom.iter_slots() {
        let Some(tag) = slot.tag() else {
            continue;
        };
        if !dom.is_connected(slot.slot_index) {
            continue;
        }
        let r_list = reused.inline_fragments(slot.slot_index);
        let f_list = fresh.inline_fragments(slot.slot_index);
        if r_list.len() != f_list.len() {
            record_mismatch(
                "inline_frag",
                slot.slot_index,
                &format!(
                    "tag={tag} len reused={} fresh={}",
                    r_list.len(),
                    f_list.len()
                ),
            );
            mismatched = true;
            continue;
        }
        for (idx, (&rr, &fr)) in r_list.iter().zip(f_list.iter()).enumerate() {
            if !rects_match(rr, fr) {
                record_mismatch(
                    "inline_frag",
                    slot.slot_index,
                    &format!(
                        "tag={tag} idx={idx} reused={} fresh={}",
                        fmt_rect(rr),
                        fmt_rect(fr)
                    ),
                );
                mismatched = true;
            }
        }
    }
    mismatched
}

fn compare_text_runs(reused: &LayoutTree, fresh: &LayoutTree) -> bool {
    let reused_runs = collect_text_runs(reused);
    let fresh_runs = collect_text_runs(fresh);
    let mut slots = BTreeSet::new();
    slots.extend(reused_runs.keys().copied());
    slots.extend(fresh_runs.keys().copied());

    let mut mismatched = false;
    for slot in slots {
        let r_list = reused_runs.get(&slot).map_or(&[][..], Vec::as_slice);
        let f_list = fresh_runs.get(&slot).map_or(&[][..], Vec::as_slice);
        if r_list.len() != f_list.len() {
            record_mismatch(
                "text_run",
                slot,
                &format!("len reused={} fresh={}", r_list.len(), f_list.len()),
            );
            mismatched = true;
            continue;
        }
        for (idx, ((rt, rr), (ft, fr))) in r_list.iter().zip(f_list.iter()).enumerate() {
            if rt != ft || !rects_match(*rr, *fr) {
                record_mismatch(
                    "text_run",
                    slot,
                    &format!(
                        "idx={idx} reused=({rt:?},{}) fresh=({ft:?},{})",
                        fmt_rect(*rr),
                        fmt_rect(*fr)
                    ),
                );
                mismatched = true;
            }
        }
    }
    mismatched
}

fn compare_pseudos(
    dom: &SlabDom,
    reused_tree: &BoxTree,
    reused_root: &PlacedChild,
    fresh_tree: &BoxTree,
    fresh_root: &PlacedChild,
) -> bool {
    let reused_map = collect_pseudos(dom, reused_tree, reused_root);
    let fresh_map = collect_pseudos(dom, fresh_tree, fresh_root);
    let mut keys: Vec<(u32, PseudoKind)> =
        reused_map.keys().chain(fresh_map.keys()).copied().collect();
    keys.sort_by_key(|&(slot, pseudo)| (slot, pseudo_sort_key(pseudo)));
    keys.dedup();

    let mut mismatched = false;
    for key @ (slot, pseudo) in keys {
        let pname = pseudo_name(pseudo);
        match (reused_map.get(&key), fresh_map.get(&key)) {
            (Some(r), Some(f)) => {
                mismatched |= compare_pseudo_record(slot, pname, r, f);
            }
            (Some(_), None) => {
                record_mismatch(
                    "pseudo",
                    slot,
                    &format!("pseudo={pname} reused=Some fresh=None"),
                );
                mismatched = true;
            }
            (None, Some(_)) => {
                record_mismatch(
                    "pseudo",
                    slot,
                    &format!("pseudo={pname} reused=None fresh=Some"),
                );
                mismatched = true;
            }
            (None, None) => {}
        }
    }
    mismatched
}

fn compare_pseudo_record(
    slot: u32,
    pname: &str,
    r: &PseudoRecord<'_>,
    f: &PseudoRecord<'_>,
) -> bool {
    let mut mismatched = false;
    if r.text != f.text || !rects_match(r.rect, f.rect) {
        record_mismatch(
            "pseudo",
            slot,
            &format!(
                "pseudo={pname} reused=({:?},{}) fresh=({:?},{})",
                r.text,
                fmt_rect(r.rect),
                f.text,
                fmt_rect(f.rect)
            ),
        );
        mismatched = true;
    }
    if r.inline_runs.len() != f.inline_runs.len() {
        record_mismatch(
            "pseudo",
            slot,
            &format!(
                "pseudo={pname} runs len reused={} fresh={}",
                r.inline_runs.len(),
                f.inline_runs.len()
            ),
        );
        return true;
    }
    for (idx, ((rt, rr), (ft, fr))) in r.inline_runs.iter().zip(f.inline_runs.iter()).enumerate() {
        if rt != ft || !rects_match(*rr, *fr) {
            record_mismatch(
                "pseudo",
                slot,
                &format!(
                    "pseudo={pname} run_idx={idx} reused=({rt:?},{}) fresh=({ft:?},{})",
                    fmt_rect(*rr),
                    fmt_rect(*fr)
                ),
            );
            mismatched = true;
        }
    }
    mismatched
}

fn collect_element_boxes(tree: &LayoutTree) -> HashMap<u32, Vec<Rect>> {
    let mut out: HashMap<u32, Vec<Rect>> = HashMap::new();
    for b in tree.boxes() {
        if !b.is_text && !b.is_pseudo {
            out.entry(b.slot_index).or_default().push(b.bounds);
        }
    }
    out
}

fn collect_text_runs(tree: &LayoutTree) -> TextRunMap<'_> {
    let mut out: TextRunMap<'_> = HashMap::new();
    for b in tree.boxes() {
        let runs = b.inline_runs();
        if runs.is_empty() {
            continue;
        }
        // Includes both container-owned runs (!b.is_text) and anonymous-block runs (b.is_text && !runs.is_empty()).
        for run in runs {
            let doc_rect = Rect {
                x: b.bounds.x + run.x,
                y: b.bounds.y + run.y,
                width: run.width,
                height: run.height,
            };
            out.entry(run.slot_index)
                .or_default()
                .push((run.text.as_str(), doc_rect));
        }
    }
    out
}

struct PseudoWalkFrame<'a> {
    placed: &'a PlacedChild,
    parent_x: f32,
    parent_y: f32,
}

fn collect_pseudos<'a>(dom: &SlabDom, tree: &'a BoxTree, root: &'a PlacedChild) -> PseudoMap<'a> {
    let mut out = HashMap::new();
    let mut stack = vec![PseudoWalkFrame {
        placed: root,
        parent_x: 0.0,
        parent_y: 0.0,
    }];
    while let Some(frame) = stack.pop() {
        let Some(node) = tree.get(frame.placed.box_id) else {
            continue;
        };
        let is_fixed = node.out_of_flow == Some(Position::Fixed);
        let abs_x = if is_fixed {
            frame.placed.x
        } else {
            frame.parent_x + frame.placed.x
        };
        let abs_y = if is_fixed {
            frame.placed.y
        } else {
            frame.parent_y + frame.placed.y
        };
        if let Some(pseudo) = node.pseudo
            && let Some(dom_slot) = node.dom_slot
            && dom.is_connected(dom_slot)
        {
            let rect = Rect {
                x: abs_x,
                y: abs_y,
                width: frame.placed.fragment.width,
                height: frame.placed.fragment.height,
            };
            let inline_runs = frame
                .placed
                .fragment
                .inline_runs
                .iter()
                .map(|run| {
                    let run_rect = Rect {
                        x: abs_x + run.x,
                        y: abs_y + run.y,
                        width: run.width,
                        height: run.height,
                    };
                    (run.text.as_str(), run_rect)
                })
                .collect();
            out.insert(
                (dom_slot, pseudo),
                PseudoRecord {
                    text: node.text.as_deref(),
                    rect,
                    inline_runs,
                },
            );
        }
        collect_inline_pseudos_in_frame(dom, tree, frame.placed, abs_x, abs_y, &mut out);
        for child in frame.placed.fragment.children.iter().rev() {
            stack.push(PseudoWalkFrame {
                placed: child,
                parent_x: abs_x,
                parent_y: abs_y,
            });
        }
    }
    out
}

fn collect_inline_pseudos_in_frame<'a>(
    dom: &SlabDom,
    tree: &'a BoxTree,
    placed: &'a PlacedChild,
    abs_x: f32,
    abs_y: f32,
    out: &mut PseudoMap<'a>,
) {
    let runs = placed.fragment.inline_runs.as_slice();
    let placed_children = placed.fragment.children.as_slice();
    let mut stack: Vec<_> = tree.children(placed.box_id).iter().rev().copied().collect();
    while let Some(cid) = stack.pop() {
        if placed_children.iter().any(|c| c.box_id == cid) {
            continue;
        }
        let Some(cnode) = tree.get(cid) else {
            continue;
        };
        if cnode.out_of_flow.is_some() {
            continue;
        }
        if matches!(cnode.kind, BoxKind::Pseudo | BoxKind::Marker) {
            if let Some(pseudo) = cnode.pseudo
                && let Some(dom_slot) = cnode.dom_slot
                && dom.is_connected(dom_slot)
            {
                let inline_runs: Vec<(&'a str, Rect)> = runs
                    .iter()
                    .filter(|r| r.slot_index == dom_slot)
                    .map(|r| {
                        (
                            r.text.as_str(),
                            Rect {
                                x: abs_x + r.x,
                                y: abs_y + r.y,
                                width: r.width,
                                height: r.height,
                            },
                        )
                    })
                    .collect();
                let rect = inline_runs
                    .iter()
                    .map(|(_, r)| *r)
                    .reduce(|acc, r| acc.union(&r))
                    .unwrap_or(Rect {
                        x: abs_x,
                        y: abs_y,
                        width: 0.0,
                        height: 0.0,
                    });
                out.insert(
                    (dom_slot, pseudo),
                    PseudoRecord {
                        text: cnode.text.as_deref(),
                        rect,
                        inline_runs,
                    },
                );
            }
            continue;
        }
        if cnode.kind == BoxKind::Inline {
            for &grand in tree.children(cid).iter().rev() {
                stack.push(grand);
            }
        }
    }
}

fn record_mismatch(kind: &str, slot: u32, detail: &str) {
    let _ = MISMATCH_COUNT.fetch_add(1, Ordering::Relaxed);
    eprintln!("[AXP_CHECK_LAYOUT_REUSE] MISMATCH kind={kind} slot={slot} {detail}");
}

fn rects_match(a: Rect, b: Rect) -> bool {
    (a.x - b.x).abs() <= GEOM_EPSILON
        && (a.y - b.y).abs() <= GEOM_EPSILON
        && (a.width - b.width).abs() <= GEOM_EPSILON
        && (a.height - b.height).abs() <= GEOM_EPSILON
}

fn fmt_rect(r: Rect) -> String {
    format!("({:.2},{:.2},{:.2},{:.2})", r.x, r.y, r.width, r.height)
}

const fn pseudo_sort_key(pseudo: PseudoKind) -> u8 {
    match pseudo {
        PseudoKind::Before => 0,
        PseudoKind::After => 1,
        PseudoKind::Marker => 2,
    }
}

const fn pseudo_name(pseudo: PseudoKind) -> &'static str {
    match pseudo {
        PseudoKind::Before => "before",
        PseudoKind::After => "after",
        PseudoKind::Marker => "marker",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::TextDecoration;
    use crate::dom::parse_html_chunked;
    use crate::layout::{
        BoxPaintEffects, ConstraintSpace, HitLayer, InlineRun, LayoutBox, Viewport,
        build_box_tree_with_pseudos, layout_box_tree,
    };

    fn sample_box(slot: u32, bounds: Rect, is_text: bool, is_pseudo: bool) -> LayoutBox {
        LayoutBox {
            slot_index: slot,
            slot_generation: 0,
            parent_slot: None,
            offset_parent_slot: None,
            bounds,
            clip_rect: None,
            layer: HitLayer::Normal,
            z_index: 0,
            paint_order: 0,
            visible: true,
            pointer_events_none: false,
            is_text,
            is_pseudo,
            inert_or_disabled: false,
            is_sensitive: false,
            is_sticky: false,
            is_fixed: false,
            background: None,
            color: None,
            border_color: None,
            border_width: 0.0,
            border_radius: 0.0,
            font_size: 16.0,
            opacity: 1.0,
            effects: None,
        }
    }

    fn sample_run(slot: u32, text: &str, x: f32, y: f32, w: f32, h: f32) -> InlineRun {
        InlineRun {
            slot_index: slot,
            text: text.to_owned(),
            x,
            y,
            width: w,
            height: h,
            background: None,
            color: None,
            font_size: 16.0,
            font_weight: 400,
            font_italic: false,
            font_stretch: 100.0,
            opacity: 1.0,
            text_decoration: TextDecoration::default(),
        }
    }

    #[test]
    fn element_boxes_detect_second_fragment_drift_and_length_mismatch() {
        let dom =
            parse_html_chunked(r#"<!doctype html><html><body><span id="s">a</span></body></html>"#);
        let slot = dom
            .iter_slots()
            .find(|n| n.attr("id") == Some("s"))
            .unwrap()
            .slot_index;
        let vp = Viewport::default();
        let r1 = Rect {
            x: 0.0,
            y: 0.0,
            width: 20.0,
            height: 16.0,
        };
        let r2 = Rect {
            x: 0.0,
            y: 16.0,
            width: 20.0,
            height: 16.0,
        };
        let r2_shifted = Rect {
            x: 2.0,
            y: 16.0,
            width: 20.0,
            height: 16.0,
        };

        let fresh = LayoutTree::new(
            vp,
            vec![
                sample_box(slot, r1, false, false),
                sample_box(slot, r2, false, false),
            ],
            dom.slot_capacity(),
        );
        let same = LayoutTree::new(
            vp,
            vec![
                sample_box(slot, r1, false, false),
                sample_box(
                    slot,
                    Rect {
                        x: 0.4,
                        y: 16.0,
                        width: 20.0,
                        height: 16.0,
                    },
                    false,
                    false,
                ),
            ],
            dom.slot_capacity(),
        );
        let shifted = LayoutTree::new(
            vp,
            vec![
                sample_box(slot, r1, false, false),
                sample_box(slot, r2_shifted, false, false),
            ],
            dom.slot_capacity(),
        );
        let short = LayoutTree::new(
            vp,
            vec![sample_box(slot, r1, false, false)],
            dom.slot_capacity(),
        );

        assert!(!compare_element_boxes(&dom, &same, &fresh));
        assert!(compare_element_boxes(&dom, &shifted, &fresh));
        assert!(compare_element_boxes(&dom, &short, &fresh));
    }

    #[test]
    fn text_runs_compare_doc_space_coords_and_content() {
        let vp = Viewport::default();
        let mut container_a = sample_box(
            1,
            Rect {
                x: 10.0,
                y: 20.0,
                width: 100.0,
                height: 40.0,
            },
            false,
            false,
        );
        container_a.effects = Some(Box::new(BoxPaintEffects {
            inline_runs: vec![sample_run(5, "hello", 4.0, 2.0, 30.0, 16.0)],
            ..Default::default()
        }));

        // Same doc-space rect (14, 22, 30, 16) expressed via anonymous text box.
        let mut anon_b = sample_box(
            5,
            Rect {
                x: 14.0,
                y: 22.0,
                width: 30.0,
                height: 16.0,
            },
            true,
            false,
        );
        anon_b.effects = Some(Box::new(BoxPaintEffects {
            inline_runs: vec![sample_run(5, "hello", 0.0, 0.0, 30.0, 16.0)],
            ..Default::default()
        }));

        let mut anon_bad_text = anon_b.clone();
        if let Some(ref mut e) = anon_bad_text.effects {
            e.inline_runs[0].text = "world".to_owned();
        }

        let mut anon_bad_pos = anon_b.clone();
        anon_bad_pos.bounds.x = 16.0;

        let t_a = LayoutTree::new(vp, vec![container_a], 16);
        let t_b = LayoutTree::new(vp, vec![anon_b], 16);
        let t_bad_text = LayoutTree::new(vp, vec![anon_bad_text], 16);
        let t_bad_pos = LayoutTree::new(vp, vec![anon_bad_pos], 16);

        assert!(!compare_text_runs(&t_a, &t_b));
        assert!(compare_text_runs(&t_a, &t_bad_text));
        assert!(compare_text_runs(&t_a, &t_bad_pos));
    }

    #[test]
    fn pseudo_comparison_detects_text_and_geometry_changes() {
        let html = r#"<!doctype html><html><head><style>#p::before{content:"hi"}</style></head><body><div id="p">body</div></body></html>"#;
        let dom = parse_html_chunked(html);
        let mut styles = crate::css::StyleMap::default();
        let env = crate::css::MediaEnv::default();
        let interaction = crate::css::InteractionState::default();
        let _ = crate::css::recompute_styles_incremental_with_damage_split(
            &dom,
            &mut styles,
            &[],
            &[],
            true,
            &env,
            &[],
            &interaction,
            &[],
            &mut Vec::new(),
        );
        let pseudos = crate::css::compute_pseudo_styles(&dom, &styles, &env, &interaction);
        let vp = Viewport::default();
        let space = ConstraintSpace::from_viewport(vp);

        let tree_a = build_box_tree_with_pseudos(&dom, &styles, Some(&pseudos));
        let placed_a = layout_box_tree(&tree_a, &styles, space).unwrap();

        assert!(!compare_pseudos(
            &dom, &tree_a, &placed_a, &tree_a, &placed_a
        ));

        let mut pseudos_b = pseudos.clone();
        for ps in pseudos_b.values_mut() {
            ps.content = crate::css::ContentValue::parse("\"bye\"").unwrap();
        }
        let tree_b = build_box_tree_with_pseudos(&dom, &styles, Some(&pseudos_b));
        let placed_b = layout_box_tree(&tree_b, &styles, space).unwrap();

        assert!(compare_pseudos(
            &dom, &tree_a, &placed_a, &tree_b, &placed_b
        ));
    }
}
