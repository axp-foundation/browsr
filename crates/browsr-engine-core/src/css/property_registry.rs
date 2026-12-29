//! CSS `@property` custom property registration, syntax validation, and inheritance control.

use std::sync::Arc;

use super::style_map::FxHashMap;

/// Supported CSS `@property` `syntax` descriptors.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PropertySyntax {
    /// Universal syntax (`"*"`) accepting any non-empty token stream.
    #[default]
    Universal,
    /// Color syntax (`"<color>"`).
    Color,
    /// Length syntax (`"<length>"`).
    Length,
    /// Number syntax (`"<number>"`).
    Number,
    /// Percentage syntax (`"<percentage>"`).
    Percentage,
    /// Integer syntax (`"<integer>"`).
    Integer,
    /// Angle syntax (`"<angle>"`).
    Angle,
}

/// Registered `@property --name` definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredProperty {
    /// Custom property name (starts with `--`).
    pub name: String,
    /// Declared typed syntax descriptor.
    pub syntax: PropertySyntax,
    /// Whether this custom property inherits from parent elements.
    pub inherits: bool,
    /// Optional initial value used as fallback when unset or invalid.
    pub initial_value: Option<String>,
    /// Cascade layer rank (`None` means unlayered, which beats any layered definition).
    pub layer_rank: Option<usize>,
}

fn layer_precedence_ge(incoming: Option<usize>, existing: Option<usize>) -> bool {
    match (incoming, existing) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(a), Some(b)) => a >= b,
    }
}

/// Registry of `@property --name` rules parsed within a stylesheet cascade.
#[derive(Debug, Default, Clone)]
pub struct PropertyRegistry {
    props: FxHashMap<String, RegisteredProperty>,
    non_inherited: Vec<(Arc<str>, Option<Arc<str>>)>,
    with_initial: Vec<(Arc<str>, Arc<str>)>,
}

impl PropertyRegistry {
    /// Create an empty `@property` registry.
    #[must_use]
    pub fn new() -> Self {
        Self {
            props: FxHashMap::default(),
            non_inherited: Vec::new(),
            with_initial: Vec::new(),
        }
    }

    /// Parse an `@property` prelude (`--name`) and declaration block, registering it if valid.
    pub fn parse_and_register(&mut self, prelude: &str, block: &str) -> bool {
        self.parse_and_register_in_layer(prelude, block, None)
    }

    /// Parse an `@property` rule in `layer_rank`, overwriting only when precedence is >= existing.
    pub fn parse_and_register_in_layer(
        &mut self,
        prelude: &str,
        block: &str,
        layer_rank: Option<usize>,
    ) -> bool {
        let name = prelude.trim();
        if !name.starts_with("--") || name.len() <= 2 {
            return false;
        }
        let mut syntax = PropertySyntax::Universal;
        let mut inherits: Option<bool> = None;
        let mut initial_value: Option<String> = None;

        for raw_decl in crate::css::split_declarations(block) {
            let decl = raw_decl.trim();
            let Some((raw_prop, raw_val)) = decl.split_once(':') else {
                continue;
            };
            let prop = raw_prop.trim().to_ascii_lowercase();
            let val = raw_val.trim();
            match prop.as_str() {
                "syntax" => {
                    let Some(parsed) = parse_syntax_descriptor(val) else {
                        return false;
                    };
                    syntax = parsed;
                }
                "inherits" => {
                    if val.eq_ignore_ascii_case("true") {
                        inherits = Some(true);
                    } else if val.eq_ignore_ascii_case("false") {
                        inherits = Some(false);
                    } else {
                        return false;
                    }
                }
                "initial-value" => {
                    initial_value = Some(val.to_owned());
                }
                _ => {}
            }
        }

        let Some(inherits) = inherits else {
            return false;
        };
        if let Some(ref init) = initial_value
            && !validate_syntax_value(syntax, init)
        {
            return false;
        }

        let incoming = RegisteredProperty {
            name: name.to_owned(),
            syntax,
            inherits,
            initial_value,
            layer_rank,
        };
        if self.insert_with_precedence(incoming) {
            self.rebuild_indices();
        }
        true
    }

    fn insert_with_precedence(&mut self, incoming: RegisteredProperty) -> bool {
        let should_replace = match self.props.get(&incoming.name) {
            None => true,
            Some(existing) => layer_precedence_ge(incoming.layer_rank, existing.layer_rank),
        };
        if should_replace {
            self.props.insert(incoming.name.clone(), incoming);
            true
        } else {
            false
        }
    }

    /// Look up a registered custom property definition by name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&RegisteredProperty> {
        self.props.get(name)
    }

    /// Return `true` if no custom properties are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.props.is_empty()
    }

    /// Iterate over all registered custom property definitions.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &RegisteredProperty)> {
        self.props.iter()
    }

    /// Merge all definitions from `other` into `self` honoring cascade layer precedence.
    pub(crate) fn merge_from(&mut self, other: &Self, rank_map: &[usize]) {
        if other.props.is_empty() {
            return;
        }
        let mut changed = false;
        for def in other.props.values() {
            let mut mapped = def.clone();
            mapped.layer_rank = def.layer_rank.and_then(|r| rank_map.get(r).copied());
            changed |= self.insert_with_precedence(mapped);
        }
        if changed {
            self.rebuild_indices();
        }
    }

    pub(super) fn non_inherited(&self) -> &[(Arc<str>, Option<Arc<str>>)] {
        &self.non_inherited
    }

    pub(super) fn with_initial(&self) -> &[(Arc<str>, Arc<str>)] {
        &self.with_initial
    }

    fn rebuild_indices(&mut self) {
        self.non_inherited.clear();
        self.with_initial.clear();
        for (name, def) in &self.props {
            let arc_name: Arc<str> = Arc::from(name.as_str());
            let arc_init = def.initial_value.as_deref().map(Arc::from);
            if !def.inherits {
                self.non_inherited
                    .push((Arc::clone(&arc_name), arc_init.clone()));
            }
            if let Some(init) = arc_init {
                self.with_initial.push((arc_name, init));
            }
        }
    }
}

/// Check whether `value` matches `syntax`.
#[must_use]
pub fn validate_syntax_value(syntax: PropertySyntax, value: &str) -> bool {
    let v = value.trim();
    if v.is_empty() {
        return false;
    }
    match syntax {
        PropertySyntax::Universal => true,
        PropertySyntax::Color => is_valid_color_token(v),
        PropertySyntax::Length => is_valid_length_token(v),
        PropertySyntax::Number => v.parse::<f32>().is_ok_and(f32::is_finite),
        PropertySyntax::Percentage => v
            .strip_suffix('%')
            .is_some_and(|n| n.trim().parse::<f32>().is_ok_and(f32::is_finite)),
        PropertySyntax::Integer => v.parse::<i64>().is_ok(),
        PropertySyntax::Angle => is_valid_angle_token(v),
    }
}

fn parse_syntax_descriptor(raw: &str) -> Option<PropertySyntax> {
    let trimmed = raw.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })?
        .trim()
        .to_ascii_lowercase();
    match unquoted.as_str() {
        "*" => Some(PropertySyntax::Universal),
        "<color>" => Some(PropertySyntax::Color),
        "<length>" => Some(PropertySyntax::Length),
        "<number>" => Some(PropertySyntax::Number),
        "<percentage>" => Some(PropertySyntax::Percentage),
        "<integer>" => Some(PropertySyntax::Integer),
        "<angle>" => Some(PropertySyntax::Angle),
        _ => None,
    }
}

fn is_valid_angle_token(v: &str) -> bool {
    let lower = v.to_ascii_lowercase();
    if lower == "0" {
        return true;
    }
    for unit in ["deg", "rad", "grad", "turn"] {
        if let Some(num) = lower.strip_suffix(unit) {
            return num.trim().parse::<f32>().is_ok_and(f32::is_finite);
        }
    }
    false
}

fn is_valid_length_token(v: &str) -> bool {
    let lower = v.to_ascii_lowercase();
    if lower == "0" {
        return true;
    }
    for unit in [
        "px", "rem", "em", "vw", "vh", "vmin", "vmax", "ch", "ex", "cm", "mm", "in", "pt",
    ] {
        if let Some(num) = lower.strip_suffix(unit) {
            return num.trim().parse::<f32>().is_ok_and(f32::is_finite);
        }
    }
    false
}

fn is_valid_color_token(v: &str) -> bool {
    let trimmed = v.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.eq_ignore_ascii_case("currentcolor") {
        return true;
    }
    super::color::parse_color_with_current(
        trimmed,
        Some(super::types::Color {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        }),
    )
    .is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_and_validates_typed_custom_properties() {
        let mut reg = PropertyRegistry::new();
        assert!(reg.parse_and_register(
            "--accent",
            r#"syntax: "<color>"; inherits: false; initial-value: #ff0000;"#
        ));
        assert!(reg.parse_and_register(
            "--gap",
            r#"syntax: "<length>"; inherits: true; initial-value: 12px;"#
        ));
        assert!(reg.parse_and_register(
            "--ratio",
            r#"syntax: "<number>"; inherits: false; initial-value: 1.5;"#
        ));
        assert!(reg.parse_and_register(
            "--progress",
            r#"syntax: "<percentage>"; inherits: false; initial-value: 50%;"#
        ));
        assert!(reg.parse_and_register(
            "--count",
            r#"syntax: "<integer>"; inherits: false; initial-value: 3;"#
        ));

        let accent = reg.get("--accent").expect("accent");
        assert_eq!(accent.syntax, PropertySyntax::Color);
        assert!(!accent.inherits);
        assert_eq!(accent.initial_value.as_deref(), Some("#ff0000"));

        assert!(validate_syntax_value(PropertySyntax::Color, "blue"));
        assert!(!validate_syntax_value(PropertySyntax::Color, "12px"));
        assert!(validate_syntax_value(PropertySyntax::Length, "2rem"));
        assert!(!validate_syntax_value(PropertySyntax::Length, "red"));
        assert!(validate_syntax_value(PropertySyntax::Integer, "42"));
        assert!(!validate_syntax_value(PropertySyntax::Integer, "3.14"));
        assert!(validate_syntax_value(PropertySyntax::Percentage, "75%"));
        assert!(!validate_syntax_value(PropertySyntax::Percentage, "75"));
        assert!(reg.parse_and_register(
            "--my-angle",
            r#"syntax: "<angle>"; inherits: false; initial-value: 0deg;"#
        ));
        assert_eq!(
            reg.get("--my-angle").map(|p| p.syntax),
            Some(PropertySyntax::Angle)
        );
        assert!(validate_syntax_value(PropertySyntax::Angle, "180deg"));
        assert!(validate_syntax_value(PropertySyntax::Angle, "1.5rad"));
        assert!(validate_syntax_value(PropertySyntax::Angle, "0.25turn"));
        assert!(!validate_syntax_value(PropertySyntax::Angle, "12px"));

        // Invalid initial-value for declared syntax is rejected.
        assert!(!reg.parse_and_register(
            "--bad",
            r#"syntax: "<integer>"; inherits: false; initial-value: nope;"#
        ));
    }

    #[test]
    fn accepts_full_named_color_palette_for_color_syntax() {
        let mut reg = PropertyRegistry::new();
        assert!(reg.parse_and_register(
            "--c1",
            r#"syntax: "<color>"; inherits: false; initial-value: lightgreen;"#
        ));
        assert!(reg.parse_and_register(
            "--c2",
            r#"syntax: "<color>"; inherits: true; initial-value: tomato;"#
        ));
        assert!(validate_syntax_value(PropertySyntax::Color, "lightgreen"));
        assert!(validate_syntax_value(PropertySyntax::Color, "tomato"));
        assert!(validate_syntax_value(PropertySyntax::Color, "currentcolor"));
        assert!(validate_syntax_value(
            PropertySyntax::Color,
            "rebeccapurple"
        ));
        assert!(!validate_syntax_value(PropertySyntax::Color, "notacolor"));
    }
}
