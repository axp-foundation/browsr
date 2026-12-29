//! CSS Pseudo-Elements 4 `Element.prototype.pseudo(type)` and `CSSPseudoElement` geometry APIs.

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::css::{
    Display, InteractionState, PseudoElementKind, Transform2D, compute_pseudo_styles,
};
use crate::js::doc_layout_cache::compute_doc_layout_and_styles;
use crate::js::dom_extras::media_env_for_doc;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_str, define_stateless_accessor, define_stateless_method,
    define_to_string_tag, get_prop, get_this_data, install_host_data_object, js_num, js_str,
    js_undef, set_prop, type_error,
};
use crate::js::element::{
    ElementHandle, dom_prototypes, read_handle_from_value, require_live_handle,
};
use crate::js::internal_roots::{get_realm_state, pin_realm_gc_root, set_realm_state};
use crate::layout::{LayoutBox, LayoutTree, Rect};

/// Host data attached to each `CSSPseudoElement` instance.
struct CssPseudoElementData {
    element: ElementHandle,
    element_obj: Handle,
    pseudo_type: &'static str,
}

impl HostData for CssPseudoElementData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.element_obj));
    }
}

/// VM-global cache mapping `(doc_id, slot, generation, pseudo_type)` to live `CSSPseudoElement`.
#[derive(Default)]
struct PseudoElementCache {
    entries: HashMap<(Option<u32>, u32, u32, &'static str), Handle>,
}

impl HostData for PseudoElementCache {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &h in self.entries.values() {
            visitor(JsValue::from_handle(h));
        }
    }
}

struct PseudoProtoRef(Handle);
struct PseudoCacheRoot(Handle);

#[derive(Clone)]
enum GeometrySource {
    Document(#[allow(dead_code)] Option<u32>),
    Element(ElementHandle),
    Pseudo(ElementHandle, &'static str),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BoxModelKind {
    Content,
    Padding,
    Border,
    Margin,
}

#[derive(Clone, Copy)]
struct BoxQuadPoints {
    p1: (f64, f64),
    p2: (f64, f64),
    p3: (f64, f64),
    p4: (f64, f64),
}

/// Install `CSSPseudoElement` and `Element.prototype.pseudo(type)` onto the realm.
pub(crate) fn install_cssom_pseudo_apis(vm: &mut Vm, win: Handle) -> EcmaResult<()> {
    let (ctor, proto) = vm.create_constructor(Box::new(|_vm, _this, _args| {
        Err(type_error("Illegal constructor"))
    }))?;
    define_to_string_tag(vm, proto, "CSSPseudoElement")?;
    define_stateless_accessor(vm, proto, "type", Some(pseudo_get_type), None)?;
    define_stateless_accessor(vm, proto, "element", Some(pseudo_get_element), None)?;
    define_stateless_method(vm, proto, "getBoxQuads", pseudo_get_box_quads)?;
    define_stateless_method(
        vm,
        proto,
        "convertPointFromNode",
        pseudo_convert_point_from_node,
    )?;
    define_stateless_method(
        vm,
        proto,
        "convertQuadFromNode",
        pseudo_convert_quad_from_node,
    )?;
    define_stateless_method(
        vm,
        proto,
        "convertRectFromNode",
        pseudo_convert_rect_from_node,
    )?;
    let ctor_val = JsValue::from_handle(ctor);
    set_prop(vm, win, "CSSPseudoElement", ctor_val)?;
    vm.set_global("CSSPseudoElement", ctor_val);
    set_realm_state(vm, PseudoProtoRef(proto));
    pin_realm_gc_root(vm, proto);

    if let Some(el_proto) = dom_prototypes(vm).map(|p| p.element_proto) {
        define_stateless_method(vm, el_proto, "pseudo", element_pseudo)?;
    }
    Ok(())
}

fn ensure_cache_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_realm_state::<PseudoCacheRoot>(vm).map(|r| r.0) {
        return Ok(root);
    }
    let root = install_host_data_object(vm, None, PseudoElementCache::default())?;
    pin_realm_gc_root(vm, root);
    set_realm_state(vm, PseudoCacheRoot(root));
    Ok(root)
}

fn canonicalize_pseudo_type(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if !trimmed.starts_with("::") || trimmed.starts_with(":::") {
        return None;
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "::before" => Some("::before"),
        "::after" => Some("::after"),
        "::marker" => Some("::marker"),
        "::backdrop" => Some("::backdrop"),
        _ => None,
    }
}

fn pseudo_kind_for_type(pseudo_type: &str) -> Option<PseudoElementKind> {
    match pseudo_type {
        "::before" => Some(PseudoElementKind::Before),
        "::after" => Some(PseudoElementKind::After),
        "::marker" => Some(PseudoElementKind::Marker),
        _ => None,
    }
}

fn element_pseudo(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let Some(el_obj) = this.as_handle() else {
        return Err(type_error("invalid Element receiver"));
    };
    let raw_type = arg_str(vm, args, 0);
    let Some(pseudo_type) = canonicalize_pseudo_type(&raw_type) else {
        return Ok(JsValue::null());
    };
    let key = (handle.doc_id, handle.slot, handle.generation, pseudo_type);
    let cache_root = ensure_cache_root(vm)?;
    if let Some(cached) = vm
        .host_data::<PseudoElementCache>(cache_root)
        .and_then(|c| c.entries.get(&key).copied())
    {
        return Ok(JsValue::from_handle(cached));
    }
    let proto = get_realm_state::<PseudoProtoRef>(vm).map(|r| r.0);
    let obj = install_host_data_object(
        vm,
        proto,
        CssPseudoElementData {
            element: handle,
            element_obj: el_obj,
            pseudo_type,
        },
    )?;
    if let Some(cache) = vm.host_data_mut::<PseudoElementCache>(cache_root) {
        cache.entries.insert(key, obj);
    }
    Ok(JsValue::from_handle(obj))
}

fn require_pseudo_data(vm: &Vm, this: JsValue) -> EcmaResult<(ElementHandle, &'static str)> {
    let Some(data) = get_this_data::<CssPseudoElementData>(vm, this) else {
        return Err(type_error("Illegal invocation"));
    };
    Ok((data.element.clone(), data.pseudo_type))
}

fn pseudo_get_type(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (_, pseudo_type) = require_pseudo_data(vm, this)?;
    js_str(vm, pseudo_type)
}

fn pseudo_get_element(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<CssPseudoElementData>(vm, this) else {
        return Err(type_error("Illegal invocation"));
    };
    Ok(JsValue::from_handle(data.element_obj))
}

fn parse_box_option(vm: &mut Vm, opts: Option<Handle>) -> BoxModelKind {
    let Some(h) = opts else {
        return BoxModelKind::Border;
    };
    let raw = get_prop(vm, h, "box")
        .ok()
        .filter(|v| !v.is_undefined() && !v.is_null())
        .map(|v| vm.format_value(v))
        .unwrap_or_default();
    match raw.as_str() {
        "content" => BoxModelKind::Content,
        "padding" => BoxModelKind::Padding,
        "margin" => BoxModelKind::Margin,
        _ => BoxModelKind::Border,
    }
}

fn parse_geometry_source(vm: &mut Vm, val: JsValue) -> Option<GeometrySource> {
    if val.is_undefined() || val.is_null() {
        return None;
    }
    if let Some(data) = get_this_data::<CssPseudoElementData>(vm, val) {
        return Some(GeometrySource::Pseudo(
            data.element.clone(),
            data.pseudo_type,
        ));
    }
    if let Some(el) = read_handle_from_value(vm, val) {
        return Some(GeometrySource::Element(el));
    }
    if let Some(h) = val.as_handle()
        && let Ok(nt) = get_prop(vm, h, "nodeType")
        && (vm.to_number(nt) - 9.0).abs() < f64::EPSILON
    {
        return Some(GeometrySource::Document(None));
    }
    None
}

fn find_pseudo_layout_box<'a>(
    layout: &'a LayoutTree,
    dom: &crate::dom::SlabDom,
    styles: &crate::css::StyleMap,
    env: &crate::css::MediaEnv,
    handle: ElementHandle,
    pseudo_type: &str,
) -> Option<(&'a LayoutBox, crate::css::ComputedStyle)> {
    let want_kind = pseudo_kind_for_type(pseudo_type)?;
    let pseudo_styles = compute_pseudo_styles(dom, styles, env, &InteractionState::default());
    let target_style = pseudo_styles
        .get(&(handle.slot, want_kind))
        .filter(|s| s.display != Display::None)?
        .clone();

    let mut active_kinds = Vec::with_capacity(3);
    for kind in [
        PseudoElementKind::Marker,
        PseudoElementKind::Before,
        PseudoElementKind::After,
    ] {
        if pseudo_styles
            .get(&(handle.slot, kind))
            .is_some_and(|s| s.display != Display::None)
        {
            active_kinds.push(kind);
        }
    }
    let kind_idx = active_kinds.iter().position(|&k| k == want_kind)?;
    let mut matching_boxes = layout
        .boxes()
        .iter()
        .filter(|b| b.is_pseudo && !b.is_text && b.slot_index == handle.slot);
    let chosen = matching_boxes.nth(kind_idx).or_else(|| {
        layout
            .boxes()
            .iter()
            .find(|b| b.is_pseudo && !b.is_text && b.slot_index == handle.slot)
    })?;
    Some((chosen, target_style))
}

fn adjusted_box_rect(
    lbox: &LayoutBox,
    style: &crate::css::ComputedStyle,
    kind: BoxModelKind,
) -> Rect {
    let rect = lbox.bounds;
    let (bt, br, bb, bl) = match lbox.effects.as_deref() {
        Some(e) => (
            e.border_sides.top.width,
            e.border_sides.right.width,
            e.border_sides.bottom.width,
            e.border_sides.left.width,
        ),
        None => (
            style.border_width,
            style.border_width,
            style.border_width,
            style.border_width,
        ),
    };
    let (pt, pr, pb, pl) = (
        style.padding.top,
        style.padding.right,
        style.padding.bottom,
        style.padding.left,
    );
    match kind {
        BoxModelKind::Border => rect,
        BoxModelKind::Padding => Rect {
            x: rect.x + bl,
            y: rect.y + bt,
            width: (rect.width - bl - br).max(0.0),
            height: (rect.height - bt - bb).max(0.0),
        },
        BoxModelKind::Content => Rect {
            x: rect.x + bl + pl,
            y: rect.y + bt + pt,
            width: (rect.width - bl - br - pl - pr).max(0.0),
            height: (rect.height - bt - bb - pt - pb).max(0.0),
        },
        BoxModelKind::Margin => Rect {
            x: rect.x - style.margin.left,
            y: rect.y - style.margin.top,
            width: (rect.width + style.margin.left + style.margin.right).max(0.0),
            height: (rect.height + style.margin.top + style.margin.bottom).max(0.0),
        },
    }
}

fn transform_rect_to_quad(rect: Rect, transform: Option<Transform2D>) -> BoxQuadPoints {
    let (x, y, w, h) = (
        f64::from(rect.x),
        f64::from(rect.y),
        f64::from(rect.width),
        f64::from(rect.height),
    );
    let Some(t) = transform else {
        return BoxQuadPoints {
            p1: (x, y),
            p2: (x + w, y),
            p3: (x + w, y + h),
            p4: (x, y + h),
        };
    };
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let tx = f64::from(t.translate_x) + w * f64::from(t.translate_pct_x) / 100.0;
    let ty = f64::from(t.translate_y) + h * f64::from(t.translate_pct_y) / 100.0;
    let sx = f64::from(t.scale_x);
    let sy = f64::from(t.scale_y);
    let apply = |px: f64, py: f64| ((px - cx) * sx + cx + tx, (py - cy) * sy + cy + ty);
    BoxQuadPoints {
        p1: apply(x, y),
        p2: apply(x + w, y),
        p3: apply(x + w, y + h),
        p4: apply(x, y + h),
    }
}

fn resolve_source_origin(
    vm: &mut Vm,
    default_doc: Option<u32>,
    source: GeometrySource,
) -> EcmaResult<Option<(f64, f64)>> {
    match source {
        GeometrySource::Document(_) => Ok(Some((0.0, 0.0))),
        GeometrySource::Element(el) => {
            compute_doc_layout_and_styles(vm, el.doc_id, |_d, layout, _s| {
                layout
                    .box_for_slot(el.slot)
                    .map(|b| (f64::from(b.bounds.x), f64::from(b.bounds.y)))
            })
        }
        GeometrySource::Pseudo(el, pseudo_type) => {
            let doc_id = el.doc_id.or(default_doc);
            let env = media_env_for_doc(vm, doc_id);
            compute_doc_layout_and_styles(vm, doc_id, |dom, layout, styles| {
                find_pseudo_layout_box(layout, dom, styles, &env, el, pseudo_type)
                    .map(|(b, _)| (f64::from(b.bounds.x), f64::from(b.bounds.y)))
            })
        }
    }
}

fn make_dom_point(vm: &mut Vm, x: f64, y: f64, z: f64, w: f64) -> EcmaResult<JsValue> {
    if let Some(ctor) = vm.get_global("DOMPoint")
        && let Ok(val) = vm.call_value(
            ctor,
            js_undef(),
            &[js_num(x), js_num(y), js_num(z), js_num(w)],
        )
    {
        if let Some(h) = val.as_handle()
            && let Some(ctor_h) = ctor.as_handle()
            && let Ok(proto) = get_prop(vm, ctor_h, "prototype")
            && let Some(mut obj) = vm.heap.obj_mut(h)
        {
            obj.set_proto(proto.as_handle());
        }
        return Ok(val);
    }
    let obj = alloc_object(vm)?;
    for (k, v) in [("x", x), ("y", y), ("z", z), ("w", w)] {
        set_prop(vm, obj, k, js_num(v))?;
    }
    Ok(JsValue::from_handle(obj))
}

fn make_dom_quad(vm: &mut Vm, pts: [JsValue; 4]) -> EcmaResult<JsValue> {
    if let Some(ctor) = vm.get_global("DOMQuad")
        && let Ok(val) = vm.call_value(ctor, js_undef(), &pts)
    {
        if let Some(h) = val.as_handle()
            && let Some(ctor_h) = ctor.as_handle()
            && let Ok(proto) = get_prop(vm, ctor_h, "prototype")
            && let Some(mut obj) = vm.heap.obj_mut(h)
        {
            obj.set_proto(proto.as_handle());
        }
        return Ok(val);
    }
    let obj = alloc_object(vm)?;
    for (k, v) in ["p1", "p2", "p3", "p4"].into_iter().zip(pts) {
        set_prop(vm, obj, k, v)?;
    }
    Ok(JsValue::from_handle(obj))
}

fn read_num_prop(vm: &mut Vm, obj: Handle, key: &str, default: f64) -> f64 {
    get_prop(vm, obj, key)
        .map(|v| {
            let n = vm.to_number(v);
            if n.is_finite() { n } else { default }
        })
        .unwrap_or(default)
}

fn read_point_coords(vm: &mut Vm, val: JsValue) -> (f64, f64, f64, f64) {
    let Some(h) = val.as_handle() else {
        return (0.0, 0.0, 0.0, 1.0);
    };
    (
        read_num_prop(vm, h, "x", 0.0),
        read_num_prop(vm, h, "y", 0.0),
        read_num_prop(vm, h, "z", 0.0),
        read_num_prop(vm, h, "w", 1.0),
    )
}

fn pseudo_get_box_quads(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (handle, pseudo_type) = require_pseudo_data(vm, this)?;
    let opts = arg(args, 0).as_handle();
    let box_kind = parse_box_option(vm, opts);
    let rel_source = opts
        .and_then(|h| get_prop(vm, h, "relativeTo").ok())
        .and_then(|v| parse_geometry_source(vm, v));

    let env = media_env_for_doc(vm, handle.doc_id);
    let quad_opt = compute_doc_layout_and_styles(vm, handle.doc_id, |dom, layout, styles| {
        let (lbox, pstyle) =
            find_pseudo_layout_box(layout, dom, styles, &env, handle.clone(), pseudo_type)?;
        let rect = adjusted_box_rect(lbox, &pstyle, box_kind);
        let transform = lbox.effects.as_deref().map(|e| e.transform);
        Some(transform_rect_to_quad(rect, transform))
    })?;
    let Some(mut quad) = quad_opt else {
        return Ok(JsValue::from_handle(alloc_array(vm, Vec::new())?));
    };
    if let Some(src) = rel_source
        && let Some((rx, ry)) = resolve_source_origin(vm, handle.doc_id, src)?
    {
        for p in [&mut quad.p1, &mut quad.p2, &mut quad.p3, &mut quad.p4] {
            p.0 -= rx;
            p.1 -= ry;
        }
    }
    let p1 = make_dom_point(vm, quad.p1.0, quad.p1.1, 0.0, 1.0)?;
    let p2 = make_dom_point(vm, quad.p2.0, quad.p2.1, 0.0, 1.0)?;
    let p3 = make_dom_point(vm, quad.p3.0, quad.p3.1, 0.0, 1.0)?;
    let p4 = make_dom_point(vm, quad.p4.0, quad.p4.1, 0.0, 1.0)?;
    let dom_quad = make_dom_quad(vm, [p1, p2, p3, p4])?;
    Ok(JsValue::from_handle(alloc_array(vm, vec![dom_quad])?))
}

fn convert_offset(
    vm: &mut Vm,
    this_handle: ElementHandle,
    this_type: &'static str,
    from_val: JsValue,
) -> EcmaResult<(f64, f64)> {
    let Some(from_src) = parse_geometry_source(vm, from_val) else {
        return Ok((0.0, 0.0));
    };
    let Some((fx, fy)) = resolve_source_origin(vm, this_handle.doc_id, from_src)? else {
        return Ok((0.0, 0.0));
    };
    let Some((tx, ty)) = resolve_source_origin(
        vm,
        this_handle.doc_id,
        GeometrySource::Pseudo(this_handle, this_type),
    )?
    else {
        return Ok((0.0, 0.0));
    };
    Ok((fx - tx, fy - ty))
}

fn pseudo_convert_point_from_node(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (handle, pseudo_type) = require_pseudo_data(vm, this)?;
    let (x, y, z, w) = read_point_coords(vm, arg(args, 0));
    let (dx, dy) = convert_offset(vm, handle, pseudo_type, arg(args, 1))?;
    make_dom_point(vm, x + dx, y + dy, z, w)
}

fn pseudo_convert_quad_from_node(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (handle, pseudo_type) = require_pseudo_data(vm, this)?;
    let (dx, dy) = convert_offset(vm, handle, pseudo_type, arg(args, 1))?;
    let quad_h = arg(args, 0).as_handle();
    let mut pts = [js_undef(); 4];
    for (idx, key) in ["p1", "p2", "p3", "p4"].into_iter().enumerate() {
        let pv = quad_h
            .and_then(|h| get_prop(vm, h, key).ok())
            .unwrap_or_else(js_undef);
        let (x, y, z, w) = read_point_coords(vm, pv);
        pts[idx] = make_dom_point(vm, x + dx, y + dy, z, w)?;
    }
    make_dom_quad(vm, pts)
}

fn pseudo_convert_rect_from_node(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (handle, pseudo_type) = require_pseudo_data(vm, this)?;
    let (dx, dy) = convert_offset(vm, handle, pseudo_type, arg(args, 1))?;
    let (x, y, w, h) = if let Some(rh) = arg(args, 0).as_handle() {
        (
            read_num_prop(vm, rh, "x", 0.0),
            read_num_prop(vm, rh, "y", 0.0),
            read_num_prop(vm, rh, "width", 0.0),
            read_num_prop(vm, rh, "height", 0.0),
        )
    } else {
        (0.0, 0.0, 0.0, 0.0)
    };
    let p1 = make_dom_point(vm, x + dx, y + dy, 0.0, 1.0)?;
    let p2 = make_dom_point(vm, x + w + dx, y + dy, 0.0, 1.0)?;
    let p3 = make_dom_point(vm, x + w + dx, y + h + dy, 0.0, 1.0)?;
    let p4 = make_dom_point(vm, x + dx, y + h + dy, 0.0, 1.0)?;
    make_dom_quad(vm, [p1, p2, p3, p4])
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn pseudo_validation_caching_and_geometry_edge_cases() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><head><style>
                #none::before { content: "x"; display: none; }
                #empty::before { content: ""; display: block; width: 10px; height: 10px; }
                #hidden::before { content: "h"; visibility: hidden; display: block; width: 20px; height: 15px; }
                #zero::before { content: ""; display: block; width: 0; height: 0; }
                #plain {}
            </style></head><body>
                <div id="plain"></div>
                <div id="none"></div>
                <div id="empty"></div>
                <div id="hidden"></div>
                <div id="zero"></div>
            </body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let logs = realm
            .eval_script(
                &mut dom,
                r#"
                var plain = document.getElementById("plain");
                var none = document.getElementById("none");
                var empty = document.getElementById("empty");
                var hidden = document.getElementById("hidden");
                var zero = document.getElementById("zero");
                var p1 = plain.pseudo("::before");
                var p2 = plain.pseudo("::before");
                console.log(
                    plain.pseudo("before") === null,
                    plain.pseudo(":before") === null,
                    plain.pseudo("::nonexistent") === null,
                    p1 !== null && p1 === p2,
                    p1.type === "::before" && p1.element === plain,
                    p1.getBoxQuads().length,
                    p1.getBoxQuads(null).length,
                    p1.getBoxQuads(undefined).length,
                    p1.getBoxQuads({}).length,
                    none.pseudo("::before").getBoxQuads().length,
                    empty.pseudo("::before").getBoxQuads().length,
                    hidden.pseudo("::before").getBoxQuads().length,
                    zero.pseudo("::before").getBoxQuads().length,
                    p1.convertPointFromNode({ x: 1, y: 2, z: 3, w: 4 }, plain).z,
                    p1.convertPointFromNode({ x: 1, y: 2, z: 3, w: 4 }, plain).w
                );
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &FetchCacheMap::default(),
            )
            .expect("eval pseudo tests");
        assert_eq!(
            logs.console_logs,
            vec!["true true true true true 0 0 0 0 0 1 1 1 3 4"]
        );
    }

    #[test]
    fn pseudo_convert_quad_rect_and_relative_to() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><head><style>
                body { margin: 0; }
                #host::before { content: ""; display: block; width: 40px; height: 20px; }
                #other { width: 100px; height: 50px; }
            </style></head><body>
                <div id="host"></div>
                <div id="other"></div>
            </body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let logs = realm
            .eval_script(
                &mut dom,
                r#"
                var host = document.getElementById("host");
                var other = document.getElementById("other");
                var pb = host.pseudo("::before");
                var qDoc = pb.getBoxQuads({ relativeTo: document });
                var qEl = pb.getBoxQuads({ relativeTo: other });
                var qSelf = pb.getBoxQuads({ relativeTo: pb });
                var cvQuad = pb.convertQuadFromNode(DOMQuad.fromRect({ x: 0, y: 0, width: 10, height: 10 }), host);
                var cvRect = pb.convertRectFromNode({ x: 0, y: 0, width: 10, height: 10 }, host);
                console.log(
                    qDoc.length,
                    qEl.length,
                    qSelf.length === 1 && qSelf[0].p1.x === 0 && qSelf[0].p1.y === 0,
                    cvQuad.p3.x === 10 && cvQuad.p3.y === 10,
                    cvRect.p3.x === 10 && cvRect.p3.y === 10
                );
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &FetchCacheMap::default(),
            )
            .expect("eval pseudo convert tests");
        assert_eq!(logs.console_logs, vec!["1 1 true true true"]);
    }
}
