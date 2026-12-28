//! Unit tests for Step 6: style-change damage classification, kept fragments, and relayout boundaries.

use std::sync::Arc;

use crate::css::{
    Color, ComputedStyle, Display, Length, Overflow, Position, Transform2D, compute_styles,
};
use crate::dom::parse_html_chunked;
use crate::layout::Viewport;

use super::{
    BoxId, CachedBoxTree, ConstraintSpace, FragmentCache, StyleDamage, compute_style_damage,
    is_relayout_boundary, mark_box_dirty,
};

fn default_space() -> ConstraintSpace {
    ConstraintSpace::from_viewport(Viewport {
        width: 800.0,
        height: 600.0,
        scroll_x: 0.0,
        scroll_y: 0.0,
    })
}

fn slot_by_id(dom: &crate::dom::SlabDom, id: &str) -> u32 {
    (0..dom.slot_capacity() as u32)
        .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some(id))
        .unwrap_or_else(|| panic!("missing element #{id}"))
}

#[test]
fn style_damage_none_for_identical_and_same_ptr() {
    let style = ComputedStyle::default();
    assert_eq!(compute_style_damage(&style, &style), StyleDamage::None);
    let cloned = style.clone();
    assert_eq!(compute_style_damage(&style, &cloned), StyleDamage::None);
    assert!(!StyleDamage::None.needs_layout());
    assert!(!StyleDamage::None.needs_reposition());
    assert!(!StyleDamage::None.needs_paint());
}

#[test]
fn style_damage_paint_only_does_not_invalidate_layout() {
    let old = ComputedStyle::default();
    let mut new = old.clone();
    new.color = Some(Color {
        r: 255,
        g: 0,
        b: 0,
        a: 255,
    });
    assert_eq!(compute_style_damage(&old, &new), StyleDamage::PaintOnly);

    new.background = Some(Color {
        r: 10,
        g: 20,
        b: 30,
        a: 255,
    });
    new.opacity = 0.5;
    assert_eq!(compute_style_damage(&old, &new), StyleDamage::PaintOnly);
    assert!(!StyleDamage::PaintOnly.needs_layout());
    assert!(!StyleDamage::PaintOnly.needs_reposition());
    assert!(StyleDamage::PaintOnly.needs_paint());
}

#[test]
fn style_damage_position_only_for_transform_and_relative_insets() {
    let old = ComputedStyle::default();
    let mut with_transform = old.clone();
    with_transform.has_transform = true;
    with_transform.transform = Transform2D {
        translate_x: 12.0,
        translate_y: 8.0,
        ..Transform2D::default()
    };
    assert_eq!(
        compute_style_damage(&old, &with_transform),
        StyleDamage::PositionOnly
    );

    let rel_old = ComputedStyle {
        position: Position::Relative,
        ..ComputedStyle::default()
    };
    let mut rel_new = rel_old.clone();
    rel_new.left = Length::Px(24.0);
    assert_eq!(
        compute_style_damage(&rel_old, &rel_new),
        StyleDamage::PositionOnly
    );
    assert!(!StyleDamage::PositionOnly.needs_layout());
    assert!(StyleDamage::PositionOnly.needs_reposition());
}

#[test]
fn style_damage_layout_for_geometry_and_display_changes() {
    let old = ComputedStyle::default();

    let mut width_changed = old.clone();
    width_changed.width = Length::Px(300.0);
    assert_eq!(
        compute_style_damage(&old, &width_changed),
        StyleDamage::Layout
    );

    let mut display_changed = old.clone();
    display_changed.display = Display::Flex;
    assert_eq!(
        compute_style_damage(&old, &display_changed),
        StyleDamage::Layout
    );

    let mut margin_changed = old.clone();
    margin_changed.margin.top = 10.0;
    assert_eq!(
        compute_style_damage(&old, &margin_changed),
        StyleDamage::Layout
    );

    let mut font_changed = old.clone();
    font_changed.font_size = 20.0;
    assert_eq!(
        compute_style_damage(&old, &font_changed),
        StyleDamage::Layout
    );
    assert!(StyleDamage::Layout.needs_layout());
}

#[test]
fn paint_only_style_change_keeps_fragment_cache_clean() {
    let html = r#"<!doctype html><html><body><div id="a" style="width:200px;height:40px"></div><div id="b" style="width:200px;height:40px"></div></body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let space = default_space();
    let mut cached = CachedBoxTree::build(&dom, &styles);

    let first = cached.layout(&styles, space).expect("initial layout");
    assert!(cached.cache.relayout_count > 0);

    let slot_a = slot_by_id(&dom, "a");
    let old_style = styles.get(&slot_a).cloned().unwrap_or_default();
    let mut new_style = old_style.clone();
    new_style.color = Some(Color {
        r: 0,
        g: 128,
        b: 255,
        a: 255,
    });

    let damage = cached.apply_style_change(slot_a, &old_style, &new_style, &styles);
    assert_eq!(damage, StyleDamage::PaintOnly);

    cached.cache.reset_stats();
    let second = cached.layout(&styles, space).expect("cached layout");
    assert_eq!(cached.cache.relayout_count, 0);
    assert_eq!(cached.cache.cache_hits, 1);
    assert_eq!(first, second);
}

#[test]
fn fragment_cache_returns_arc_hit_without_re_measuring_children() {
    let html = r#"<!doctype html><html><body><div id="p"><div id="c1" style="height:20px"></div><div id="c2" style="height:30px"></div></div></body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let space = default_space();
    let mut cached = CachedBoxTree::build(&dom, &styles);

    let _ = cached.layout(&styles, space).expect("first layout");
    let c1_box = cached
        .tree
        .box_for_slot(slot_by_id(&dom, "c1"))
        .expect("c1 box");
    let c1_arc_before = cached
        .cache
        .get_cached_fragment(c1_box)
        .cloned()
        .expect("c1 cached");

    cached.cache.reset_stats();
    let _ = cached.layout(&styles, space).expect("second layout");
    assert_eq!(cached.cache.relayout_count, 0);
    assert_eq!(cached.cache.cache_hits, 1);

    let c1_arc_after = cached
        .cache
        .get_cached_fragment(c1_box)
        .cloned()
        .expect("c1 still cached");
    assert!(Arc::ptr_eq(&c1_arc_before, &c1_arc_after));
}

#[test]
fn fixed_size_bfc_relayout_boundary_stops_dirty_propagation() {
    let html = r#"<!doctype html><html><body>
        <div id="outer">
            <div id="boundary" style="width:200px;height:100px;overflow:hidden">
                <div id="inner" style="height:20px"></div>
            </div>
        </div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let space = default_space();
    let mut cached = CachedBoxTree::build(&dom, &styles);

    let _ = cached.layout(&styles, space).expect("initial layout");

    let outer_box = cached
        .tree
        .box_for_slot(slot_by_id(&dom, "outer"))
        .expect("outer box");
    let boundary_box = cached
        .tree
        .box_for_slot(slot_by_id(&dom, "boundary"))
        .expect("boundary box");
    let inner_box = cached
        .tree
        .box_for_slot(slot_by_id(&dom, "inner"))
        .expect("inner box");

    let boundary_node = cached.tree.get(boundary_box).expect("boundary node");
    let boundary_style = styles
        .get(&slot_by_id(&dom, "boundary"))
        .expect("boundary style");
    assert!(is_relayout_boundary(boundary_node, boundary_style));

    let marked = mark_box_dirty(&cached.tree, &mut cached.cache, &styles, inner_box);
    assert_eq!(marked, 2, "only inner and boundary should be marked dirty");
    assert!(cached.cache.is_dirty(inner_box));
    assert!(cached.cache.is_dirty(boundary_box));
    assert!(!cached.cache.is_dirty(outer_box));
}

#[test]
fn forced_layout_4000_siblings_reuses_kept_fragments() {
    let mut html = String::from(
        r#"<!doctype html><html><body><div id="box" style="width:200px;height:40px;overflow:hidden"><div id="item" style="height:10px"></div></div><div id="big">"#,
    );
    for i in 0..4_000 {
        html.push_str(&format!(r#"<div id="r{i}" style="height:16px"></div>"#));
    }
    html.push_str("</div></body></html>");

    let dom = parse_html_chunked(&html);
    let mut styles = compute_styles(&dom);
    let space = default_space();
    let mut cached = CachedBoxTree::build(&dom, &styles);

    // Initial full layout populates fragments for all 4,000 rows + #box.
    let _ = cached
        .layout(&styles, space)
        .expect("initial 4000-row layout");
    let total_boxes = cached.tree.len();
    assert!(total_boxes > 4_000);

    // Mutate #item inside fixed-size BFC #box.
    let item_slot = slot_by_id(&dom, "item");
    let old_item_style = styles.get(&item_slot).cloned().unwrap_or_default();
    let mut new_item_style = old_item_style.clone();
    new_item_style.height = Length::Px(24.0);
    styles.insert(item_slot, new_item_style.clone());

    let damage = cached.apply_style_change(item_slot, &old_item_style, &new_item_style, &styles);
    assert_eq!(damage, StyleDamage::Layout);

    // Verify row 0 and row 3999 remain clean (not marked dirty by #item mutation).
    let r0_box = cached
        .tree
        .box_for_slot(slot_by_id(&dom, "r0"))
        .expect("r0 box");
    let r3999_box = cached
        .tree
        .box_for_slot(slot_by_id(&dom, "r3999"))
        .expect("r3999 box");
    let big_box = cached
        .tree
        .box_for_slot(slot_by_id(&dom, "big"))
        .expect("big box");
    assert!(!cached.cache.is_dirty(big_box));
    assert!(!cached.cache.is_dirty(r0_box));
    assert!(!cached.cache.is_dirty(r3999_box));

    // Confirm relayout of #box itself directly only touches #box and #item.
    cached.cache.reset_stats();
    let box_id = cached
        .tree
        .box_for_slot(slot_by_id(&dom, "box"))
        .expect("box id");
    let mut floats = super::FloatSpace::new();
    let frag = super::layout_block_box_cached(
        &cached.tree,
        box_id,
        &styles,
        space.for_child(200.0, Some(40.0)),
        &mut floats,
        super::FontContext::default(),
        &mut cached.cache,
    );
    assert_eq!(frag.width, 200.0);
    assert_eq!(frag.height, 40.0);
    assert_eq!(
        cached.cache.relayout_count, 2,
        "only #box and #item relaid out"
    );
    assert!(!cached.cache.is_dirty(r0_box));
    assert!(!cached.cache.is_dirty(r3999_box));

    // Also verify overflow:visible without BFC is NOT a relayout boundary.
    let non_bfc_style = ComputedStyle {
        width: Length::Px(200.0),
        height: Length::Px(40.0),
        overflow_x: Overflow::Visible,
        overflow_y: Overflow::Visible,
        ..ComputedStyle::default()
    };
    let non_bfc_node = super::LayoutBoxNode {
        dom_slot: None,
        slot_generation: 0,
        kind: super::BoxKind::Block,
        formatting_context: super::FormattingContext::Block,
        is_bfc: false,
        out_of_flow: None,
        float: crate::css::Float::None,
        pseudo: None,
        text: None,
        parent: None,
        children: 0..0,
    };
    assert!(!is_relayout_boundary(&non_bfc_node, &non_bfc_style));

    // Unused BoxId / FragmentCache default smoke check.
    let mut empty_cache = FragmentCache::new();
    assert!(empty_cache.is_dirty(BoxId(0)));
    empty_cache.mark_dirty_single(BoxId(0));
    assert!(empty_cache.is_dirty(BoxId(0)));
}

#[test]
fn auto_width_definite_height_overflow_hidden_stops_dirty_propagation() {
    let html = r#"<!doctype html><html><body>
        <div id="parent">
            <div id="top" style="height:60px;overflow:hidden;position:relative">
                <div id="inner" style="height:20px"></div>
            </div>
            <div id="sibling" style="height:40px"></div>
        </div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let space = default_space();
    let mut cached = CachedBoxTree::build(&dom, &styles);

    let _ = cached.layout(&styles, space).expect("initial layout");

    let parent_box = cached
        .tree
        .box_for_slot(slot_by_id(&dom, "parent"))
        .expect("parent box");
    let top_box = cached
        .tree
        .box_for_slot(slot_by_id(&dom, "top"))
        .expect("top box");
    let inner_box = cached
        .tree
        .box_for_slot(slot_by_id(&dom, "inner"))
        .expect("inner box");
    let sibling_box = cached
        .tree
        .box_for_slot(slot_by_id(&dom, "sibling"))
        .expect("sibling box");

    let marked = mark_box_dirty(&cached.tree, &mut cached.cache, &styles, inner_box);
    assert_eq!(marked, 2, "only inner and #top should be marked dirty");
    assert!(cached.cache.is_dirty(inner_box));
    assert!(cached.cache.is_dirty(top_box));
    assert!(!cached.cache.is_dirty(parent_box));
    assert!(!cached.cache.is_dirty(sibling_box));
}

#[test]
fn dirty_block_with_unchanged_outer_geometry_preserves_following_siblings() {
    let html = r#"<!doctype html><html><body>
        <div id="parent">
            <div id="a" style="width:200px;height:20px">text 0</div>
            <div id="b" style="width:200px;height:20px">sibling b</div>
            <div id="c" style="width:200px;height:20px">sibling c</div>
        </div>
    </body></html>"#;
    let dom = parse_html_chunked(html);
    let styles = compute_styles(&dom);
    let space = default_space();
    let mut cached = CachedBoxTree::build(&dom, &styles);

    let _ = cached.layout(&styles, space).expect("initial layout");

    let a_box = cached
        .tree
        .box_for_slot(slot_by_id(&dom, "a"))
        .expect("a box");
    let b_box = cached
        .tree
        .box_for_slot(slot_by_id(&dom, "b"))
        .expect("b box");
    let c_box = cached
        .tree
        .box_for_slot(slot_by_id(&dom, "c"))
        .expect("c box");
    let parent_box = cached
        .tree
        .box_for_slot(slot_by_id(&dom, "parent"))
        .expect("parent box");
    let b_arc_before = cached
        .cache
        .get_cached_fragment(b_box)
        .cloned()
        .expect("b cached");
    let c_arc_before = cached
        .cache
        .get_cached_fragment(c_box)
        .cloned()
        .expect("c cached");

    // Simulate a text change inside #a that leaves outer geometry identical.
    let _ = mark_box_dirty(&cached.tree, &mut cached.cache, &styles, a_box);
    assert!(cached.cache.is_dirty(a_box));
    assert!(cached.cache.is_dirty(parent_box));
    assert!(!cached.cache.is_dirty(b_box));
    assert!(!cached.cache.is_dirty(c_box));

    cached.cache.reset_stats();
    let _ = cached.layout(&styles, space).expect("incremental layout");

    let b_arc_after = cached
        .cache
        .get_cached_fragment(b_box)
        .cloned()
        .expect("b still cached");
    let c_arc_after = cached
        .cache
        .get_cached_fragment(c_box)
        .cloned()
        .expect("c still cached");
    assert!(Arc::ptr_eq(&b_arc_before, &b_arc_after));
    assert!(Arc::ptr_eq(&c_arc_before, &c_arc_after));
    assert!(
        cached.cache.cache_hits >= 2,
        "following siblings b and c should be preserved as cache hits"
    );
}
