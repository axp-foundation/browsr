//! Visible layout-box extraction for `site-replay` layout measurement.

use std::collections::HashMap;

use axp_browser_ipc::WireVisibleBox;

use crate::css::{Display, StyleMap, Visibility};
use crate::dom::{NodeKind, SlabDom};
use crate::layout::{LayoutTree, Viewport};

const VIEWPORT_WIDTH: f32 = 1280.0;
const TWO_SCREEN_HEIGHT: f32 = 1440.0;
const MAX_TEXT_SNIPPET_CHARS: usize = 60;

fn is_skipped_tag(tag_lower: &str) -> bool {
    matches!(
        tag_lower,
        "script" | "style" | "noscript" | "template" | "head" | "meta" | "link" | "title"
    )
}

fn round_1(value: f32) -> f32 {
    let rounded = (value * 10.0).round() / 10.0;
    if rounded == 0.0 { 0.0 } else { rounded }
}

fn find_body_slot(dom: &SlabDom) -> Option<u32> {
    let mut stack = vec![dom.document_slot()];
    let mut visited = 0usize;
    let limit = dom.len().max(65_536);
    while let Some(slot_index) = stack.pop() {
        if visited >= limit {
            break;
        }
        visited = visited.saturating_add(1);
        let Some(slot) = dom.get(slot_index) else {
            continue;
        };
        if let NodeKind::Element { ref tag } = slot.kind {
            if tag.eq_ignore_ascii_case("body") {
                return Some(slot.slot_index);
            }
            if tag.eq_ignore_ascii_case("template") {
                continue;
            }
        }
        if matches!(slot.kind, NodeKind::Element { .. } | NodeKind::Document) {
            stack.extend(slot.children.iter().rev().copied());
        }
    }
    None
}

fn normalized_text_snippet(dom: &SlabDom, root_slot: u32) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    let mut char_count = 0usize;
    let mut stack = vec![root_slot];
    let mut visited = 0usize;
    let limit = dom.len().max(65_536);

    while let Some(slot_index) = stack.pop() {
        if visited >= limit || char_count >= MAX_TEXT_SNIPPET_CHARS {
            break;
        }
        visited = visited.saturating_add(1);
        let Some(slot) = dom.get(slot_index) else {
            continue;
        };
        match &slot.kind {
            NodeKind::Text(text) => {
                for ch in text.chars() {
                    if ch.is_whitespace() {
                        if char_count > 0 {
                            pending_space = true;
                        }
                        continue;
                    }
                    if pending_space {
                        out.push(' ');
                        char_count = char_count.saturating_add(1);
                        pending_space = false;
                        if char_count >= MAX_TEXT_SNIPPET_CHARS {
                            break;
                        }
                    }
                    out.push(ch);
                    char_count = char_count.saturating_add(1);
                    if char_count >= MAX_TEXT_SNIPPET_CHARS {
                        break;
                    }
                }
            }
            NodeKind::Element { tag } => {
                let lower = tag.to_ascii_lowercase();
                if is_skipped_tag(&lower) {
                    continue;
                }
                stack.extend(slot.children.iter().rev().copied());
            }
            NodeKind::Document => {
                stack.extend(slot.children.iter().rev().copied());
            }
            _ => {}
        }
    }
    out
}

fn visible_rect_in_two_screens(
    layout: &LayoutTree,
    vp: Viewport,
    slot_index: u32,
) -> Option<(f32, f32, f32, f32)> {
    let layout_box = layout.get(slot_index)?;
    if layout_box.opacity <= 0.0 {
        return None;
    }
    let w = layout_box.bounds.width;
    let h = layout_box.bounds.height;
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let (x, y) = if layout_box.is_fixed {
        (layout_box.bounds.x, layout_box.bounds.y)
    } else {
        (
            layout_box.bounds.x - vp.scroll_x,
            layout_box.bounds.y - vp.scroll_y,
        )
    };
    if x >= VIEWPORT_WIDTH || (x + w) <= 0.0 || y >= TWO_SCREEN_HEIGHT || (y + h) <= 0.0 {
        return None;
    }
    Some((round_1(x), round_1(y), round_1(w), round_1(h)))
}

fn collect_element_children(
    dom: &SlabDom,
    parent_slot: u32,
    parent_path: &str,
) -> Vec<(u32, String, String)> {
    let Some(slot) = dom.get(parent_slot) else {
        return Vec::new();
    };
    let mut tag_counts: HashMap<String, usize> = HashMap::new();
    let mut children = Vec::new();
    for &child_index in &slot.children {
        let Some(child) = dom.get(child_index) else {
            continue;
        };
        let NodeKind::Element { ref tag } = child.kind else {
            continue;
        };
        let lower = tag.to_ascii_lowercase();
        let entry = tag_counts.entry(lower.clone()).or_insert(0);
        let nth = *entry;
        *entry = entry.saturating_add(1);
        if is_skipped_tag(&lower) {
            continue;
        }
        let child_path = format!("{parent_path}>{lower}:nth({nth})");
        children.push((child.slot_index, lower, child_path));
    }
    children
}

/// Extract visible elements touching the first two `1280x720` screens from `body`.
pub(super) fn collect_visible_boxes(
    dom: &SlabDom,
    styles: &StyleMap,
    layout: &LayoutTree,
) -> Vec<WireVisibleBox> {
    let Some(body_slot) = find_body_slot(dom) else {
        return Vec::new();
    };
    let vp = layout.viewport();
    let mut out = Vec::new();
    let mut stack = vec![(body_slot, "body".to_owned())];
    let mut visited = 0usize;
    let limit = dom.len().max(65_536);

    while let Some((slot_index, path)) = stack.pop() {
        if visited >= limit {
            break;
        }
        visited = visited.saturating_add(1);

        let style = styles.get(&slot_index);
        if style.is_some_and(|s| s.display == Display::None || s.opacity <= 0.0) {
            continue;
        }
        let is_hidden = style.is_some_and(|s| s.visibility == Visibility::Hidden);
        if !is_hidden
            && let Some((x, y, w, h)) = visible_rect_in_two_screens(layout, vp, slot_index)
        {
            out.push(WireVisibleBox {
                path: path.clone(),
                text: normalized_text_snippet(dom, slot_index),
                x,
                y,
                w,
                h,
            });
        }

        let children = collect_element_children(dom, slot_index, &path);
        for (child_slot, _tag, child_path) in children.into_iter().rev() {
            stack.push((child_slot, child_path));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::collect_visible_boxes;
    use crate::css::{InteractionState, MediaEnv, StyleMap, recompute_styles_incremental};
    use crate::dom::parse_html_chunked;
    use crate::layout::{Viewport, compute_layout};

    fn layout_boxes(html: &str) -> Vec<axp_browser_ipc::WireVisibleBox> {
        let dom = parse_html_chunked(html);
        let mut styles = StyleMap::new();
        let _ = recompute_styles_incremental(
            &dom,
            &mut styles,
            &[],
            true,
            &MediaEnv::default(),
            &[],
            &InteractionState::default(),
        );
        let layout = compute_layout(
            &dom,
            &styles,
            Viewport {
                width: 1280.0,
                height: 720.0,
                scroll_x: 0.0,
                scroll_y: 0.0,
            },
        );
        collect_visible_boxes(&dom, &styles, &layout)
    }

    #[test]
    fn builds_deterministic_tag_paths_and_skips_hidden_elements() {
        let boxes = layout_boxes(
            r#"<!doctype html><html><head><style>
                body { margin: 0; }
                .none { display: none; }
                .vis-hidden { visibility: hidden; }
                .vis-show { visibility: visible; }
                .zero-op { opacity: 0; }
            </style></head><body>
                <script>/* ignored */</script>
                <div class="none"><p>hidden</p></div>
                <div id="a" style="width:100px;height:20px;">  hello   world  </div>
                <div class="vis-hidden" style="width:100px;height:20px;">
                    <span class="vis-show" style="display:inline-block;width:40px;height:10px;">ok</span>
                </div>
                <div class="zero-op" style="width:100px;height:20px;"><span>nope</span></div>
                <div id="b" style="width:100px;height:20px;">last</div>
            </body></html>"#,
        );
        let paths: Vec<&str> = boxes.iter().map(|b| b.path.as_str()).collect();
        assert!(paths.contains(&"body"));
        assert!(paths.contains(&"body>div:nth(1)"));
        assert!(paths.contains(&"body>div:nth(2)>span:nth(0)"));
        assert!(paths.contains(&"body>div:nth(4)"));
        assert!(!paths.contains(&"body>div:nth(0)"));
        assert!(!paths.contains(&"body>div:nth(0)>p:nth(0)"));
        assert!(!paths.contains(&"body>div:nth(2)"));
        assert!(!paths.contains(&"body>div:nth(3)"));
        assert!(!paths.contains(&"body>div:nth(3)>span:nth(0)"));
        let a = boxes.iter().find(|b| b.path == "body>div:nth(1)").unwrap();
        assert_eq!(a.text, "hello world");
    }

    #[test]
    fn filters_to_first_two_screens_and_truncates_text_to_60_chars() {
        let long_text = "a ".repeat(40);
        let html = format!(
            r#"<!doctype html><html><head><style>body{{margin:0;}}</style></head><body>
                <div style="width:100px;height:10px;">{long_text}</div>
                <div style="position:absolute;top:1439px;left:0;width:50px;height:10px;">in</div>
                <div style="position:absolute;top:1440px;left:0;width:50px;height:10px;">out</div>
                <div style="position:absolute;top:0;left:-50px;width:50px;height:10px;">left-out</div>
                <div style="position:absolute;top:0;left:0;width:0;height:10px;">zero-w</div>
            </body></html>"#
        );
        let boxes = layout_boxes(&html);
        let paths: Vec<&str> = boxes.iter().map(|b| b.path.as_str()).collect();
        assert!(paths.contains(&"body>div:nth(0)"));
        assert!(paths.contains(&"body>div:nth(1)"));
        assert!(!paths.contains(&"body>div:nth(2)"));
        assert!(!paths.contains(&"body>div:nth(3)"));
        assert!(!paths.contains(&"body>div:nth(4)"));
        let first = boxes.iter().find(|b| b.path == "body>div:nth(0)").unwrap();
        assert_eq!(first.text.chars().count(), 60);
    }
}
