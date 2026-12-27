//! Parsing and serialization for CSS Lists `list-style-type` and `symbols()`.

use std::hash::{Hash, Hasher};

use cssparser::{ParseError, Parser, Token};

use super::pseudo_props::ListStyleType;

impl ListStyleType {
    /// Parse a CSS `list-style-type` value (keyword, `<string>`, `<counter-style-name>`, or `symbols()`).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let mut parser = Parser::new(raw.trim());
        let ty = match parser.next().ok()? {
            Token::Ident(name) => {
                if let Some(builtin) = Self::parse_exact_keyword(name) {
                    builtin
                } else if is_reserved_list_style_keyword(name) {
                    return None;
                } else {
                    Self::Custom(name.to_string())
                }
            }
            Token::QuotedString(s) => Self::String(s.to_string()),
            Token::Function(name) if name.eq_ignore_ascii_case("symbols") => {
                let canon = parse_symbols_function(&mut parser)?;
                Self::Symbols(canon)
            }
            _ => return None,
        };
        parser.is_exhausted().then_some(ty)
    }

    fn parse_exact_keyword(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "disc" => Some(Self::Disc),
            "circle" => Some(Self::Circle),
            "square" => Some(Self::Square),
            "decimal" => Some(Self::Decimal),
            "decimal-leading-zero" => Some(Self::DecimalLeadingZero),
            "lower-alpha" => Some(Self::LowerAlpha),
            "upper-alpha" => Some(Self::UpperAlpha),
            "lower-roman" => Some(Self::LowerRoman),
            "upper-roman" => Some(Self::UpperRoman),
            "none" => Some(Self::None),
            _ => None,
        }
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
            Self::String(s) => format_css_quoted(s),
            Self::Custom(name) => name.clone(),
            Self::Symbols(canon) => canon.clone(),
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

/// Return `true` for CSS-wide keywords that cannot be `<counter-style-name>`.
fn is_reserved_list_style_keyword(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "initial" | "inherit" | "unset" | "revert" | "revert-layer" | "default"
    )
}

/// Parse a `symbols( <symbols-type>? [ <string> | <image> ]+ )` block into canonical CSS.
fn parse_symbols_function(parser: &mut Parser<'_>) -> Option<String> {
    let mut parts = Vec::new();
    let mut count = 0usize;
    let mut seen_type = false;
    let valid = parser
        .parse_nested_block(|nested| {
            nested.skip_whitespace();
            while !nested.is_exhausted() {
                match nested.next() {
                    Ok(Token::Ident(ty)) if count == 0 && !seen_type => {
                        let low = ty.to_ascii_lowercase();
                        if !matches!(
                            low.as_str(),
                            "cyclic" | "numeric" | "alphabetic" | "symbolic" | "fixed"
                        ) {
                            return Ok::<_, ParseError<()>>(false);
                        }
                        seen_type = true;
                        parts.push(low);
                    }
                    Ok(Token::QuotedString(s)) => {
                        count += 1;
                        parts.push(format_css_quoted(s));
                    }
                    Ok(Token::UnquotedUrl(u)) => {
                        count += 1;
                        parts.push(format!("url({})", format_css_quoted(u)));
                    }
                    Ok(Token::Function(fn_name))
                        if fn_name.eq_ignore_ascii_case("url")
                            || fn_name.eq_ignore_ascii_case("linear-gradient")
                            || fn_name.eq_ignore_ascii_case("radial-gradient")
                            || fn_name.eq_ignore_ascii_case("conic-gradient")
                            || fn_name.eq_ignore_ascii_case("image-set") =>
                    {
                        let name = fn_name.to_ascii_lowercase();
                        let start = nested.position();
                        let _ = nested.parse_nested_block(|inner| {
                            while inner.next().is_ok() {}
                            Ok::<_, ParseError<()>>(())
                        });
                        count += 1;
                        parts.push(format!("{name}({}", nested.slice_from(start)));
                    }
                    _ => return Ok::<_, ParseError<()>>(false),
                }
                nested.skip_whitespace();
            }
            Ok::<_, ParseError<()>>(count > 0)
        })
        .unwrap_or(false);
    valid.then(|| format!("symbols({})", parts.join(" ")))
}

fn format_css_quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        if matches!(ch, '"' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}
