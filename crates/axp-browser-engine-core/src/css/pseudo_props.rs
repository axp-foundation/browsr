//! CSS pseudo-element kinds, generated `content`, counters, `list-style`, and `quotes`.

use std::fmt::Write as _;
use std::hash::{Hash, Hasher};

use cssparser::{ParseError, Parser, Token};

use super::background_props::BackgroundImage;
use super::background_props_fmt::format_single_background_image;
use super::background_props_parse::parse_list_style_image;

/// Supported CSS pseudo-element targets for style rules and generated content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PseudoElementKind {
    /// `::before` / `:before` generated inline box before element content.
    Before,
    /// `::after` / `:after` generated inline box after element content.
    After,
    /// `::marker` list item marker box.
    Marker,
    /// `::placeholder` form control placeholder text.
    Placeholder,
    /// `::first-line` / `:first-line` first formatted line of a block container.
    FirstLine,
    /// `::selection` highlighted text range.
    Selection,
}

impl PseudoElementKind {
    /// Parse a pseudo-element name without leading colons (ASCII case-insensitive).
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "before" => Some(Self::Before),
            "after" => Some(Self::After),
            "marker" => Some(Self::Marker),
            "placeholder" => Some(Self::Placeholder),
            "first-line" => Some(Self::FirstLine),
            "selection" => Some(Self::Selection),
            _ => None,
        }
    }

    /// Parse legacy CSS2 single-colon pseudo-element syntax (`:before`, `:after`, `:first-line`).
    #[must_use]
    pub fn parse_legacy_single_colon(name: &str) -> Option<Self> {
        Self::parse(name).filter(|k| matches!(k, Self::Before | Self::After | Self::FirstLine))
    }

    /// Canonical double-colon CSSOM serialization string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Before => "::before",
            Self::After => "::after",
            Self::Marker => "::marker",
            Self::Placeholder => "::placeholder",
            Self::FirstLine => "::first-line",
            Self::Selection => "::selection",
        }
    }

    /// Lowercase pseudo-element identifier without leading colons.
    #[must_use]
    pub fn name(self) -> &'static str {
        self.as_str().trim_start_matches(':')
    }

    /// Return `true` when this pseudo-element accepts generated `content`.
    #[must_use]
    pub const fn supports_generated_content(self) -> bool {
        matches!(self, Self::Before | Self::After | Self::Marker)
    }

    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }
    /// Compare using bit equality.
    #[must_use]
    pub fn eq_bits(&self, other: &Self) -> bool {
        *self == *other
    }
}

/// CSS `list-style-type` and counter style identifier.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub enum ListStyleType {
    /// Filled circular bullet (`disc`).
    #[default]
    Disc,
    /// Hollow circular bullet (`circle`).
    Circle,
    /// Filled square bullet (`square`).
    Square,
    /// Western Arabic decimal numerals (`decimal`).
    Decimal,
    /// Zero-padded decimal numerals (`decimal-leading-zero`).
    DecimalLeadingZero,
    /// Lowercase ASCII alphabetic numerals (`lower-alpha` / `lower-latin`).
    LowerAlpha,
    /// Uppercase ASCII alphabetic numerals (`upper-alpha` / `upper-latin`).
    UpperAlpha,
    /// Lowercase Roman numerals (`lower-roman`).
    LowerRoman,
    /// Uppercase Roman numerals (`upper-roman`).
    UpperRoman,
    /// No marker or empty counter string (`none`).
    None,
    /// Custom literal marker string.
    String(String),
}

impl ListStyleType {
    /// Parse a CSS `list-style-type` value (keyword or quoted string).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let mut parser = Parser::new(raw);
        let ty = match parser.next().ok()? {
            Token::Ident(name) => Self::parse_counter_style(name)?,
            Token::QuotedString(s) => Self::String(s.to_string()),
            _ => return None,
        };
        parser.is_exhausted().then_some(ty)
    }

    /// Parse a counter style keyword accepted in `counter()`/`counters()` (no custom string).
    #[must_use]
    pub fn parse_counter_style(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "disc" => Some(Self::Disc),
            "circle" => Some(Self::Circle),
            "square" => Some(Self::Square),
            "decimal" => Some(Self::Decimal),
            "decimal-leading-zero" => Some(Self::DecimalLeadingZero),
            "lower-alpha" | "lower-latin" => Some(Self::LowerAlpha),
            "upper-alpha" | "upper-latin" => Some(Self::UpperAlpha),
            "lower-roman" => Some(Self::LowerRoman),
            "upper-roman" => Some(Self::UpperRoman),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    /// Return `true` for symbolic glyph markers (`disc`, `circle`, `square`).
    #[must_use]
    pub const fn is_symbolic(&self) -> bool {
        matches!(self, Self::Disc | Self::Circle | Self::Square)
    }

    /// Serialize to canonical CSSOM form.
    #[must_use]
    pub fn to_css(&self) -> String {
        match self {
            Self::Disc => "disc".to_owned(),
            Self::Circle => "circle".to_owned(),
            Self::Square => "square".to_owned(),
            Self::Decimal => "decimal".to_owned(),
            Self::DecimalLeadingZero => "decimal-leading-zero".to_owned(),
            Self::LowerAlpha => "lower-alpha".to_owned(),
            Self::UpperAlpha => "upper-alpha".to_owned(),
            Self::LowerRoman => "lower-roman".to_owned(),
            Self::UpperRoman => "upper-roman".to_owned(),
            Self::None => "none".to_owned(),
            Self::String(s) => format_css_string(s),
        }
    }

    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }
    /// Compare using bit equality.
    #[must_use]
    pub fn eq_bits(&self, other: &Self) -> bool {
        self == other
    }
}

/// CSS `list-style-position` marker placement mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ListStylePosition {
    /// Marker is placed inside the principal box's first line.
    Inside,
    /// Marker is placed outside the principal box.
    #[default]
    Outside,
}

impl ListStylePosition {
    /// Parse a CSS `list-style-position` keyword.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "inside" => Some(Self::Inside),
            "outside" => Some(Self::Outside),
            _ => None,
        }
    }

    /// Canonical CSSOM serialization string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inside => "inside",
            Self::Outside => "outside",
        }
    }
    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }
    /// Compare using bit equality.
    #[must_use]
    pub fn eq_bits(&self, other: &Self) -> bool {
        *self == *other
    }
}

/// Parsed CSS `list-style` shorthand (`list-style-type`, `list-style-position`, `list-style-image`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedListStyle {
    /// Marker style type (`disc` by default).
    pub list_type: ListStyleType,
    /// Marker position (`outside` by default).
    pub position: ListStylePosition,
    /// Marker image (`none` by default).
    pub image: BackgroundImage,
}

impl ParsedListStyle {
    /// Parse a CSS `list-style` shorthand with CSS Lists Level 3 `none` disambiguation.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let mut parser = Parser::new(raw);
        let mut list_type: Option<ListStyleType> = None;
        let mut position: Option<ListStylePosition> = None;
        let mut image: Option<BackgroundImage> = None;
        let mut none_count = 0u8;

        while let Ok(tok) = parser.next() {
            match tok {
                Token::Ident(kw) if kw.eq_ignore_ascii_case("none") => {
                    none_count = none_count.saturating_add(1);
                }
                Token::Ident(kw) => {
                    let ok = ListStylePosition::parse(kw)
                        .map(|p| set_once(&mut position, p))
                        .or_else(|| {
                            ListStyleType::parse_counter_style(kw)
                                .map(|t| set_once(&mut list_type, t))
                        })
                        .unwrap_or(false);
                    if !ok {
                        return None;
                    }
                }
                Token::QuotedString(s) => {
                    if !set_once(&mut list_type, ListStyleType::String(s.to_string())) {
                        return None;
                    }
                }
                Token::UnquotedUrl(u) => {
                    if !set_once(&mut image, BackgroundImage::Url(u.to_string())) {
                        return None;
                    }
                }
                Token::Function(name) => {
                    let fn_name = name.to_string();
                    let inner = consume_nested_slice(&mut parser)?;
                    if !set_once(
                        &mut image,
                        parse_list_style_image(&format!("{fn_name}({inner})"))?,
                    ) {
                        return None;
                    }
                }
                _ => return None,
            }
        }

        resolve_list_style_parts(list_type, position, image, none_count)
    }

    /// Serialize to CSSOM form.
    #[must_use]
    pub fn to_css(&self) -> String {
        format_list_style(&self.list_type, self.position, &self.image)
    }
    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.list_type.hash_into(h);
        self.position.hash_into(h);
        self.image.hash_into(h);
    }
    /// Compare using bit equality.
    #[must_use]
    pub fn eq_bits(&self, other: &Self) -> bool {
        self.list_type == other.list_type
            && self.position == other.position
            && self.image == other.image
    }
}

/// Format CSS `list-style` shorthand components in CSSOM order.
#[must_use]
pub fn format_list_style(
    list_type: &ListStyleType,
    position: ListStylePosition,
    image: &BackgroundImage,
) -> String {
    format!(
        "{} {} {}",
        position.as_str(),
        format_single_background_image(image),
        list_type.to_css()
    )
}

/// One entry in CSS `counter-reset`, `counter-increment`, or `counter-set`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CounterOp {
    /// Counter identifier (`<custom-ident>`).
    pub name: String,
    /// Target or delta integer value.
    pub value: i32,
}

impl CounterOp {
    /// Parse `counter-reset` (`none` or `<custom-ident> <integer>?` list, default `0`).
    #[must_use]
    pub fn parse_reset(raw: &str) -> Option<Vec<Self>> {
        parse_counter_ops(raw, 0)
    }
    /// Parse `counter-increment` (`none` or `<custom-ident> <integer>?` list, default `1`).
    #[must_use]
    pub fn parse_increment(raw: &str) -> Option<Vec<Self>> {
        parse_counter_ops(raw, 1)
    }
    /// Parse `counter-set` (`none` or `<custom-ident> <integer>?` list, default `0`).
    #[must_use]
    pub fn parse_set(raw: &str) -> Option<Vec<Self>> {
        parse_counter_ops(raw, 0)
    }
    /// Serialize a counter operation list (`"none"` when empty).
    #[must_use]
    pub fn format_list(ops: &[Self]) -> String {
        if ops.is_empty() {
            return "none".to_owned();
        }
        ops.iter()
            .map(|op| format!("{} {}", op.name, op.value))
            .collect::<Vec<_>>()
            .join(" ")
    }
    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }
    /// Compare using bit equality.
    #[must_use]
    pub fn eq_bits(&self, other: &Self) -> bool {
        self == other
    }
}

/// Hash a slice of [`CounterOp`] entries into `h`.
pub fn hash_counter_ops<H: Hasher>(ops: &[CounterOp], h: &mut H) {
    ops.len().hash(h);
    for op in ops {
        op.hash_into(h);
    }
}

/// Compare two [`CounterOp`] slices using bit equality.
#[must_use]
pub fn counter_ops_eq_bits(a: &[CounterOp], b: &[CounterOp]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.eq_bits(y))
}

/// One generated item inside a CSS `content` list.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ContentItem {
    /// Literal quoted string.
    String(String),
    /// Attribute lookup `attr(name)`.
    Attr(String),
    /// Innermost counter evaluation `counter(name[, style])`.
    Counter {
        /// Counter identifier.
        name: String,
        /// Formatting style (`decimal` by default).
        style: ListStyleType,
    },
    /// Nested counter join `counters(name, separator[, style])`.
    Counters {
        /// Counter identifier.
        name: String,
        /// Separator string placed between nested values.
        separator: String,
        /// Formatting style (`decimal` by default).
        style: ListStyleType,
    },
    /// Emit opening quote for current depth and increment depth.
    OpenQuote,
    /// Decrement quote depth (when `> 0`) and emit closing quote.
    CloseQuote,
    /// Increment quote depth without emitting text.
    NoOpenQuote,
    /// Decrement quote depth (when `> 0`) without emitting text.
    NoCloseQuote,
}

impl ContentItem {
    /// Serialize one `content` item to canonical CSSOM form.
    #[must_use]
    pub fn to_css(&self) -> String {
        match self {
            Self::String(s) => format_css_string(s),
            Self::Attr(name) => format!("attr({name})"),
            Self::Counter { name, style } => {
                let s = (*style != ListStyleType::Decimal).then(|| style.to_css());
                s.map_or_else(
                    || format!("counter({name})"),
                    |v| format!("counter({name}, {v})"),
                )
            }
            Self::Counters {
                name,
                separator,
                style,
            } => {
                let sep = format_css_string(separator);
                let s = (*style != ListStyleType::Decimal).then(|| style.to_css());
                s.map_or_else(
                    || format!("counters({name}, {sep})"),
                    |v| format!("counters({name}, {sep}, {v})"),
                )
            }
            Self::OpenQuote => "open-quote".to_owned(),
            Self::CloseQuote => "close-quote".to_owned(),
            Self::NoOpenQuote => "no-open-quote".to_owned(),
            Self::NoCloseQuote => "no-close-quote".to_owned(),
        }
    }

    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }
    /// Compare using bit equality.
    #[must_use]
    pub fn eq_bits(&self, other: &Self) -> bool {
        self == other
    }
}

/// CSS `content` property value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub enum ContentValue {
    /// Initial value (`normal`).
    #[default]
    Normal,
    /// Suppress generated box (`none`).
    None,
    /// Non-empty sequence of generated content items.
    Items(Vec<ContentItem>),
}

impl ContentValue {
    /// Parse a CSS `content` declaration value.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let mut parser = Parser::new(raw);
        let first = parser.next().ok()?;
        if let Token::Ident(kw) = first {
            if kw.eq_ignore_ascii_case("normal") {
                return parser.is_exhausted().then_some(Self::Normal);
            }
            if kw.eq_ignore_ascii_case("none") {
                return parser.is_exhausted().then_some(Self::None);
            }
        }

        let mut items = Vec::new();
        let mut parser = Parser::new(raw);
        while let Some(item) = parse_next_content_item(&mut parser)? {
            items.push(item);
        }
        (!items.is_empty()).then_some(Self::Items(items))
    }

    /// Serialize to canonical CSSOM form.
    #[must_use]
    pub fn to_css(&self) -> String {
        match self {
            Self::Normal => "normal".to_owned(),
            Self::None => "none".to_owned(),
            Self::Items(items) => items
                .iter()
                .map(ContentItem::to_css)
                .collect::<Vec<_>>()
                .join(" "),
        }
    }

    /// Return `true` when generated content ends with a collapsible ASCII whitespace char.
    #[must_use]
    pub fn ends_with_collapsible_ws(&self) -> bool {
        let Self::Items(items) = self else {
            return false;
        };
        for item in items.iter().rev() {
            match item {
                ContentItem::String(s) if s.is_empty() => continue,
                ContentItem::String(s) => {
                    return s
                        .chars()
                        .next_back()
                        .is_some_and(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{000c}'));
                }
                _ => return false,
            }
        }
        false
    }

    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }

    /// Compare using bit equality.
    #[must_use]
    pub fn eq_bits(&self, other: &Self) -> bool {
        self == other
    }
}

/// CSS `quotes` property specification.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub enum QuotesSpec {
    /// Language-appropriate default typographic quotes (`auto`).
    #[default]
    Auto,
    /// Disable quote characters while still tracking quote nesting depth (`none`).
    None,
    /// Non-empty list of `(open, close)` string pairs by nesting depth.
    Pairs(Vec<(String, String)>),
}

impl QuotesSpec {
    /// Parse a CSS `quotes` declaration value.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let mut parser = Parser::new(raw);
        let mut pairs = Vec::new();
        let mut open: Option<String> = None;
        while let Ok(tok) = parser.next() {
            match tok {
                Token::Ident(kw) if pairs.is_empty() && open.is_none() => {
                    let spec = if kw.eq_ignore_ascii_case("auto") {
                        Self::Auto
                    } else if kw.eq_ignore_ascii_case("none") {
                        Self::None
                    } else {
                        return None;
                    };
                    return parser.is_exhausted().then_some(spec);
                }
                Token::QuotedString(s) => match open.take() {
                    Some(o) => pairs.push((o, s.to_string())),
                    None => open = Some(s.to_string()),
                },
                _ => return None,
            }
        }
        (open.is_none() && !pairs.is_empty()).then_some(Self::Pairs(pairs))
    }

    /// Return the `(open, close)` quote strings for the given 0-based nesting `depth`.
    #[must_use]
    pub fn pair_for_depth(&self, depth: usize) -> (&str, &str) {
        match self {
            Self::Auto if depth == 0 => ("\u{201c}", "\u{201d}"),
            Self::Auto => ("\u{2018}", "\u{2019}"),
            Self::None => ("", ""),
            Self::Pairs(pairs) => pairs
                .get(depth.min(pairs.len().saturating_sub(1)))
                .map_or(("", ""), |(o, c)| (o.as_str(), c.as_str())),
        }
    }

    /// Serialize to canonical CSSOM form.
    #[must_use]
    pub fn to_css(&self) -> String {
        match self {
            Self::Auto => "auto".to_owned(),
            Self::None => "none".to_owned(),
            Self::Pairs(pairs) => pairs
                .iter()
                .map(|(o, c)| format!("{} {}", format_css_string(o), format_css_string(c)))
                .collect::<Vec<_>>()
                .join(" "),
        }
    }

    /// Hash bit-exactly into `h`.
    pub fn hash_into<H: Hasher>(&self, h: &mut H) {
        self.hash(h);
    }
    /// Compare using bit equality.
    #[must_use]
    pub fn eq_bits(&self, other: &Self) -> bool {
        self == other
    }
}

/// Format a string as a double-quoted CSS `<string-token>` for CSSOM serialization.
#[must_use]
pub fn format_css_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\0' => out.push('\u{fffd}'),
            '\x01'..='\x1f' | '\x7f' => {
                let _ = write!(out, "\\{:x} ", ch as u32);
            }
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn set_once<T>(slot: &mut Option<T>, val: T) -> bool {
    slot.replace(val).is_none()
}

fn is_valid_counter_name(name: &str) -> bool {
    !name.is_empty()
        && !matches!(
            name.to_ascii_lowercase().as_str(),
            "none" | "initial" | "inherit" | "unset" | "revert" | "revert-layer" | "default"
        )
}

fn parse_counter_ops(raw: &str, default_value: i32) -> Option<Vec<CounterOp>> {
    let mut parser = Parser::new(raw);
    if parser.is_exhausted() {
        return None;
    }
    let mut ops = Vec::new();
    while let Ok(tok) = parser.next() {
        let Token::Ident(id) = tok else {
            return None;
        };
        let name = id.to_string();
        if name.eq_ignore_ascii_case("none") {
            return (ops.is_empty() && parser.is_exhausted()).then_some(Vec::new());
        }
        if !is_valid_counter_name(&name) {
            return None;
        }
        let saved = parser.state();
        let value = match parser.next() {
            Ok(Token::Number {
                int_value: Some(n), ..
            }) => *n,
            Ok(_) => {
                parser.reset(&saved);
                default_value
            }
            Err(_) => default_value,
        };
        ops.push(CounterOp { name, value });
    }
    Some(ops)
}

fn parse_next_content_item(parser: &mut Parser<'_>) -> Option<Option<ContentItem>> {
    let fn_name = match parser.next() {
        Ok(Token::QuotedString(s)) => return Some(Some(ContentItem::String(s.to_string()))),
        Ok(Token::Ident(kw)) => {
            let item = match kw.to_ascii_lowercase().as_str() {
                "open-quote" => ContentItem::OpenQuote,
                "close-quote" => ContentItem::CloseQuote,
                "no-open-quote" => ContentItem::NoOpenQuote,
                "no-close-quote" => ContentItem::NoCloseQuote,
                _ => return None,
            };
            return Some(Some(item));
        }
        Ok(Token::Function(name)) => name.to_ascii_lowercase(),
        Ok(_) => return None,
        Err(_) => return Some(None),
    };
    let item = parse_content_fn(parser, &fn_name)?;
    Some(Some(item))
}

fn parse_content_fn(parser: &mut Parser<'_>, kind: &str) -> Option<ContentItem> {
    parser
        .parse_nested_block(|nested| {
            let item = match kind {
                "attr" => {
                    let Ok(Token::Ident(id)) = nested.next() else {
                        return Ok::<_, ParseError<()>>(None);
                    };
                    let name = id.to_ascii_lowercase();
                    (!name.is_empty() && nested.is_exhausted()).then_some(ContentItem::Attr(name))
                }
                "counter" => parse_counter_ident(nested).and_then(|name| {
                    parse_optional_counter_style(nested)
                        .map(|style| ContentItem::Counter { name, style })
                }),
                "counters" => {
                    let Some(name) = parse_counter_ident(nested) else {
                        return Ok::<_, ParseError<()>>(None);
                    };
                    if !matches!(nested.next(), Ok(Token::Comma)) {
                        return Ok::<_, ParseError<()>>(None);
                    }
                    let Ok(Token::QuotedString(s)) = nested.next() else {
                        return Ok::<_, ParseError<()>>(None);
                    };
                    let separator = s.to_string();
                    parse_optional_counter_style(nested).map(|style| ContentItem::Counters {
                        name,
                        separator,
                        style,
                    })
                }
                _ => None,
            };
            Ok::<_, ParseError<()>>(item)
        })
        .ok()
        .flatten()
}

fn parse_counter_ident(nested: &mut Parser<'_>) -> Option<String> {
    let Ok(Token::Ident(id)) = nested.next() else {
        return None;
    };
    let name = id.to_string();
    is_valid_counter_name(&name).then_some(name)
}

fn parse_optional_counter_style(nested: &mut Parser<'_>) -> Option<ListStyleType> {
    if nested.is_exhausted() {
        return Some(ListStyleType::Decimal);
    }
    if !matches!(nested.next(), Ok(Token::Comma)) {
        return None;
    }
    let Ok(Token::Ident(id)) = nested.next() else {
        return None;
    };
    let style = ListStyleType::parse_counter_style(id)?;
    nested.is_exhausted().then_some(style)
}

fn consume_nested_slice(parser: &mut Parser<'_>) -> Option<String> {
    parser
        .parse_nested_block(|nested| {
            let start = nested.position();
            while nested.next().is_ok() {}
            Ok::<_, ParseError<()>>(nested.slice_from(start).to_owned())
        })
        .ok()
}

fn resolve_list_style_parts(
    mut list_type: Option<ListStyleType>,
    position: Option<ListStylePosition>,
    mut image: Option<BackgroundImage>,
    none_count: u8,
) -> Option<ParsedListStyle> {
    let has_any = list_type.is_some() || position.is_some() || image.is_some() || none_count > 0;
    let bad_none = (none_count == 1 && list_type.is_some() && image.is_some())
        || (none_count == 2 && (list_type.is_some() || image.is_some()))
        || none_count >= 3;
    if !has_any || bad_none {
        return None;
    }
    if none_count >= 1 {
        list_type.get_or_insert(ListStyleType::None);
        image.get_or_insert(BackgroundImage::None);
    }
    Some(ParsedListStyle {
        list_type: list_type.unwrap_or_default(),
        position: position.unwrap_or_default(),
        image: image.unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::hash_map::DefaultHasher;

    use super::*;

    fn hash_of(f: impl FnOnce(&mut DefaultHasher)) -> u64 {
        let mut h = DefaultHasher::new();
        f(&mut h);
        h.finish()
    }

    #[test]
    fn pseudo_element_kind_parses_and_serializes() {
        let cases = [
            ("before", PseudoElementKind::Before, "::before", true),
            ("AFTER", PseudoElementKind::After, "::after", true),
            ("marker", PseudoElementKind::Marker, "::marker", true),
            (
                "placeholder",
                PseudoElementKind::Placeholder,
                "::placeholder",
                false,
            ),
            (
                "first-line",
                PseudoElementKind::FirstLine,
                "::first-line",
                false,
            ),
            (
                "selection",
                PseudoElementKind::Selection,
                "::selection",
                false,
            ),
        ];
        for (raw, kind, css, accepts_content) in cases {
            assert_eq!(PseudoElementKind::parse(raw), Some(kind));
            assert_eq!(kind.as_str(), css);
            assert_eq!(kind.supports_generated_content(), accepts_content);
            assert!(kind.eq_bits(&kind));
        }
        assert_eq!(
            PseudoElementKind::parse_legacy_single_colon("first-line"),
            Some(PseudoElementKind::FirstLine)
        );
        assert_eq!(
            PseudoElementKind::parse_legacy_single_colon("placeholder"),
            None
        );
        assert_eq!(PseudoElementKind::parse("unknown"), None);
    }

    #[test]
    fn content_value_parses_and_serializes_cssom() {
        let parsed = ContentValue::parse(r#"counter(section) ". " attr(data-label)"#).unwrap();
        assert_eq!(
            parsed,
            ContentValue::Items(vec![
                ContentItem::Counter {
                    name: "section".to_owned(),
                    style: ListStyleType::Decimal,
                },
                ContentItem::String(". ".to_owned()),
                ContentItem::Attr("data-label".to_owned()),
            ])
        );
        assert_eq!(parsed.to_css(), r#"counter(section) ". " attr(data-label)"#);

        let nested = ContentValue::parse(
            r#"open-quote counters(item, ".", lower-roman) no-close-quote close-quote"#,
        )
        .unwrap();
        assert_eq!(
            nested.to_css(),
            r#"open-quote counters(item, ".", lower-roman) no-close-quote close-quote"#
        );

        assert_eq!(ContentValue::parse("normal"), Some(ContentValue::Normal));
        assert_eq!(ContentValue::parse("none"), Some(ContentValue::None));
        assert_eq!(ContentValue::parse("normal \"x\""), None);
        assert_eq!(ContentValue::parse("counter(sec, \"x\")"), None);
        assert_eq!(ContentValue::parse("attr()"), None);
        assert_ne!(
            hash_of(|h| parsed.hash_into(h)),
            hash_of(|h| nested.hash_into(h))
        );
    }

    #[test]
    fn content_collapsible_ws_matches_trailing_string() {
        let trailing = ContentValue::parse(r#""hi " """#).unwrap();
        assert!(trailing.ends_with_collapsible_ws());
        let no_ws = ContentValue::parse(r#""hi" counter(x)"#).unwrap();
        assert!(!no_ws.ends_with_collapsible_ws());
        assert!(!ContentValue::None.ends_with_collapsible_ws());
    }

    #[test]
    fn counter_ops_parse_and_serialize() {
        let reset = CounterOp::parse_reset("chapter section 2").unwrap();
        assert_eq!(
            reset,
            vec![
                CounterOp {
                    name: "chapter".to_owned(),
                    value: 0,
                },
                CounterOp {
                    name: "section".to_owned(),
                    value: 2,
                },
            ]
        );
        assert_eq!(CounterOp::format_list(&reset), "chapter 0 section 2");

        let inc = CounterOp::parse_increment("section step -1").unwrap();
        assert_eq!(CounterOp::format_list(&inc), "section 1 step -1");

        let set = CounterOp::parse_set("page 10").unwrap();
        assert_eq!(CounterOp::format_list(&set), "page 10");

        assert_eq!(CounterOp::parse_reset("none"), Some(Vec::new()));
        assert_eq!(CounterOp::format_list(&[]), "none");
        assert_eq!(CounterOp::parse_reset("none section"), None);
        assert_eq!(CounterOp::parse_increment("a 1.5"), None);
        assert_eq!(CounterOp::parse_set("initial 1"), None);
    }

    #[test]
    fn list_style_shorthand_handles_none_disambiguation_and_cssom() {
        let s1 = ParsedListStyle::parse("inside upper-roman").unwrap();
        assert_eq!(s1.position, ListStylePosition::Inside);
        assert_eq!(s1.list_type, ListStyleType::UpperRoman);
        assert_eq!(s1.image, BackgroundImage::None);
        assert_eq!(s1.to_css(), "inside none upper-roman");

        let s2 = ParsedListStyle::parse("none").unwrap();
        assert_eq!(s2.list_type, ListStyleType::None);
        assert_eq!(s2.image, BackgroundImage::None);

        let s3 = ParsedListStyle::parse(r#"url("dot.png") none"#).unwrap();
        assert_eq!(s3.list_type, ListStyleType::None);
        assert_eq!(s3.image, BackgroundImage::Url("dot.png".to_owned()));
        assert_eq!(s3.to_css(), r#"outside url("dot.png") none"#);

        let s4 = ParsedListStyle::parse(r#""→ " inside"#).unwrap();
        assert_eq!(s4.list_type, ListStyleType::String("→ ".to_owned()));
        assert_eq!(s4.to_css(), r#"inside none "→ ""#);

        assert_eq!(ParsedListStyle::parse("none disc url(\"a.png\")"), None);
        assert_eq!(ParsedListStyle::parse("disc square"), None);
        assert_eq!(ParsedListStyle::parse(""), None);
    }

    #[test]
    fn quotes_spec_parses_serializes_and_clamps_depth() {
        let q = QuotesSpec::parse(r#""«" "»" "‹" "›""#).unwrap();
        assert_eq!(q.pair_for_depth(0), ("«", "»"));
        assert_eq!(q.pair_for_depth(1), ("‹", "›"));
        assert_eq!(q.pair_for_depth(5), ("‹", "›"));
        assert_eq!(q.to_css(), r#""«" "»" "‹" "›""#);

        assert_eq!(QuotesSpec::Auto.pair_for_depth(0), ("\u{201c}", "\u{201d}"));
        assert_eq!(QuotesSpec::Auto.pair_for_depth(1), ("\u{2018}", "\u{2019}"));
        assert_eq!(QuotesSpec::None.pair_for_depth(0), ("", ""));
        assert_eq!(QuotesSpec::parse(r#""only-one""#), None);
        assert_eq!(QuotesSpec::parse("auto"), Some(QuotesSpec::Auto));
        assert_eq!(QuotesSpec::parse("none"), Some(QuotesSpec::None));
    }
}
