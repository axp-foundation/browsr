//! Split of a declaration list, such as the text of a `style` attribute.

use std::str::Split;
use std::vec::IntoIter;

/// Declarations of a list in their order. The text between two `;` can be empty.
pub(crate) enum Declarations<'a> {
    /// Every `;` separates two declarations.
    Plain(Split<'a, char>),
    /// Some `;` is part of a string or of parentheses.
    Nested(IntoIter<&'a str>),
}

impl<'a> Iterator for Declarations<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        match self {
            Self::Plain(parts) => parts.next(),
            Self::Nested(parts) => parts.next(),
        }
    }
}

impl DoubleEndedIterator for Declarations<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        match self {
            Self::Plain(parts) => parts.next_back(),
            Self::Nested(parts) => parts.next_back(),
        }
    }
}

/// Split `css` at each `;` outside strings, escapes, and brackets.
pub(crate) fn split_declarations(css: &str) -> Declarations<'_> {
    if css.contains(['(', '"', '\'', '\\', '{', '[']) {
        Declarations::Nested(split_nested(css).into_iter())
    } else {
        Declarations::Plain(css.split(';'))
    }
}

fn split_nested(css: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut start, mut depth) = (0, 0usize);
    let mut quote = None;
    let mut bytes = css.bytes().enumerate();
    while let Some((at, byte)) = bytes.next() {
        match (byte, quote) {
            (b'\\', _) => {
                bytes.next();
            }
            (_, Some(open)) => quote = quote.filter(|_| byte != open),
            (b'"' | b'\'', None) => quote = Some(byte),
            (b'(' | b'[' | b'{', None) => depth += 1,
            (b')' | b']' | b'}', None) => depth = depth.saturating_sub(1),
            (b';', None) if depth == 0 => {
                parts.extend(css.get(start..at));
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.extend(css.get(start..));
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(css: &str) -> Vec<&str> {
        split_declarations(css).collect()
    }

    #[test]
    fn a_semicolon_in_a_url_or_string_stays() {
        assert_eq!(split("a: 1; b: 2;"), ["a: 1", " b: 2", ""]);
        assert_eq!(
            split("background: url(data:image/png;base64,AA==);left: 1px"),
            ["background: url(data:image/png;base64,AA==)", "left: 1px"]
        );
        assert_eq!(split(r#"content: "a;\";b"; x: 'é;'"#).len(), 2);
        let last = split_declarations("a: url(;); b: 1").next_back();
        assert_eq!(last, Some(" b: 1"));
    }
}
