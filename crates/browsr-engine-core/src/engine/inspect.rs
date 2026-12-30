//! Typed, bounded, zero-raster 11-stage pipeline inspector for [`CoreRenderer`].

use std::borrow::Cow;

use browsr_ipc::RendererToHost;
use browsr_proto::{
    InspectA11yNode, InspectCascadeDecl, InspectCascadeRule, InspectComputedProp, InspectDomEntry,
    InspectFontFace, InspectFontsData, InspectFragmentEntry, InspectInvalidationEntry,
    InspectLayerEntry, InspectLayoutBox, InspectNodeStyle, InspectPaintOp, InspectPayload,
    InspectPerformanceData, InspectRect, InspectRequest, InspectResponse, InspectStage,
    MAX_INSPECT_JSON_BYTES,
};

use crate::css::{
    ComputedStyle, StyleDamage, StyleMap, compute_styles_with_state, trace_element_cascade,
};
use crate::dom::{NodeKind, ShadowMode};
use crate::error::CoreEngineError;
use crate::geom::Rect;
use crate::project::project_snapshot_with_layout_and_focus;

use super::frame_state::FrameState;
use super::renderer::CoreRenderer;

const MAX_PREVIEW_CHARS: usize = 80;

impl CoreRenderer {
    /// Inspect one typed zero-raster pipeline stage for `req.frame_id`.
    ///
    /// Enters `ReadOnlyTransitionsGuard` and never allocates a raster buffer
    /// or bumps `mutation_seq`.
    pub fn inspect(&mut self, req: &InspectRequest) -> Result<InspectResponse, CoreEngineError> {
        let frame_id = req.frame_id;
        let allocs_before = browsr_engine_paint::raster_alloc_count();
        if needs_layout(req.stage) {
            let _read_only = crate::css::ReadOnlyTransitionsGuard::enter();
            let _ = self.refresh_frame_layout_with_resources(frame_id);
            if let Some(frame) = self.frames.get_mut(&frame_id)
                && (frame.pipeline.layer_tree.is_empty()
                    || matches!(req.stage, InspectStage::Paint | InspectStage::Layers))
            {
                let image_slots: Vec<u32> = frame
                    .dom
                    .iter_slots()
                    .filter(|s| {
                        matches!(&s.kind, NodeKind::Element { tag } if tag.eq_ignore_ascii_case("img"))
                    })
                    .map(|s| s.slot_index)
                    .collect();
                let remote_holes: Vec<u32> = frame
                    .frame_tree
                    .remote_children_of(frame_id)
                    .into_iter()
                    .map(|(_, slot)| slot)
                    .collect();
                frame.pipeline.sync_from_layout_with_slots(
                    &frame.layout,
                    &frame.styles,
                    &image_slots,
                    &remote_holes,
                );
            }
        }
        let frame = self
            .frames
            .get(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        let _read_only = crate::css::ReadOnlyTransitionsGuard::enter();
        let limit = req.effective_max_entries() as usize;
        let offset = req.cursor.unwrap_or(0) as usize;
        let (mut payload, truncated, next_cursor) = build_stage_payload(frame, req, offset, limit);
        let measured_allocs =
            browsr_engine_paint::raster_alloc_count().saturating_sub(allocs_before);
        if let InspectPayload::Performance(ref mut perf) = payload {
            perf.raster_allocs = measured_allocs;
        }
        Ok(InspectResponse {
            frame_id: frame.frame_id,
            document_epoch: frame.document_epoch,
            mutation_seq: frame.mutation_seq,
            cursor: frame.cursor,
            truncated,
            next_cursor,
            payload,
        })
    }

    /// Decode `request_json`, run [`Self::inspect`], and encode `RendererToHost::InspectResult`.
    pub(super) fn inspect_json(
        &mut self,
        frame_id: u64,
        request_json: &str,
    ) -> Result<RendererToHost, CoreEngineError> {
        let mut req: InspectRequest = serde_json::from_str(request_json)
            .map_err(|err| CoreEngineError::Ipc(format!("inspect request decode failed: {err}")))?;
        req.frame_id = frame_id;
        let response = self.inspect(&req)?;
        let mut response_json = serde_json::to_string(&response).map_err(|err| {
            CoreEngineError::Ipc(format!("inspect response encode failed: {err}"))
        })?;
        if response_json.len() > MAX_INSPECT_JSON_BYTES {
            let truncated = InspectResponse {
                truncated: true,
                next_cursor: None,
                payload: InspectPayload::Performance(perf_data(self.frames.get(&frame_id))),
                ..response
            };
            response_json = serde_json::to_string(&truncated).map_err(|err| {
                CoreEngineError::Ipc(format!("inspect compact encode failed: {err}"))
            })?;
        }
        Ok(RendererToHost::InspectResult {
            frame_id,
            response_json,
        })
    }
}

const fn needs_layout(stage: InspectStage) -> bool {
    matches!(
        stage,
        InspectStage::Layout
            | InspectStage::Fragments
            | InspectStage::Paint
            | InspectStage::Layers
            | InspectStage::Accessibility
    )
}

fn build_stage_payload(
    frame: &FrameState,
    req: &InspectRequest,
    offset: usize,
    limit: usize,
) -> (InspectPayload, bool, Option<u64>) {
    match req.stage {
        InspectStage::Dom => paginate(
            collect_dom(frame, req.node_id),
            offset,
            limit,
            InspectPayload::Dom,
        ),
        InspectStage::Styles => paginate(
            collect_styles(frame, req.node_id),
            offset,
            limit,
            InspectPayload::Styles,
        ),
        InspectStage::Cascade => paginate(
            collect_cascade(frame, req.node_id),
            offset,
            limit,
            InspectPayload::Cascade,
        ),
        InspectStage::Layout => paginate(
            collect_layout(frame, req.node_id),
            offset,
            limit,
            InspectPayload::Layout,
        ),
        InspectStage::Fragments => paginate(
            collect_fragments(frame, req.node_id),
            offset,
            limit,
            InspectPayload::Fragments,
        ),
        InspectStage::Paint => paginate(
            collect_paint(frame, req.node_id),
            offset,
            limit,
            InspectPayload::Paint,
        ),
        InspectStage::Layers => {
            paginate(collect_layers(frame), offset, limit, InspectPayload::Layers)
        }
        InspectStage::Fonts => (InspectPayload::Fonts(collect_fonts(frame)), false, None),
        InspectStage::Accessibility => paginate(
            collect_a11y(frame, req.node_id),
            offset,
            limit,
            InspectPayload::Accessibility,
        ),
        InspectStage::Invalidation => paginate(
            collect_invalidation(frame),
            offset,
            limit,
            InspectPayload::Invalidation,
        ),
        InspectStage::Performance => (
            InspectPayload::Performance(perf_data(Some(frame))),
            false,
            None,
        ),
    }
}

fn paginate<T, F>(
    items: Vec<T>,
    offset: usize,
    limit: usize,
    wrap: F,
) -> (InspectPayload, bool, Option<u64>)
where
    F: FnOnce(Vec<T>) -> InspectPayload,
{
    let total = items.len();
    let start = offset.min(total);
    let end = start.saturating_add(limit).min(total);
    let truncated = end < total;
    let next_cursor = truncated.then_some(end as u64);
    let page = items.into_iter().skip(start).take(end - start).collect();
    (wrap(page), truncated, next_cursor)
}

fn styles_for_read(frame: &FrameState) -> Cow<'_, StyleMap> {
    if frame.styles_dirty {
        let interaction = frame.dom.interaction_state();
        Cow::Owned(compute_styles_with_state(
            &frame.dom,
            &frame.media_env(),
            &frame.cosmetic_selectors,
            &interaction,
        ))
    } else {
        Cow::Borrowed(&frame.styles)
    }
}

fn collect_dom(frame: &FrameState, node_filter: Option<u64>) -> Vec<InspectDomEntry> {
    let mut out = Vec::new();
    let mut stack = vec![(0u32, 0u16)];
    let dirty_flags = format!(
        "styles={} layout={}",
        u8::from(frame.styles_dirty),
        u8::from(frame.layout_dirty)
    );
    while let Some((slot_idx, depth)) = stack.pop() {
        let Some(slot) = frame.dom.get(slot_idx) else {
            continue;
        };
        let (kind, tag, text_preview, shadow_mode) = match &slot.kind {
            NodeKind::Document => ("document", "#document".to_owned(), String::new(), None),
            NodeKind::ShadowRoot(mode) => {
                let mode = match mode {
                    ShadowMode::Open => "open",
                    ShadowMode::Closed => "closed",
                };
                (
                    "shadow_root",
                    "#shadow-root".to_owned(),
                    String::new(),
                    Some(mode.to_owned()),
                )
            }
            NodeKind::Comment(c) => ("comment", "#comment".to_owned(), preview(c), None),
            NodeKind::ProcessingInstruction { target, data } => (
                "processing_instruction",
                target.clone(),
                preview(data),
                None,
            ),
            NodeKind::CDataSection(c) => ("cdata", "#cdata-section".to_owned(), preview(c), None),
            NodeKind::Text(t) => ("text", "#text".to_owned(), preview(t.trim()), None),
            NodeKind::Element { tag } => ("element", tag.clone(), String::new(), None),
        };
        if node_filter.is_none_or(|id| id == u64::from(slot.slot_index)) {
            out.push(InspectDomEntry {
                slot: slot.slot_index,
                generation: slot.generation,
                kind: kind.to_owned(),
                tag,
                attrs: slot.attrs.clone(),
                shadow_mode,
                dirty_flags: dirty_flags.clone(),
                text_preview,
                depth,
            });
        }
        for &child in slot.children.iter().rev() {
            stack.push((child, depth.saturating_add(1)));
        }
    }
    out
}

fn style_props(style: &ComputedStyle) -> Vec<InspectComputedProp> {
    let prop = |name: &str, value: String, inherited: bool| InspectComputedProp {
        name: name.to_owned(),
        value,
        source: if inherited { "inherited" } else { "computed" }.to_owned(),
        inherited,
    };
    let mut props = vec![
        prop("display", format!("{:?}", style.display), false),
        prop("position", format!("{:?}", style.position), false),
        prop("visibility", format!("{:?}", style.visibility), true),
        prop("opacity", format!("{:.3}", style.opacity), false),
        prop("font-size", format!("{:.2}px", style.font_size), true),
        prop("font-weight", style.font_weight.to_string(), true),
        prop("width", format!("{:?}", style.width), false),
        prop("height", format!("{:?}", style.height), false),
        prop("z-index", format!("{:?}", style.z_index), false),
    ];
    if let Some(c) = style.color {
        props.push(prop(
            "color",
            format!("rgba({},{},{},{})", c.r, c.g, c.b, c.a),
            true,
        ));
    }
    if let Some(bg) = style.background {
        props.push(prop(
            "background-color",
            format!("rgba({},{},{},{})", bg.r, bg.g, bg.b, bg.a),
            false,
        ));
    }
    props
}

fn collect_styles(frame: &FrameState, node_filter: Option<u64>) -> Vec<InspectNodeStyle> {
    let styles = styles_for_read(frame);
    let mut slots: Vec<u32> = frame
        .dom
        .iter_slots()
        .filter(|s| matches!(s.kind, NodeKind::Element { .. }))
        .filter(|s| node_filter.is_none_or(|id| id == u64::from(s.slot_index)))
        .map(|s| s.slot_index)
        .collect();
    slots.sort_unstable();
    slots
        .into_iter()
        .filter_map(|slot| {
            let style = styles.get(&slot)?;
            let active_animations = style
                .animation
                .as_deref()
                .and_then(|a| a.name.clone())
                .into_iter()
                .collect();
            let active_transitions = style
                .transitions
                .iter()
                .map(|t| t.property.clone())
                .collect();
            Some(InspectNodeStyle {
                node_id: u64::from(slot),
                properties: style_props(style),
                active_animations,
                active_transitions,
            })
        })
        .collect()
}

fn collect_cascade(frame: &FrameState, node_filter: Option<u64>) -> Vec<InspectCascadeRule> {
    let interaction = frame.dom.interaction_state();
    trace_element_cascade(&frame.dom, &frame.media_env(), &interaction, node_filter)
        .into_iter()
        .map(|r| InspectCascadeRule {
            node_id: r.node_id,
            pseudo: r.pseudo,
            origin: r.origin.to_owned(),
            layer: r.layer,
            specificity: r.specificity,
            order: r.order,
            selector: r.selector,
            declarations: r
                .declarations
                .into_iter()
                .map(|d| InspectCascadeDecl {
                    property: d.property,
                    value: d.value,
                    important: d.important,
                    won: d.won,
                })
                .collect(),
        })
        .collect()
}

fn collect_layout(frame: &FrameState, node_filter: Option<u64>) -> Vec<InspectLayoutBox> {
    frame
        .layout
        .boxes()
        .iter()
        .enumerate()
        .filter(|(_, b)| node_filter.is_none_or(|id| id == u64::from(b.slot_index)))
        .map(|(idx, b)| {
            let style = frame.styles.get(&b.slot_index);
            let margin = style.map_or([0.0; 4], |s| {
                [s.margin.top, s.margin.right, s.margin.bottom, s.margin.left]
            });
            let padding = style.map_or([0.0; 4], |s| {
                [
                    s.padding.top,
                    s.padding.right,
                    s.padding.bottom,
                    s.padding.left,
                ]
            });
            let kind = if b.is_text {
                "text"
            } else if b.is_pseudo {
                "pseudo"
            } else {
                "element"
            };
            InspectLayoutBox {
                box_id: idx as u32,
                node_id: u64::from(b.slot_index),
                kind: kind.to_owned(),
                formatting_context: style
                    .map_or_else(|| "block".to_owned(), |s| format!("{:?}", s.display)),
                is_relayout_boundary: b.clip_rect.is_some(),
                rect: to_rect(b.bounds),
                margin,
                border: [b.border_width; 4],
                padding,
            }
        })
        .collect()
}

fn collect_fragments(frame: &FrameState, node_filter: Option<u64>) -> Vec<InspectFragmentEntry> {
    frame
        .layout
        .boxes()
        .iter()
        .enumerate()
        .filter(|(_, b)| node_filter.is_none_or(|id| id == u64::from(b.slot_index)))
        .map(|(idx, b)| {
            let area = frame.layout.scroll_area(b.slot_index);
            InspectFragmentEntry {
                box_id: idx as u32,
                node_id: u64::from(b.slot_index),
                dirty: frame.layout_dirty,
                cache_hit: !frame.layout_dirty,
                inline_run_count: u32::from(b.is_text),
                scroll_offset: area.map_or((0.0, 0.0), |a| a.offset),
                scroll_size: area.map_or((b.bounds.width, b.bounds.height), |a| {
                    (a.port.width, a.port.height)
                }),
            }
        })
        .collect()
}

fn collect_paint(frame: &FrameState, node_filter: Option<u64>) -> Vec<InspectPaintOp> {
    frame
        .pipeline
        .retained_display_list
        .iter()
        .filter(|op| node_filter.is_none_or(|id| id == u64::from(op.node_id)))
        .map(|op| InspectPaintOp {
            op_index: op.op_index,
            kind: op.kind.to_owned(),
            rect: to_rect(op.rect),
            clip_depth: op.clip_depth,
            opacity: op.opacity,
            is_redacted: op.is_redacted,
            node_id: u64::from(op.node_id),
        })
        .collect()
}

fn collect_layers(frame: &FrameState) -> Vec<InspectLayerEntry> {
    frame
        .pipeline
        .layer_tree
        .iter()
        .map(|l| InspectLayerEntry {
            layer_id: l.layer_id,
            parent_id: l.parent_id,
            z_order: l.z_order,
            bounds: to_rect(l.bounds),
            scroll_offset: l.scroll_offset,
            backing_size: l.backing_size,
            is_remote_hole: l.is_remote_hole,
            dirty_rects: l.dirty_rects.iter().copied().map(to_rect).collect(),
        })
        .collect()
}

fn collect_fonts(frame: &FrameState) -> InspectFontsData {
    let styles = styles_for_read(frame);
    let loaded_faces: Vec<InspectFontFace> = frame
        .font_faces
        .faces()
        .iter()
        .map(|f| InspectFontFace {
            family: f.family.clone(),
            weight_range: (f.weight_min, f.weight_max),
            italic: f.italic,
            load_state: format!("{:?}", f.load_state),
        })
        .collect();
    let mut fallback_chain: Vec<String> = Vec::new();
    let push_unique = |list: &mut Vec<String>, name: &str| {
        let trimmed = name.trim().trim_matches(|c| c == '"' || c == '\'');
        if !trimmed.is_empty()
            && !list
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(trimmed))
        {
            list.push(trimmed.to_owned());
        }
    };
    let mut run_log = shapr::FontResolutionLog::new();
    let mut seen_probes: Vec<(String, u16, bool, char)> = Vec::new();
    for slot in frame.dom.iter_slots() {
        match &slot.kind {
            NodeKind::Element { .. } => {
                if let Some(style) = styles.get(&slot.slot_index)
                    && let Some(raw_family) = style.font_family.as_deref()
                {
                    for candidate in raw_family.split(',') {
                        push_unique(&mut fallback_chain, candidate);
                    }
                }
            }
            NodeKind::Text(text) => {
                record_text_node_font_probes(
                    frame,
                    &styles,
                    slot.parent,
                    text,
                    &mut seen_probes,
                    &mut run_log,
                );
            }
            _ => {}
        }
    }
    for face in &loaded_faces {
        push_unique(&mut fallback_chain, &face.family);
    }
    for family in run_log.resolved_families() {
        push_unique(&mut fallback_chain, &family);
    }
    InspectFontsData {
        loaded_faces,
        fallback_chain,
    }
}

fn record_text_node_font_probes(
    frame: &FrameState,
    styles: &StyleMap,
    parent_slot: u32,
    text: &str,
    seen_probes: &mut Vec<(String, u16, bool, char)>,
    run_log: &mut shapr::FontResolutionLog,
) {
    let style = styles
        .get(&parent_slot)
        .or_else(|| styles.get(&frame.dom.document_slot()));
    let raw_family = style.and_then(|s| s.font_family.as_deref());
    let weight = style.map_or(400, |s| s.font_weight);
    let italic = style.is_some_and(|s| s.font_italic);
    let requested: Vec<String> = raw_family
        .map(|f| {
            f.split(',')
                .map(|c| c.trim().trim_matches(|ch| ch == '"' || ch == '\''))
                .filter(|c| !c.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let family_key = raw_family.unwrap_or_default().to_owned();
    let mut sample_chars = Vec::new();
    for ch in text.chars() {
        if ch.is_control() || ch.is_whitespace() {
            continue;
        }
        let is_ascii = ch.is_ascii();
        let already_have_class = sample_chars.iter().any(|existing: &char| {
            existing.is_ascii() == is_ascii && (is_ascii || existing == &ch)
        });
        if !already_have_class {
            sample_chars.push(ch);
            if sample_chars.len() >= 4 {
                break;
            }
        }
    }
    for ch in sample_chars {
        let probe_key = (family_key.clone(), weight, italic, ch);
        if seen_probes.contains(&probe_key) || seen_probes.len() >= 32 {
            continue;
        }
        seen_probes.push(probe_key);
        if let Some(resolved) = crate::font_fallback_cache::resolve_system_fallback_family_for_char(
            ch, raw_family, weight, italic,
        ) {
            let fallback_used = requested
                .first()
                .is_some_and(|first| !first.eq_ignore_ascii_case(&resolved));
            shapr::record_shaped_run(&requested, &resolved, fallback_used, text, &[], run_log);
        }
    }
}

fn collect_a11y(frame: &FrameState, node_filter: Option<u64>) -> Vec<InspectA11yNode> {
    let patch = project_snapshot_with_layout_and_focus(
        &frame.dom,
        &frame.layout,
        &frame.styles,
        frame.frame_id,
        frame.origin_id,
        frame.document_epoch,
        frame.cursor,
        frame.mutation_seq,
        4096,
        frame.focused_slot.map(|(idx, _)| idx),
    );
    patch
        .nodes
        .into_iter()
        .filter(|n| node_filter.is_none_or(|id| id == u64::from(n.slot_index)))
        .map(|n| InspectA11yNode {
            ref_id: u64::from(n.slot_index),
            node_id: u64::from(n.slot_index),
            role: n.role,
            name: n.label,
            state_flags: format!(
                "enabled={} focused={}",
                n.enabled.unwrap_or(true),
                n.focused.unwrap_or(false)
            ),
            focusable: n.enabled.unwrap_or(true),
            bounds: Some(InspectRect {
                x: n.bounds[0],
                y: n.bounds[1],
                width: n.bounds[2],
                height: n.bounds[3],
            }),
        })
        .collect()
}

fn collect_invalidation(frame: &FrameState) -> Vec<InspectInvalidationEntry> {
    frame
        .pipeline
        .invalidation_log
        .iter()
        .map(|e| InspectInvalidationEntry {
            seq: e.seq,
            trigger: e.trigger.to_owned(),
            slot: e.slot,
            damage: match e.damage {
                StyleDamage::None => "none",
                StyleDamage::PaintOnly => "paint_only",
                StyleDamage::PositionOnly => "position_only",
                StyleDamage::Layout => "layout",
            }
            .to_owned(),
            boxes_marked: e.boxes_marked,
            damage_rect: e.damage_rect.map(to_rect),
        })
        .collect()
}

fn perf_data(frame: Option<&FrameState>) -> InspectPerformanceData {
    let Some(frame) = frame else {
        return InspectPerformanceData::default();
    };
    let t = &frame.pipeline.timings;
    InspectPerformanceData {
        style_us: t.style_us,
        layout_us: t.layout_us.max(frame.layout_us),
        paint_us: t.paint_us.max(frame.paint_us),
        raster_us: t.raster_us,
        script_us: t.script_us.max(frame.script_us),
        layout_runs: t.layout_runs,
        fragment_hits: t.fragment_hits,
        fragment_misses: t.fragment_misses,
        raster_allocs: t.raster_allocs,
        dom_nodes: frame.dom.iter_slots().count(),
        layout_boxes: frame.layout.boxes().len(),
        layers: frame.pipeline.layer_tree.len(),
        frame_bytes: frame.last_frame_bytes,
    }
}

fn to_rect(r: Rect) -> InspectRect {
    InspectRect {
        x: r.x,
        y: r.y,
        width: r.width,
        height: r.height,
    }
}

fn preview(input: &str) -> String {
    let mut out = String::new();
    for (i, ch) in input.chars().enumerate() {
        if i >= MAX_PREVIEW_CHARS {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}
