//! Typed, bounded, zero-raster pipeline inspection contracts for `browsr inspect`.

use serde::{Deserialize, Serialize};

/// Default entry limit per inspect response page.
pub const DEFAULT_INSPECT_MAX_ENTRIES: u32 = 512;

/// Hard upper bound on entries returned in a single inspect response page.
pub const HARD_INSPECT_MAX_ENTRIES: u32 = 4096;

/// Hard byte cap for a serialized [`InspectResponse`] IPC envelope.
pub const MAX_INSPECT_JSON_BYTES: usize = 256 * 1024;

/// Pipeline stage queried by [`InspectRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InspectStage {
    /// Live DOM slab tree snapshot.
    Dom,
    /// Computed CSS property table for nodes.
    Styles,
    /// Cascade provenance (origin, specificity, order, winning declarations).
    Cascade,
    /// Layout box tree with geometry and box-model edges.
    Layout,
    /// Fragment cache status, inline runs, and scroll metrics.
    Fragments,
    /// Retained display-list paint operations (zero-raster).
    Paint,
    /// Compositor layer tree and scroll offsets.
    Layers,
    /// Loaded `@font-face` registry and fallback chain.
    Fonts,
    /// Projected semantic / accessibility tree.
    Accessibility,
    /// Bounded invalidation and `StyleDamage` ring buffer.
    Invalidation,
    /// Stage timing breakdown and cache/raster counters.
    Performance,
}

impl InspectStage {
    /// Parse a stage name from CLI or AXP input.
    #[must_use]
    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dom" => Some(Self::Dom),
            "styles" | "style" => Some(Self::Styles),
            "cascade" => Some(Self::Cascade),
            "layout" => Some(Self::Layout),
            "fragments" | "fragment" => Some(Self::Fragments),
            "paint" | "display_list" | "display-list" => Some(Self::Paint),
            "layers" | "layer" => Some(Self::Layers),
            "fonts" | "font" => Some(Self::Fonts),
            "accessibility" | "a11y" => Some(Self::Accessibility),
            "invalidation" | "damage" => Some(Self::Invalidation),
            "performance" | "perf" => Some(Self::Performance),
            _ => None,
        }
    }

    /// Return the canonical lowercase stage identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dom => "dom",
            Self::Styles => "styles",
            Self::Cascade => "cascade",
            Self::Layout => "layout",
            Self::Fragments => "fragments",
            Self::Paint => "paint",
            Self::Layers => "layers",
            Self::Fonts => "fonts",
            Self::Accessibility => "accessibility",
            Self::Invalidation => "invalidation",
            Self::Performance => "performance",
        }
    }
}

/// Request payload for querying a single pipeline inspection stage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectRequest {
    /// Target frame identifier.
    pub frame_id: u64,
    /// Pipeline stage to inspect.
    pub stage: InspectStage,
    /// Optional DOM slot filter for node-scoped stages.
    pub node_id: Option<u64>,
    /// Optional pagination offset cursor.
    pub cursor: Option<u64>,
    /// Maximum entries requested (clamped to `1..=HARD_INSPECT_MAX_ENTRIES`).
    pub max_entries: u32,
}

impl InspectRequest {
    /// Construct a default request for `(frame_id, stage)`.
    #[must_use]
    pub const fn new(frame_id: u64, stage: InspectStage) -> Self {
        Self {
            frame_id,
            stage,
            node_id: None,
            cursor: None,
            max_entries: DEFAULT_INSPECT_MAX_ENTRIES,
        }
    }

    /// Return the clamped entry limit in `1..=HARD_INSPECT_MAX_ENTRIES`.
    #[must_use]
    pub fn effective_max_entries(&self) -> u32 {
        self.max_entries.clamp(1, HARD_INSPECT_MAX_ENTRIES)
    }
}

/// Response envelope returned from `CoreRenderer::inspect` and `EngineAdapter::inspect`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InspectResponse {
    /// Inspected frame identifier.
    pub frame_id: u64,
    /// Document navigation epoch.
    pub document_epoch: u64,
    /// Authoritative mutation sequence (unchanged by read-only inspection).
    pub mutation_seq: u64,
    /// Authoritative observation cursor.
    pub cursor: u64,
    /// `true` when additional entries remain beyond this page.
    pub truncated: bool,
    /// Cursor value to fetch the next page when `truncated` is `true`.
    pub next_cursor: Option<u64>,
    /// Stage-specific typed payload.
    pub payload: InspectPayload,
}

/// Axis-aligned rectangle in CSS pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct InspectRect {
    /// Left coordinate.
    pub x: f32,
    /// Top coordinate.
    pub y: f32,
    /// Width.
    pub width: f32,
    /// Height.
    pub height: f32,
}

/// Single DOM node entry for [`InspectStage::Dom`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectDomEntry {
    /// Slab slot index.
    pub slot: u32,
    /// Generational slot counter.
    pub generation: u32,
    /// Node kind (`"document"`, `"element"`, `"text"`, `"comment"`, etc.).
    pub kind: String,
    /// Element tag or synthetic node label.
    pub tag: String,
    /// Element attributes `(name, value)`.
    pub attrs: Vec<(String, String)>,
    /// Shadow root mode, when present.
    pub shadow_mode: Option<String>,
    /// Compact dirty flags bitmask/summary.
    pub dirty_flags: String,
    /// Truncated text preview.
    pub text_preview: String,
    /// Tree depth from document root.
    pub depth: u16,
}

/// Single computed CSS property entry for [`InspectStage::Styles`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectComputedProp {
    /// CSS property name.
    pub name: String,
    /// Resolved computed value string.
    pub value: String,
    /// Value source (`"computed"`, `"inherited"`, `"initial"`).
    pub source: String,
    /// Whether this property is inherited.
    pub inherited: bool,
}

/// Computed style summary for one node in [`InspectStage::Styles`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectNodeStyle {
    /// DOM slot identifier.
    pub node_id: u64,
    /// Computed property entries.
    pub properties: Vec<InspectComputedProp>,
    /// Active CSS animation names.
    pub active_animations: Vec<String>,
    /// Active CSS transition property names.
    pub active_transitions: Vec<String>,
}

/// Single declaration within a matched cascade rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectCascadeDecl {
    /// CSS property name.
    pub property: String,
    /// Declared value.
    pub value: String,
    /// Whether `!important` was set.
    pub important: bool,
    /// Whether this declaration won the cascade.
    pub won: bool,
}

/// Matched rule entry for [`InspectStage::Cascade`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectCascadeRule {
    /// DOM slot identifier.
    pub node_id: u64,
    /// Pseudo-element name, if any.
    pub pseudo: Option<String>,
    /// Stylesheet origin (`"user-agent"`, `"author"`, `"inline"`).
    pub origin: String,
    /// Cascade `@layer` name, if any.
    pub layer: Option<String>,
    /// Specificity `(id, class, type)`.
    pub specificity: (u32, u32, u32),
    /// Source order index.
    pub order: u32,
    /// Matched selector text.
    pub selector: String,
    /// Declarations within the rule.
    pub declarations: Vec<InspectCascadeDecl>,
}

/// Single layout box entry for [`InspectStage::Layout`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InspectLayoutBox {
    /// Index in the layout box array.
    pub box_id: u32,
    /// Source DOM slot identifier.
    pub node_id: u64,
    /// Box kind (`"element"`, `"text"`, `"pseudo"`).
    pub kind: String,
    /// Active formatting context summary.
    pub formatting_context: String,
    /// Whether this box acts as a relayout boundary.
    pub is_relayout_boundary: bool,
    /// Border-box bounds in CSS pixels.
    pub rect: InspectRect,
    /// Margin edges `[top, right, bottom, left]`.
    pub margin: [f32; 4],
    /// Border edges `[top, right, bottom, left]`.
    pub border: [f32; 4],
    /// Padding edges `[top, right, bottom, left]`.
    pub padding: [f32; 4],
}

/// Single fragment cache / inline summary for [`InspectStage::Fragments`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InspectFragmentEntry {
    /// Index in the layout box array.
    pub box_id: u32,
    /// Source DOM slot identifier.
    pub node_id: u64,
    /// Whether the fragment is currently dirty.
    pub dirty: bool,
    /// Whether the last layout reused a cached fragment.
    pub cache_hit: bool,
    /// Number of inline text runs associated with the box.
    pub inline_run_count: u32,
    /// Scroll offset `(x, y)` in CSS pixels.
    pub scroll_offset: (f32, f32),
    /// Scrollable content size `(width, height)` in CSS pixels.
    pub scroll_size: (f32, f32),
}

/// Single retained display-list paint operation for [`InspectStage::Paint`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InspectPaintOp {
    /// Zero-based paint order index.
    pub op_index: u32,
    /// Operation kind (`"box"`, `"text"`, `"control"`, `"redacted"`).
    pub kind: String,
    /// Bounding rectangle in CSS pixels.
    pub rect: InspectRect,
    /// Active clip stack depth.
    pub clip_depth: u16,
    /// Effective opacity.
    pub opacity: f32,
    /// Whether this op marks redacted sensitive content.
    pub is_redacted: bool,
    /// Source DOM slot identifier.
    pub node_id: u64,
}

/// Single compositor layer record for [`InspectStage::Layers`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InspectLayerEntry {
    /// Layer identifier.
    pub layer_id: u64,
    /// Parent layer identifier.
    pub parent_id: Option<u64>,
    /// Stacking z-order.
    pub z_order: i32,
    /// Layer bounds in CSS pixels.
    pub bounds: InspectRect,
    /// Scroll offset `(x, y)` in CSS pixels.
    pub scroll_offset: (f32, f32),
    /// Backing surface dimensions `(width, height)`.
    pub backing_size: (u32, u32),
    /// Whether this layer is a remote OOPIF hole.
    pub is_remote_hole: bool,
    /// Pending dirty rectangles.
    pub dirty_rects: Vec<InspectRect>,
}

/// Loaded `@font-face` descriptor summary for [`InspectStage::Fonts`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectFontFace {
    /// CSS family name.
    pub family: String,
    /// Resolved font weight range `(min, max)`.
    pub weight_range: (u16, u16),
    /// Italic/oblique flag.
    pub italic: bool,
    /// Current load state label.
    pub load_state: String,
}

/// Font registry summary for [`InspectStage::Fonts`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectFontsData {
    /// Loaded `@font-face` entries.
    pub loaded_faces: Vec<InspectFontFace>,
    /// Active fallback family chain.
    pub fallback_chain: Vec<String>,
}

/// Projected semantic / accessibility node for [`InspectStage::Accessibility`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InspectA11yNode {
    /// Stable projection reference identifier.
    pub ref_id: u64,
    /// Source DOM slot identifier.
    pub node_id: u64,
    /// Semantic role name.
    pub role: String,
    /// Accessible name / label.
    pub name: String,
    /// State summary string.
    pub state_flags: String,
    /// Whether the node is focusable.
    pub focusable: bool,
    /// Bounding rectangle in CSS pixels.
    pub bounds: Option<InspectRect>,
}

/// Single invalidation ring-buffer entry for [`InspectStage::Invalidation`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InspectInvalidationEntry {
    /// Frame mutation sequence number.
    pub seq: u64,
    /// Trigger source (`"scroll"`, `"hover"`, `"focus"`, `"dom"`, `"style"`, `"resize"`).
    pub trigger: String,
    /// Affected DOM slot, if scoped to a node.
    pub slot: Option<u32>,
    /// Damage level (`"none"`, `"paint_only"`, `"position_only"`, `"layout"`).
    pub damage: String,
    /// Number of layout boxes marked dirty.
    pub boxes_marked: u32,
    /// Damage rectangle in CSS pixels, if known.
    pub damage_rect: Option<InspectRect>,
}

/// Stage timings and work counters for [`InspectStage::Performance`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectPerformanceData {
    /// Last style recompute duration in microseconds.
    pub style_us: u32,
    /// Last layout duration in microseconds.
    pub layout_us: u32,
    /// Last display-list paint duration in microseconds.
    pub paint_us: u32,
    /// Last rasterization duration in microseconds.
    pub raster_us: u32,
    /// Last script turn duration in microseconds.
    pub script_us: u32,
    /// Cumulative layout runs executed on this frame.
    pub layout_runs: u64,
    /// Cumulative fragment cache hits.
    pub fragment_hits: u64,
    /// Cumulative fragment cache misses.
    pub fragment_misses: u64,
    /// Cumulative raster buffer allocations.
    pub raster_allocs: u64,
    /// Total DOM slot count.
    pub dom_nodes: usize,
    /// Total layout box count.
    pub layout_boxes: usize,
    /// Total compositor layer count.
    pub layers: usize,
    /// Last captured frame byte count.
    pub frame_bytes: u64,
}

/// Typed payload discriminated by pipeline inspection stage.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "stage", content = "data", rename_all = "snake_case")]
pub enum InspectPayload {
    /// DOM tree entries.
    Dom(Vec<InspectDomEntry>),
    /// Computed style entries.
    Styles(Vec<InspectNodeStyle>),
    /// Cascade rule entries.
    Cascade(Vec<InspectCascadeRule>),
    /// Layout box entries.
    Layout(Vec<InspectLayoutBox>),
    /// Fragment entries.
    Fragments(Vec<InspectFragmentEntry>),
    /// Retained display-list paint ops.
    Paint(Vec<InspectPaintOp>),
    /// Compositor layer tree entries.
    Layers(Vec<InspectLayerEntry>),
    /// Font registry and fallback chain.
    Fonts(InspectFontsData),
    /// Projected accessibility tree entries.
    Accessibility(Vec<InspectA11yNode>),
    /// Invalidation ring buffer entries.
    Invalidation(Vec<InspectInvalidationEntry>),
    /// Stage timing and counter breakdown.
    Performance(InspectPerformanceData),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspect_stage_round_trips_and_request_clamps() {
        for stage in [
            InspectStage::Dom,
            InspectStage::Styles,
            InspectStage::Cascade,
            InspectStage::Layout,
            InspectStage::Fragments,
            InspectStage::Paint,
            InspectStage::Layers,
            InspectStage::Fonts,
            InspectStage::Accessibility,
            InspectStage::Invalidation,
            InspectStage::Performance,
        ] {
            assert_eq!(InspectStage::parse_str(stage.as_str()), Some(stage));
        }
        assert_eq!(InspectStage::parse_str("unknown"), None);
        let req = InspectRequest {
            max_entries: 99_999,
            ..InspectRequest::new(7, InspectStage::Layout)
        };
        assert_eq!(req.effective_max_entries(), HARD_INSPECT_MAX_ENTRIES);
        let zero = InspectRequest {
            max_entries: 0,
            ..InspectRequest::new(7, InspectStage::Dom)
        };
        assert_eq!(zero.effective_max_entries(), 1);
    }
}
