//! Helpers for `@container style()` range queries, axis checks, and layered cascade rollback.

use std::cell::RefCell;

use super::at_rules::MediaEnv;
use super::at_rules_ext::{ContainerSize, cmp_range, split_double_range};
use super::cascade::VarResolveCache;
use super::cascade_decl::{
    CascadeOrigins, apply_container_filters, apply_with_vars, resolves_first,
};
use super::custom_props::CustomPropScope;
use super::property_registry::{PropertyRegistry, PropertySyntax};
use super::types::{Color, ComputedStyle, DeclFlags, Declaration, InheritedFlags, Length};
use super::units::LengthContext;

struct StyleQueryColorCtx {
    is_dark: bool,
    current_color: Option<Color>,
    color_props: Vec<String>,
}

thread_local! {
    static STYLE_QUERY_COLOR_CTX: RefCell<Option<StyleQueryColorCtx>> =
        const { RefCell::new(None) };
}

/// RAII guard restoring the previous thread-local color context on drop.
pub(super) struct StyleQueryColorGuard {
    prev: Option<StyleQueryColorCtx>,
}

impl Drop for StyleQueryColorGuard {
    fn drop(&mut self) {
        let prev = self.prev.take();
        STYLE_QUERY_COLOR_CTX.with(|cell| {
            *cell.borrow_mut() = prev;
        });
    }
}

/// Install the ancestor `color-scheme`, `currentcolor`, and registered `<color>` names
/// for evaluating `@container style(--prop: value)` queries.
pub(super) fn enter_style_query_color_ctx(
    is_dark: bool,
    current_color: Option<Color>,
    registry: &PropertyRegistry,
) -> StyleQueryColorGuard {
    let color_props: Vec<String> = registry
        .iter()
        .filter(|(_, def)| def.syntax == PropertySyntax::Color)
        .map(|(name, _)| name.clone())
        .collect();
    let prev = STYLE_QUERY_COLOR_CTX.with(|cell| {
        cell.borrow_mut().replace(StyleQueryColorCtx {
            is_dark,
            current_color,
            color_props,
        })
    });
    StyleQueryColorGuard { prev }
}

fn colors_equal_in_style_query_ctx(prop_name: &str, actual: &str, expected: &str) -> bool {
    STYLE_QUERY_COLOR_CTX.with(|cell| {
        let borrow = cell.borrow();
        let Some(ctx) = borrow.as_ref() else {
            return false;
        };
        if !ctx.color_props.iter().any(|n| n == prop_name) {
            return false;
        }
        let color_ctx = super::color_spaces::ColorParseContext {
            current_color: ctx.current_color,
            is_dark: ctx.is_dark,
        };
        let Some(a) = super::color_spaces::parse_color_ext_with_context(actual, color_ctx) else {
            return false;
        };
        let Some(b) = super::color_spaces::parse_color_ext_with_context(expected, color_ctx) else {
            return false;
        };
        a == b
    })
}

/// Cascade layer identity tuple `(importance, layer_kind, rank)`.
pub(super) type LayerKey = (u8, u8, usize);

/// Font and line-height metrics used to evaluate `style()` container range queries.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct StyleQueryMetrics {
    pub(super) font_size: f32,
    pub(super) root_font_size: f32,
    pub(super) line_height: f32,
    pub(super) root_line_height: f32,
}

impl Default for StyleQueryMetrics {
    fn default() -> Self {
        Self {
            font_size: 16.0,
            root_font_size: 16.0,
            line_height: 19.2,
            root_line_height: 19.2,
        }
    }
}

/// Return `true` when `size` declares `container-type: inline-size`.
pub(super) fn is_inline_size_only(size: &ContainerSize) -> bool {
    size.container_type.as_deref().is_some_and(|t| {
        t.split_ascii_whitespace()
            .any(|k| k.eq_ignore_ascii_case("inline-size"))
    })
}

/// Return `true` when `name` is a block-axis or aspect container query feature.
pub(super) fn is_block_axis_feature(name: &str) -> bool {
    matches!(
        name,
        "height"
            | "min-height"
            | "max-height"
            | "block-size"
            | "min-block-size"
            | "max-block-size"
            | "orientation"
            | "aspect-ratio"
            | "min-aspect-ratio"
            | "max-aspect-ratio"
    )
}

/// Evaluate a `style(--prop: value)` or `style(--prop)` custom property query.
pub(super) fn eval_style_custom_prop(inner: &str, props: Option<&CustomPropScope>) -> Option<bool> {
    let trimmed = inner.trim();
    if let Some((raw_name, raw_val)) = trimmed.split_once(':') {
        let name = raw_name.trim();
        if !name.starts_with("--") || name.len() <= 2 {
            return None;
        }
        let Some(actual) = props.and_then(|p| p.get(name)).map(str::trim) else {
            return Some(false);
        };
        let expected = raw_val.trim();
        let Some(resolved) = super::custom_props::resolve_var_references(expected, props) else {
            return Some(false);
        };
        let resolved_trimmed = resolved.trim();
        if actual == resolved_trimmed {
            return Some(true);
        }
        return Some(colors_equal_in_style_query_ctx(
            name,
            actual,
            resolved_trimmed,
        ));
    }
    if trimmed.starts_with("--") && trimmed.len() > 2 {
        return Some(props.and_then(|p| p.get(trimmed)).is_some());
    }
    None
}

/// Evaluate a `style(<len> <op> <len>)` or double-range query against `m`.
pub(super) fn eval_style_range(inner: &str, m: StyleQueryMetrics) -> Option<bool> {
    if let Some((l, op1, mid, op2, r)) = split_double_range(inner) {
        let (a, b, c) = (
            parse_style_len(l, m)?,
            parse_style_len(mid, m)?,
            parse_style_len(r, m)?,
        );
        return Some(cmp_range(a, op1, b) && cmp_range(b, op2, c));
    }
    [">=", "<=", ">", "<", "="].into_iter().find_map(|op| {
        let (l, r) = inner.split_once(op)?;
        Some(cmp_range(
            parse_style_len(l, m)?,
            op,
            parse_style_len(r, m)?,
        ))
    })
}

fn parse_style_len(value: &str, m: StyleQueryMetrics) -> Option<f32> {
    let t = value.trim().to_ascii_lowercase();
    let (num, unit) = [
        ("rlh", m.root_line_height),
        ("lh", m.line_height),
        ("rem", m.root_font_size),
        ("em", m.font_size),
        ("px", 1.0),
    ]
    .into_iter()
    .find_map(|(s, mul)| t.strip_suffix(s).map(|n| (n, mul)))
    .unwrap_or((t.as_str(), 1.0));
    let v = num.trim().parse::<f32>().ok()? * unit;
    v.is_finite().then_some(v)
}

/// Compute the ancestor [`ContainerSize`] record for a containment element.
pub(super) fn compute_container_size(
    style: &ComputedStyle,
    env: &MediaEnv,
    containers: &[ContainerSize],
) -> ContainerSize {
    let parent_w = containers.first().map_or(env.viewport_width, |c| c.width);
    let parent_h = containers.first().map_or(env.viewport_height, |c| c.height);
    let width = match style.width {
        Length::Px(px) => px,
        Length::Percent(pct) => parent_w * pct / 100.0,
        Length::Calc { px, pct } => parent_w * pct / 100.0 + px,
        Length::Auto => parent_w,
        other => other
            .resolve_viewport_px(env.viewport_width, env.viewport_height)
            .unwrap_or(parent_w),
    };
    let height = match style.height {
        Length::Px(px) => px,
        Length::Percent(pct) => parent_h * pct / 100.0,
        Length::Calc { px, pct } => parent_h * pct / 100.0 + px,
        Length::Auto => env.viewport_height,
        other => other
            .resolve_viewport_px(env.viewport_width, env.viewport_height)
            .unwrap_or(env.viewport_height),
    };
    ContainerSize {
        name: style.container_name.clone(),
        width,
        height,
        container_type: style.container_type.clone(),
    }
}

/// Apply declarations in two passes (`resolves_first` then the rest) plus container filters.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_two_pass_layered_decls(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    parent_style: &ComputedStyle,
    ua_style: &ComputedStyle,
    ordered_decls: &[(LayerKey, &Declaration)],
    effective_props: Option<&CustomPropScope>,
    containers: &[ContainerSize],
    env: &MediaEnv,
    is_root: bool,
    mut var_cache: Option<&mut VarResolveCache>,
) {
    flags.lengths = LengthContext {
        font_size: parent_style.font_size,
        root_font_size: parent_style.root_font_size,
        viewport_width: env.viewport_width,
        viewport_height: env.viewport_height,
    };
    apply_layered_decls(
        style,
        flags,
        parent_style,
        ua_style,
        ordered_decls,
        effective_props,
        var_cache.as_deref_mut(),
        resolves_first,
    );
    if !flags.font_size_set {
        style.font_size = parent_style.font_size;
        flags.font_size_set = true;
    }
    if is_root {
        style.root_font_size = style.font_size;
    }
    flags.lengths.font_size = style.font_size;
    flags.lengths.root_font_size = style.root_font_size;
    if !flags.direction_set {
        style.direction = parent_style.direction;
    }
    if !flags.writing_mode_set {
        style.writing_mode = parent_style.writing_mode;
    }
    if !flags.color_scheme_set {
        super::color_value::copy_computed_color_key(
            style,
            Some(parent_style),
            "color-scheme",
            None,
        );
    }
    apply_layered_decls(
        style,
        flags,
        parent_style,
        ua_style,
        ordered_decls,
        effective_props,
        var_cache.as_deref_mut(),
        |d| !resolves_first(d),
    );
    if let Some(container) = containers.first() {
        let refs: Vec<&Declaration> = ordered_decls.iter().map(|(_, d)| *d).collect();
        apply_container_filters(style, &refs, effective_props, container, var_cache);
    }
}

/// Apply ordered declarations while tracking previous-layer snapshots for `revert-layer`.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_layered_decls(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    parent: &ComputedStyle,
    ua: &ComputedStyle,
    decls: &[(LayerKey, &Declaration)],
    props: Option<&CustomPropScope>,
    mut var_cache: Option<&mut VarResolveCache>,
    filter: impl Fn(&Declaration) -> bool,
) {
    let any_revert_layer = decls
        .iter()
        .any(|(_, d)| d.flags.has(DeclFlags::IS_REVERT_LAYER));
    let mut cur_layer: Option<LayerKey> = None;
    let mut prev_layer: Option<ComputedStyle> = None;
    for &(layer_key, decl) in decls {
        if !filter(decl) {
            continue;
        }
        if any_revert_layer && cur_layer != Some(layer_key) {
            if cur_layer.is_some() {
                prev_layer = Some(style.clone());
            }
            cur_layer = Some(layer_key);
        }
        let origins = CascadeOrigins {
            parent,
            ua,
            prev_layer: decl
                .flags
                .has(DeclFlags::IS_REVERT_LAYER)
                .then_some(prev_layer.as_ref())
                .flatten(),
        };
        apply_with_vars(
            style,
            flags,
            &origins,
            decl,
            props,
            var_cache.as_deref_mut(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::style_map::FxHashMap;
    use std::sync::Arc;

    #[test]
    fn eval_style_custom_prop_matches_resolved_values_with_whitespace() {
        let mut own = FxHashMap::default();
        own.insert(
            Arc::from("--my-container-var"),
            Some(Arc::from("\n  \"my-default-value\"\n")),
        );
        let scope = CustomPropScope::new(None, own);
        assert_eq!(
            eval_style_custom_prop("--my-container-var: \"my-default-value\"", Some(&scope)),
            Some(true)
        );
        assert_eq!(
            eval_style_custom_prop("--my-container-var: \"other\"", Some(&scope)),
            Some(false)
        );
        assert_eq!(
            eval_style_custom_prop("--missing: \"my-default-value\"", Some(&scope)),
            Some(false)
        );
        assert_eq!(
            eval_style_custom_prop("--my-container-var", Some(&scope)),
            Some(true)
        );
    }

    #[test]
    fn eval_style_custom_prop_resolves_registered_light_dark_color() {
        let mut reg = PropertyRegistry::new();
        assert!(reg.parse_and_register(
            "--color",
            r#"syntax: "<color>"; inherits: true; initial-value: light-dark(white, black);"#
        ));
        let mut own = FxHashMap::default();
        own.insert(
            Arc::from("--color"),
            Some(Arc::from("light-dark(white, black)")),
        );
        own.insert(
            Arc::from("--unreg"),
            Some(Arc::from("light-dark(white, black)")),
        );
        let scope = CustomPropScope::new(None, own);

        {
            let _g = enter_style_query_color_ctx(false, None, &reg);
            assert_eq!(
                eval_style_custom_prop("--color: white", Some(&scope)),
                Some(true)
            );
            assert_eq!(
                eval_style_custom_prop("--color: black", Some(&scope)),
                Some(false)
            );
            assert_eq!(
                eval_style_custom_prop("--unreg: white", Some(&scope)),
                Some(false)
            );
        }
        {
            let _g = enter_style_query_color_ctx(true, None, &reg);
            assert_eq!(
                eval_style_custom_prop("--color: black", Some(&scope)),
                Some(true)
            );
            assert_eq!(
                eval_style_custom_prop("--color: white", Some(&scope)),
                Some(false)
            );
            assert_eq!(
                eval_style_custom_prop("--color: rgb(0, 0, 0)", Some(&scope)),
                Some(true)
            );
        }
    }
}
