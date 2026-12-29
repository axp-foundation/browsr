//! CSS `@keyframes` parsing and `animation` shorthand evaluation.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use cssparser::{ParseError, Parser, Token};

use super::animation_layers::AnimationLists;
use super::at_rules::{MediaEnv, media_query_matches};
use super::at_rules_ext::eval_supports_query;
use super::flex_grid::split_top_level_whitespace;
use super::parser::parse_declaration_list;
use super::style_map::FxHashMap;
use super::transitions::{
    AnimationDirection, AnimationIterationCount, AnimationPlayState, TimingFunction,
};
use super::types::{ComputedStyle, Declaration};
use super::values::split_top_level_commas;

const MAX_KEYFRAME_DEPTH: usize = 16;
const MAX_CACHED_KEYFRAME_SHEETS: usize = 128;

/// CSS `animation-fill-mode` keyword.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum AnimationFillMode {
    /// No animation styles are applied before or after execution.
    #[default]
    None,
    /// Retain computed values from the final keyframe after the animation completes.
    Forwards,
    /// Apply the initial keyframe values during the delay period.
    Backwards,
    /// Apply both `backwards` and `forwards` fill behavior.
    Both,
}

impl AnimationFillMode {
    /// Parse a CSS `animation-fill-mode` keyword (ASCII case-insensitive).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "none" => Some(Self::None),
            "forwards" => Some(Self::Forwards),
            "backwards" => Some(Self::Backwards),
            "both" => Some(Self::Both),
            _ => None,
        }
    }
    /// Return the canonical CSS keyword.
    #[must_use]
    #[allow(dead_code)]
    pub const fn as_str(self) -> &'static str {
        ["none", "forwards", "backwards", "both"][self as usize]
    }
    /// Hash discriminant into `h`.
    #[allow(dead_code)]
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        (*self as u8).hash(h);
    }
    /// Compare two fill modes using exact discriminant equality.
    #[must_use]
    #[allow(dead_code)]
    pub const fn eq_bits(&self, other: &Self) -> bool {
        *self as u8 == *other as u8
    }
}

/// Subset of CSS `animation-*` properties needed for forwards-fill keyframe evaluation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AnimationSpec {
    /// Case-sensitive `@keyframes` name, or `None` for `animation-name: none`.
    pub name: Option<String>,
    /// Animation duration in milliseconds.
    pub duration_ms: f32,
    /// Animation delay in milliseconds (may be negative).
    pub delay_ms: f32,
    /// Fill mode controlling whether the final keyframe persists after completion.
    pub fill_mode: AnimationFillMode,
    /// Easing timing function for keyframe progression.
    pub timing_function: TimingFunction,
    /// Number of iterations (`1.0` default, or `infinite`).
    pub iteration_count: AnimationIterationCount,
    /// Playback direction across iterations.
    pub direction: AnimationDirection,
    /// Running or paused state.
    pub play_state: AnimationPlayState,
    /// Second and later animations of the element.
    pub more: AnimationLists,
}

impl AnimationSpec {
    /// Return the total delay + duration in milliseconds, clamped non-negative.
    #[must_use]
    pub fn total_ms(&self) -> f32 {
        (self.delay_ms + self.duration_ms).max(0.0)
    }
    /// Return `true` when this animation retains its final keyframe after finishing.
    #[must_use]
    pub fn fills_forwards(&self) -> bool {
        matches!(
            self.fill_mode,
            AnimationFillMode::Forwards | AnimationFillMode::Both
        )
    }
    /// Hash this animation spec bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        (
            self.name.as_deref(),
            self.duration_ms.to_bits(),
            self.delay_ms.to_bits(),
        )
            .hash(h);
        self.fill_mode.hash_into(h);
        self.timing_function.hash_into(h);
        self.iteration_count.hash_into(h);
        self.direction.hash_into(h);
        self.play_state.hash_into(h);
        self.more.hash_into(h);
    }
    /// Compare two animation specs using float bit equality.
    #[must_use]
    pub fn eq_bits(&self, other: &Self) -> bool {
        self.name == other.name
            && self.duration_ms.to_bits() == other.duration_ms.to_bits()
            && self.delay_ms.to_bits() == other.delay_ms.to_bits()
            && self.fill_mode.eq_bits(&other.fill_mode)
            && self.timing_function.eq_bits(&other.timing_function)
            && self.iteration_count.eq_bits(&other.iteration_count)
            && self.direction.eq_bits(&other.direction)
            && self.play_state.eq_bits(&other.play_state)
            && self.more == other.more
    }
}

/// Single stop within a `@keyframes` rule (`from`/`0%` .. `to`/`100%`).
#[derive(Debug, Clone)]
pub(super) struct KeyframeStop {
    pub(super) offset: f32,
    pub(super) declarations: Vec<Declaration>,
}
/// Case-sensitive map from `@keyframes` name to ordered stops.
pub(super) type KeyframeMap = FxHashMap<String, Vec<KeyframeStop>>;

#[derive(Default)]
struct KeyframeCache {
    entries: FxHashMap<(u64, usize, u64), Arc<KeyframeMap>>,
    order: VecDeque<(u64, usize, u64)>,
}

thread_local! {
    static KEYFRAME_CACHE: RefCell<KeyframeCache> = RefCell::new(KeyframeCache::default());
    static ANIMATION_ELAPSED_MS: Cell<Option<f64>> = const { Cell::new(None) };
}

/// Set the elapsed animation clock in milliseconds for forwards-fill evaluation.
#[cfg(test)]
pub fn set_animation_elapsed_ms(elapsed_ms: Option<f64>) {
    ANIMATION_ELAPSED_MS.with(|cell| cell.set(elapsed_ms));
}

/// Return the currently configured animation elapsed time, if any.
#[must_use]
pub fn animation_elapsed_ms() -> Option<f64> {
    ANIMATION_ELAPSED_MS.with(Cell::get)
}

/// Collect all `@keyframes` rules from pre-collected stylesheet slices and `extra_css`.
/// Scans each sheet at most once for `@keyframes`.
pub(super) fn collect_keyframes_for_texts(
    style_texts: &[String],
    extra_css: &[&str],
    env: &MediaEnv,
    env_key: u64,
) -> KeyframeMap {
    let mut combined = KeyframeMap::default();
    for css in style_texts
        .iter()
        .map(String::as_str)
        .chain(extra_css.iter().copied())
    {
        if !css
            .as_bytes()
            .windows(9)
            .any(|w| w.eq_ignore_ascii_case(b"keyframes"))
        {
            continue;
        }
        for (name, stops) in parse_keyframes_cached(css, env, env_key).iter() {
            combined.insert(name.clone(), stops.clone());
        }
    }
    combined
}

/// Parse `@keyframes` definitions from a single stylesheet string against `env`.
#[cfg(test)]
pub(super) fn parse_keyframes_from_stylesheet(css: &str, env: &MediaEnv) -> KeyframeMap {
    let mut out = KeyframeMap::default();
    parse_keyframes_inner(css, env, 0, &mut out);
    out
}

fn parse_keyframes_cached(css: &str, env: &MediaEnv, env_key: u64) -> Arc<KeyframeMap> {
    let hash = css
        .as_bytes()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
    let key = (hash, css.len(), env_key);
    if let Some(hit) = KEYFRAME_CACHE.with(|c| c.borrow().entries.get(&key).cloned()) {
        return hit;
    }
    let mut out = KeyframeMap::default();
    parse_keyframes_inner(css, env, 0, &mut out);
    let arc = Arc::new(out);
    KEYFRAME_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        while cache.order.len() >= MAX_CACHED_KEYFRAME_SHEETS {
            if let Some(old) = cache.order.pop_front() {
                cache.entries.remove(&old);
            }
        }
        cache.order.push_back(key);
        cache.entries.insert(key, Arc::clone(&arc));
    });
    arc
}

fn parse_keyframes_inner(css: &str, env: &MediaEnv, depth: usize, out: &mut KeyframeMap) {
    if depth > MAX_KEYFRAME_DEPTH {
        return;
    }
    let mut p = Parser::new(css);
    while let Some((kw, prelude, block)) = next_block(&mut p, true) {
        let arg = strip_at_prefix(&prelude, &kw);
        match kw.as_str() {
            "keyframes" | "-webkit-keyframes" => {
                let (name, stops) = (unquote_ident(arg), parse_keyframe_block(&block));
                if !name.is_empty() && !stops.is_empty() {
                    out.insert(name.to_owned(), stops);
                }
            }
            "media" if media_query_matches(arg, env) => {
                parse_keyframes_inner(&block, env, depth + 1, out)
            }
            "supports" if eval_supports_query(arg) => {
                parse_keyframes_inner(&block, env, depth + 1, out)
            }
            "layer" => parse_keyframes_inner(&block, env, depth + 1, out),
            _ => {}
        }
    }
}

fn next_block(parser: &mut Parser<'_>, require_at: bool) -> Option<(String, String, String)> {
    while !parser.is_exhausted() {
        parser.skip_whitespace();
        let (start, mut kw, mut found) = (parser.position(), String::new(), false);
        while let Ok(tok) = parser.next() {
            match tok {
                Token::AtKeyword(k) if require_at && kw.is_empty() => kw = k.to_ascii_lowercase(),
                Token::CurlyBracketBlock => {
                    found = true;
                    break;
                }
                Token::Semicolon if require_at => break,
                _ => {}
            }
        }
        if !found {
            if require_at {
                continue;
            } else {
                return None;
            }
        }
        let head = parser
            .slice_from(start)
            .trim_end_matches(['{', ';'])
            .trim()
            .to_owned();
        let body = parser
            .parse_nested_block(|n| {
                let s = n.position();
                while n.next().is_ok() {}
                Ok::<_, ParseError<()>>(n.slice_from(s).to_owned())
            })
            .unwrap_or_default();
        if !require_at || !kw.is_empty() {
            return Some((kw, head, body));
        }
    }
    None
}

fn strip_at_prefix<'a>(prelude: &'a str, kw: &str) -> &'a str {
    let t = prelude.trim_start();
    match t
        .strip_prefix('@')
        .and_then(|s| s.get(..kw.len()).zip(s.get(kw.len()..)))
    {
        Some((head, rest)) if head.eq_ignore_ascii_case(kw) => rest.trim(),
        _ => t,
    }
}

pub(super) fn unquote_ident(raw: &str) -> &str {
    let t = raw.trim();
    t.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| t.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(t)
        .trim()
}

fn parse_keyframe_block(block: &str) -> Vec<KeyframeStop> {
    let (mut p, mut stops) = (Parser::new(block), Vec::new());
    while let Some((_, sel, body)) = next_block(&mut p, false) {
        let decls = parse_declaration_list(&body);
        if decls.is_empty() {
            continue;
        }
        for part in sel.split(',') {
            let t = part.trim();
            let offset = if t.eq_ignore_ascii_case("from") {
                Some(0.0)
            } else if t.eq_ignore_ascii_case("to") {
                Some(1.0)
            } else {
                t.strip_suffix('%')
                    .and_then(|s| s.trim().parse::<f32>().ok())
                    .filter(|n| n.is_finite())
                    .map(|n| (n / 100.0).clamp(0.0, 1.0))
            };
            if let Some(offset) = offset {
                stops.push(KeyframeStop {
                    offset,
                    declarations: decls.clone(),
                });
            }
        }
    }
    stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    stops
}

/// Apply an `animation` shorthand or longhand declaration while preserving `animation-name` case.
pub(super) fn apply_animation_declaration(
    style: &mut ComputedStyle,
    prop: &str,
    raw: &str,
) -> bool {
    if prop == "animation" {
        style.animation = parse_animation_shorthand(raw).map(Box::new);
        return true;
    }
    let mut spec = style.animation.take().unwrap_or_default();
    let changed = match prop {
        "animation-name" => {
            let parsed = split_list(raw, |item| {
                let name = unquote_ident(item);
                Some(
                    (!name.is_empty() && !name.eq_ignore_ascii_case("none"))
                        .then(|| name.to_owned()),
                )
            });
            store_list(parsed, &mut spec.name, &mut spec.more.names)
        }
        "animation-duration" => {
            let parsed = split_list(raw, |item| parse_time_ms(item).map(|ms| ms.max(0.0)));
            store_list(parsed, &mut spec.duration_ms, &mut spec.more.durations_ms)
        }
        "animation-delay" => {
            let parsed = split_list(raw, parse_time_ms);
            store_list(parsed, &mut spec.delay_ms, &mut spec.more.delays_ms)
        }
        "animation-fill-mode" => {
            let parsed = split_list(raw, AnimationFillMode::parse);
            store_list(parsed, &mut spec.fill_mode, &mut spec.more.fill_modes)
        }
        "animation-timing-function" => {
            let parsed = split_list(raw, TimingFunction::parse);
            store_list(
                parsed,
                &mut spec.timing_function,
                &mut spec.more.timing_functions,
            )
        }
        "animation-iteration-count" => {
            let parsed = split_list(raw, AnimationIterationCount::parse);
            store_list(
                parsed,
                &mut spec.iteration_count,
                &mut spec.more.iteration_counts,
            )
        }
        "animation-direction" => {
            let parsed = split_list(raw, AnimationDirection::parse);
            store_list(parsed, &mut spec.direction, &mut spec.more.directions)
        }
        "animation-play-state" => {
            let parsed = split_list(raw, AnimationPlayState::parse);
            store_list(parsed, &mut spec.play_state, &mut spec.more.play_states)
        }
        _ => {
            style.animation = Some(spec).filter(|s| **s != AnimationSpec::default());
            return false;
        }
    };
    if changed || *spec != AnimationSpec::default() {
        style.animation = Some(spec);
    }
    true
}

/// Parse each item of a comma list. Returns nothing when the first item is not valid.
fn split_list<T>(raw: &str, parse: impl Fn(&str) -> Option<T>) -> Vec<T> {
    split_top_level_commas(raw)
        .into_iter()
        .map_while(|item| parse(item.trim()))
        .collect()
}

/// Store the items of a list. Returns `false` and changes nothing when `items` is empty.
fn store_list<T>(items: Vec<T>, first: &mut T, rest: &mut Vec<T>) -> bool {
    let mut items = items.into_iter();
    let Some(item) = items.next() else {
        return false;
    };
    *first = item;
    *rest = items.collect();
    true
}

#[derive(Default)]
struct AnimationSlots {
    fill: bool,
    tf: bool,
    dir: bool,
    ps: bool,
    ic: bool,
}

impl AnimationSlots {
    fn any(&self) -> bool {
        self.fill || self.tf || self.dir || self.ps || self.ic
    }
}

fn try_assign_animation_slot(
    spec: &mut AnimationSpec,
    slots: &mut AnimationSlots,
    lower: &str,
) -> bool {
    if !slots.fill
        && let Some(mode) = AnimationFillMode::parse(lower)
    {
        spec.fill_mode = mode;
        slots.fill = true;
    } else if !slots.tf
        && let Some(tf) = TimingFunction::parse(lower)
    {
        spec.timing_function = tf;
        slots.tf = true;
    } else if !slots.dir
        && let Some(dir) = AnimationDirection::parse(lower)
    {
        spec.direction = dir;
        slots.dir = true;
    } else if !slots.ps
        && let Some(ps) = AnimationPlayState::parse(lower)
    {
        spec.play_state = ps;
        slots.ps = true;
    } else if !slots.ic
        && let Some(ic) = AnimationIterationCount::parse(lower)
    {
        spec.iteration_count = ic;
        slots.ic = true;
    } else {
        return false;
    }
    true
}

fn parse_animation_shorthand(raw: &str) -> Option<AnimationSpec> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return None;
    }
    let layers = split_top_level_commas(trimmed)
        .into_iter()
        .map_while(parse_animation_layer)
        .collect();
    AnimationSpec::from_layers(layers)
}

/// Parse one item of an `animation` shorthand.
fn parse_animation_layer(item: &str) -> Option<AnimationSpec> {
    let (mut spec, mut slots, mut times) =
        (AnimationSpec::default(), AnimationSlots::default(), 0u8);
    for token in split_top_level_whitespace(item) {
        let lower = token.to_ascii_lowercase();
        if let Some(ms) = parse_time_ms(&lower) {
            if times == 0 {
                spec.duration_ms = ms.max(0.0);
            } else if times == 1 {
                spec.delay_ms = ms;
            }
            times = times.saturating_add(1);
        } else if try_assign_animation_slot(&mut spec, &mut slots, &lower) {
            continue;
        } else if spec.name.is_none()
            && !lower.ends_with(')')
            && !lower.eq_ignore_ascii_case("none")
            && lower.parse::<f32>().is_err()
        {
            let u = unquote_ident(token);
            if !u.is_empty() {
                spec.name = Some(u.to_owned());
            }
        }
    }
    let is_none = item.trim().eq_ignore_ascii_case("none");
    (spec.name.is_some() || slots.any() || times > 0 || is_none).then_some(spec)
}

pub(super) fn parse_time_ms(value: &str) -> Option<f32> {
    let t = value.trim();
    if let Some(ms) = t.strip_suffix("ms").or_else(|| t.strip_suffix("MS")) {
        return ms.trim().parse::<f32>().ok().filter(|n| n.is_finite());
    }
    let s = t.strip_suffix('s').or_else(|| t.strip_suffix('S'))?;
    s.trim()
        .parse::<f32>()
        .ok()
        .map(|n| n * 1000.0)
        .filter(|n| n.is_finite())
}

/// Apply the final (`100%`/`to`) keyframe declarations using the default viewport (`1280x720`).
#[cfg(test)]
pub(super) fn apply_forwards_keyframes(
    style: &mut ComputedStyle,
    keyframes: &KeyframeMap,
    props: Option<&super::custom_props::CustomPropScope>,
    elapsed_ms: Option<f64>,
) {
    apply_forwards_keyframes_with_viewport(
        style,
        keyframes,
        props,
        elapsed_ms,
        crate::layout::Viewport::default(),
    );
}

/// Apply the final (`100%`/`to`) keyframe declarations resolved against `vp`.
#[cfg(test)]
pub(super) fn apply_forwards_keyframes_with_viewport(
    style: &mut ComputedStyle,
    keyframes: &KeyframeMap,
    props: Option<&super::custom_props::CustomPropScope>,
    elapsed_ms: Option<f64>,
    vp: crate::layout::Viewport,
) {
    let Some(spec) = style.animation.as_deref() else {
        return;
    };
    if keyframes.is_empty() || !spec.fills_forwards() {
        return;
    }
    let Some(name) = spec.name.as_deref() else {
        return;
    };
    if elapsed_ms.is_some_and(|ms| ms < f64::from(spec.total_ms())) {
        return;
    }
    let Some(stops) = keyframes.get(name) else {
        return;
    };
    let mut flags = super::types::InheritedFlags {
        lengths: super::units::LengthContext {
            font_size: style.font_size,
            root_font_size: style.root_font_size,
            viewport_width: vp.width,
            viewport_height: vp.height,
        },
        ..super::types::InheritedFlags::default()
    };
    for decl in stops
        .iter()
        .filter(|s| s.offset >= 1.0 - f32::EPSILON)
        .flat_map(|s| &s.declarations)
        .filter(|d| !d.property.starts_with("--"))
    {
        if decl.has_var {
            if let Some(v) = super::custom_props::resolve_var_references(&decl.value, props) {
                super::parser::apply_declaration(style, &mut flags, &decl.property, &v);
            }
        } else {
            super::parser::apply_declaration(style, &mut flags, &decl.property, &decl.value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::types::{Length, Visibility};
    use crate::layout::Viewport;

    #[test]
    fn parses_angular_fade_in_keyframes_and_shorthand() {
        let css = r#"
            @keyframes _ngcontent-abc_fadeIn {
                100% {
                    opacity: 100%;
                    visibility: visible;
                }
            }
        "#;
        let map = parse_keyframes_from_stylesheet(css, &MediaEnv::default());
        let stops = map.get("_ngcontent-abc_fadeIn").expect("keyframes entry");
        assert_eq!(stops.len(), 1);
        assert!((stops[0].offset - 1.0).abs() <= f32::EPSILON);

        let mut style = ComputedStyle {
            opacity: 0.0,
            visibility: Visibility::Hidden,
            ..ComputedStyle::default()
        };
        assert!(apply_animation_declaration(
            &mut style,
            "animation",
            "1s linear forwards 0.5s _ngcontent-abc_fadeIn"
        ));
        let spec = style.animation.as_deref().expect("animation spec");
        assert_eq!(spec.name.as_deref(), Some("_ngcontent-abc_fadeIn"));
        assert!((spec.duration_ms - 1000.0).abs() <= f32::EPSILON);
        assert!((spec.delay_ms - 500.0).abs() <= f32::EPSILON);
        assert_eq!(spec.fill_mode, AnimationFillMode::Forwards);

        // Before completion (1000ms < 1500ms), final frame is not applied.
        apply_forwards_keyframes(&mut style, &map, None, Some(1000.0));
        assert_eq!(style.visibility, Visibility::Hidden);
        assert!((style.opacity - 0.0).abs() <= f32::EPSILON);

        // At completion (1500ms >= 1500ms), final frame is applied.
        apply_forwards_keyframes(&mut style, &map, None, Some(1500.0));
        assert_eq!(style.visibility, Visibility::Visible);
        assert!((style.opacity - 1.0).abs() <= f32::EPSILON);
    }

    #[test]
    fn parses_from_to_and_percentage_stops() {
        let css = r#"
            @keyframes fade {
                from { opacity: 0; }
                50% { opacity: 0.5; }
                to { opacity: 1; visibility: visible; }
            }
        "#;
        let map = parse_keyframes_from_stylesheet(css, &MediaEnv::default());
        let stops = map.get("fade").expect("fade keyframes");
        assert_eq!(stops.len(), 3);
        assert!((stops[0].offset - 0.0).abs() <= f32::EPSILON);
        assert!((stops[1].offset - 0.5).abs() <= f32::EPSILON);
        assert!((stops[2].offset - 1.0).abs() <= f32::EPSILON);
    }

    #[test]
    fn forwards_keyframes_resolve_viewport_units_against_real_viewport() {
        let css = "@keyframes grow { to { width: 50vw; height: 25vh; } }";
        let map = parse_keyframes_from_stylesheet(css, &MediaEnv::default());
        let mut style = ComputedStyle::default();
        assert!(apply_animation_declaration(
            &mut style,
            "animation",
            "0.2s forwards grow"
        ));
        let vp = Viewport {
            width: 800.0,
            height: 600.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        apply_forwards_keyframes_with_viewport(&mut style, &map, None, None, vp);
        assert_eq!(style.width, Length::Vw(50.0));
        assert_eq!(style.height, Length::Vh(25.0));

        let css_calc = "@keyframes calcGrow { to { width: calc(50vw + 10px); } }";
        let map_calc = parse_keyframes_from_stylesheet(css_calc, &MediaEnv::default());
        let mut style_calc = ComputedStyle::default();
        assert!(apply_animation_declaration(
            &mut style_calc,
            "animation",
            "0.2s forwards calcGrow"
        ));
        apply_forwards_keyframes_with_viewport(&mut style_calc, &map_calc, None, None, vp);
        assert_eq!(style_calc.width, Length::Px(410.0));
    }

    #[test]
    fn parses_comma_bearing_animation_timing_functions() {
        let mut style = ComputedStyle::default();
        assert!(apply_animation_declaration(
            &mut style,
            "animation-timing-function",
            "steps(1, end), linear"
        ));
        assert_eq!(
            style.animation.as_deref().map(|s| s.timing_function),
            Some(TimingFunction::Steps(
                1,
                super::super::transitions::StepPosition::End
            ))
        );
        assert!(apply_animation_declaration(
            &mut style,
            "animation-timing-function",
            "cubic-bezier(0, -0.4, 1, -0.4)"
        ));
        assert_eq!(
            style.animation.as_deref().map(|s| s.timing_function),
            Some(TimingFunction::CubicBezier(0.0, -0.4, 1.0, -0.4))
        );
    }

    #[test]
    fn shorthand_assigns_duplicate_keywords_to_name_and_preserves_single_keywords() {
        let dup_cases = [
            ("ease ease", "ease"),
            ("ease linear", "linear"),
            ("infinite infinite", "infinite"),
            ("none forwards", "forwards"),
            ("normal normal", "normal"),
            ("normal reverse", "reverse"),
            ("running running", "running"),
            ("running paused", "paused"),
        ];
        for (input, expected_name) in dup_cases {
            let spec = parse_animation_shorthand(input).expect("spec");
            assert_eq!(spec.name.as_deref(), Some(expected_name), "input={input}");
        }
        let ease_in = parse_animation_shorthand("0s ease-in 0s 1 normal none running none")
            .expect("ease-in roundtrip");
        assert_eq!(ease_in.name, None);
        assert_eq!(ease_in.timing_function, TimingFunction::EaseIn);
        assert!(parse_animation_shorthand("infinite").is_some_and(
            |s| s.name.is_none() && s.iteration_count == AnimationIterationCount::Infinite
        ));
        assert!(
            parse_animation_shorthand("forwards")
                .is_some_and(|s| s.name.is_none() && s.fill_mode == AnimationFillMode::Forwards)
        );
        assert!(
            parse_animation_shorthand("reverse")
                .is_some_and(|s| s.name.is_none() && s.direction == AnimationDirection::Reverse)
        );
        assert!(
            parse_animation_shorthand("paused")
                .is_some_and(|s| s.name.is_none() && s.play_state == AnimationPlayState::Paused)
        );
        assert!(parse_animation_shorthand("none").is_none());
    }
}
