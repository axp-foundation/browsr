//! CSS Box Alignment values shared by `align-*` and `justify-*`.

/// Alignment keyword of an `align-*` or `justify-*` property.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum AlignKeyword {
    /// `auto`: use the container's `align-items` or `justify-items`.
    Auto,
    /// `normal`: the default behavior of the layout mode.
    #[default]
    Normal,
    /// `stretch`.
    Stretch,
    /// `start`, and `left` in left-to-right horizontal text.
    Start,
    /// `end`, and `right` in left-to-right horizontal text.
    End,
    /// `flex-start`.
    FlexStart,
    /// `flex-end`.
    FlexEnd,
    /// `self-start`.
    SelfStart,
    /// `self-end`.
    SelfEnd,
    /// `center`.
    Center,
    /// `baseline` and `first baseline`.
    Baseline,
    /// `last baseline`.
    LastBaseline,
    /// `space-between`.
    SpaceBetween,
    /// `space-around`.
    SpaceAround,
    /// `space-evenly`.
    SpaceEvenly,
    /// `left`.
    Left,
    /// `right`.
    Right,
}

/// Which alignment property a value belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AlignProperty {
    AlignContent,
    JustifyContent,
    AlignItems,
    JustifyItems,
    AlignSelf,
    JustifySelf,
}

/// Alignment value with its overflow safety.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Alignment {
    /// Requested position or distribution.
    pub keyword: AlignKeyword,
    /// `true` for `safe`, `false` for `unsafe`, `None` when not specified.
    pub safe: Option<bool>,
}

const KEYWORDS: &[(&str, AlignKeyword)] = &[
    ("auto", AlignKeyword::Auto),
    ("normal", AlignKeyword::Normal),
    ("stretch", AlignKeyword::Stretch),
    ("start", AlignKeyword::Start),
    ("end", AlignKeyword::End),
    ("flex-start", AlignKeyword::FlexStart),
    ("flex-end", AlignKeyword::FlexEnd),
    ("self-start", AlignKeyword::SelfStart),
    ("self-end", AlignKeyword::SelfEnd),
    ("center", AlignKeyword::Center),
    ("baseline", AlignKeyword::Baseline),
    ("last baseline", AlignKeyword::LastBaseline),
    ("space-between", AlignKeyword::SpaceBetween),
    ("space-around", AlignKeyword::SpaceAround),
    ("space-evenly", AlignKeyword::SpaceEvenly),
    ("left", AlignKeyword::Left),
    ("right", AlignKeyword::Right),
];

impl Alignment {
    /// Create an alignment without explicit overflow safety.
    #[must_use]
    pub const fn new(keyword: AlignKeyword) -> Self {
        Self {
            keyword,
            safe: None,
        }
    }

    /// Parse the lowercase value of `property`, or return `None` when it is invalid.
    pub(super) fn parse(value: &str, property: AlignProperty) -> Option<Self> {
        let mut tokens = value.split_ascii_whitespace().peekable();
        let safe = match tokens.peek() {
            Some(&"safe") => Some(true),
            Some(&"unsafe") => Some(false),
            _ => None,
        };
        if safe.is_some() {
            let _ = tokens.next();
        }
        let first = tokens.next()?;
        let name = match (first, tokens.next()) {
            ("first", Some("baseline")) => "baseline",
            ("last", Some("baseline")) => "last baseline",
            ("flow-start", None) => "start",
            ("flow-end", None) => "end",
            (name, None) => name,
            _ => return None,
        };
        if tokens.next().is_some() {
            return None;
        }
        let keyword = KEYWORDS
            .iter()
            .find_map(|&(text, keyword)| (text == name).then_some(keyword))?;
        let valid = keyword.is_valid_for(property)
            && (safe.is_none() || keyword.is_position() || keyword == AlignKeyword::Normal);
        valid.then_some(Self { keyword, safe })
    }

    /// Return the CSS computed text of this value.
    #[must_use]
    pub fn to_css(self) -> String {
        let name = match self.keyword {
            AlignKeyword::FlexStart => "flow-start",
            AlignKeyword::FlexEnd => "flow-end",
            _ => KEYWORDS
                .iter()
                .find_map(|&(text, keyword)| (keyword == self.keyword).then_some(text))
                .unwrap_or("normal"),
        };
        match self.safe {
            Some(true) => format!("safe {name}"),
            Some(false) => format!("unsafe {name}"),
            None => name.to_owned(),
        }
    }
}

impl AlignKeyword {
    fn is_position(self) -> bool {
        matches!(
            self,
            Self::Start
                | Self::End
                | Self::FlexStart
                | Self::FlexEnd
                | Self::SelfStart
                | Self::SelfEnd
                | Self::Center
                | Self::Left
                | Self::Right
        )
    }

    fn is_valid_for(self, property: AlignProperty) -> bool {
        use AlignProperty::{AlignContent, AlignSelf, JustifyContent, JustifyItems, JustifySelf};
        let is_content = matches!(property, AlignContent | JustifyContent);
        match self {
            Self::Auto => matches!(property, AlignSelf | JustifySelf),
            Self::Normal
            | Self::Stretch
            | Self::Start
            | Self::End
            | Self::FlexStart
            | Self::FlexEnd
            | Self::Center => true,
            Self::SelfStart | Self::SelfEnd => !is_content,
            Self::Baseline | Self::LastBaseline => property != JustifyContent,
            Self::SpaceBetween | Self::SpaceAround | Self::SpaceEvenly => is_content,
            Self::Left | Self::Right => {
                matches!(property, JustifyContent | JustifyItems | JustifySelf)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_valid_only_for_their_property() {
        let ok = |value, property| Alignment::parse(value, property).map(Alignment::to_css);
        assert_eq!(
            ok("center", AlignProperty::AlignSelf).as_deref(),
            Some("center")
        );
        assert_eq!(
            ok("safe end", AlignProperty::JustifyContent).as_deref(),
            Some("safe end")
        );
        assert_eq!(
            ok("first baseline", AlignProperty::AlignItems).as_deref(),
            Some("baseline")
        );
        assert_eq!(ok("auto", AlignProperty::AlignItems), None);
        assert_eq!(ok("left", AlignProperty::AlignSelf), None);
        assert_eq!(ok("space-between", AlignProperty::AlignItems), None);
        assert_eq!(ok("safe stretch", AlignProperty::AlignSelf), None);
        assert_eq!(ok("center center", AlignProperty::AlignSelf), None);
        assert_eq!(
            ok("flex-start", AlignProperty::JustifySelf).as_deref(),
            Some("flow-start")
        );
        assert_eq!(
            ok("flex-end", AlignProperty::JustifySelf).as_deref(),
            Some("flow-end")
        );
        assert_eq!(
            ok("safe flex-end", AlignProperty::JustifyContent).as_deref(),
            Some("safe flow-end")
        );
        assert_eq!(
            ok("unsafe flex-start", AlignProperty::JustifyContent).as_deref(),
            Some("unsafe flow-start")
        );
    }
}
