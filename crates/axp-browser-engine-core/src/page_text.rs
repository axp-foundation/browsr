//! Text of pages, scripts, and style sheets in any charset of the web standard.

use std::borrow::Cow;

use encoding_rs::{Encoding, UTF_8, WINDOWS_1252, X_USER_DEFINED};

/// Number of bytes at the start of a page that can name its charset.
const PRESCAN_BYTES: usize = 1024;

/// Decode the page `bytes`.
///
/// The byte order mark names the charset, else `content_type`, else a `<meta>` tag. A page that
/// names none is UTF-8 when most of its characters fit, and Windows-1252 otherwise.
pub(crate) fn decode_page<'a>(bytes: &'a [u8], content_type: &str) -> Cow<'a, str> {
    let named = header_charset(content_type).or_else(|| meta_charset(bytes));
    named.unwrap_or_else(|| guess(bytes)).decode(bytes).0
}

/// Decode the script `bytes`. The byte order mark names the charset, else the response header.
pub(crate) fn decode_script<'a>(bytes: &'a [u8], headers: &[(String, String)]) -> Cow<'a, str> {
    let named = header_charset(content_type(headers));
    named.unwrap_or_else(|| guess(bytes)).decode(bytes).0
}

/// Decode the style sheet `bytes`. It can also name its charset with `@charset`.
pub(crate) fn decode_style<'a>(bytes: &'a [u8], headers: &[(String, String)]) -> Cow<'a, str> {
    let named = header_charset(content_type(headers)).or_else(|| {
        let label = bytes.strip_prefix(b"@charset \"")?;
        let label = &label[..label.iter().position(|&b| b == b'"')?];
        Encoding::for_label(label).map(readable_as_ascii)
    });
    named.unwrap_or_else(|| guess(bytes)).decode(bytes).0
}

/// Return the `Content-Type` value of `headers`, or an empty string.
pub(crate) fn content_type(headers: &[(String, String)]) -> &str {
    headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map_or("", |(_, value)| value.as_str())
}

fn header_charset(content_type: &str) -> Option<&'static Encoding> {
    charset_of(content_type.as_bytes()).and_then(Encoding::for_label)
}

/// Return the real charset of a text that names `found` in ASCII bytes. UTF-16 cannot be it.
fn readable_as_ascii(found: &'static Encoding) -> &'static Encoding {
    match found.name() {
        "UTF-16LE" | "UTF-16BE" => UTF_8,
        _ if found == X_USER_DEFINED => WINDOWS_1252,
        _ => found,
    }
}

fn guess(bytes: &[u8]) -> &'static Encoding {
    if std::str::from_utf8(bytes).is_ok() {
        return UTF_8;
    }
    let text = String::from_utf8_lossy(bytes);
    let broken = text.matches(char::REPLACEMENT_CHARACTER).count();
    let foreign = text.chars().filter(|c| !c.is_ascii()).count();
    if foreign > broken.saturating_mul(2) {
        UTF_8
    } else {
        WINDOWS_1252
    }
}

/// Return the charset that the first `<meta>` tags of a page name.
fn meta_charset(bytes: &[u8]) -> Option<&'static Encoding> {
    let mut rest = &bytes[..bytes.len().min(PRESCAN_BYTES)];
    while let Some(start) = rest.iter().position(|&b| b == b'<') {
        rest = &rest[start..];
        if rest.starts_with(b"<!--") {
            rest = &rest[find(rest, b"-->")?..];
            continue;
        }
        let end = rest.iter().position(|&b| b == b'>').unwrap_or(rest.len());
        let (tag, after) = rest.split_at(end);
        let is_meta = tag
            .get(..6)
            .is_some_and(|name| name[..5].eq_ignore_ascii_case(b"<meta") && !is_name(name[5]));
        if is_meta && let Some(found) = charset_of(tag).and_then(Encoding::for_label) {
            return Some(readable_as_ascii(found));
        }
        rest = after.get(1..)?;
    }
    None
}

const fn is_name(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-'
}

fn find(bytes: &[u8], what: &[u8]) -> Option<usize> {
    bytes.windows(what.len()).position(|part| part == what)
}

/// Return the value after `charset=` in `text`.
fn charset_of(text: &[u8]) -> Option<&[u8]> {
    const NAME: &[u8] = b"charset";
    let at = text
        .windows(NAME.len())
        .position(|part| part.eq_ignore_ascii_case(NAME))?;
    let value = text[at + NAME.len()..].trim_ascii_start();
    let value = value.strip_prefix(b"=")?.trim_ascii_start();
    let quote = value.first().filter(|&&b| matches!(b, b'"' | b'\''));
    let value = &value[usize::from(quote.is_some())..];
    let ends = |byte: &u8| match quote {
        Some(quote) => byte == quote,
        None => byte.is_ascii_whitespace() || matches!(byte, b';' | b'"' | b'\'' | b'/'),
    };
    Some(&value[..value.iter().position(ends).unwrap_or(value.len())])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_names_its_charset() {
        let cafe = b"caf\xe9";
        assert_eq!(
            decode_page(cafe, "text/html; charset=ISO-8859-1"),
            "caf\u{e9}"
        );
        assert_eq!(
            decode_page(b"\xb1\xe9", "text/html;charset=\"iso-8859-2\""),
            "\u{105}\u{e9}"
        );
        for head in [
            &b"<!-- <meta charset=utf-8> --><META CHARSET='shift_jis'>"[..],
            b"<title>a</title><meta http-equiv=Content-Type content=\"text/html; charset=Shift_JIS\">",
        ] {
            let page = [head, b"\x93\xfa\x96\x7b"].concat();
            assert!(decode_page(&page, "text/html").ends_with("\u{65e5}\u{672c}"));
        }
        // The byte order mark is stronger than the header.
        assert_eq!(
            decode_page(b"\xff\xfeh\0i\0", "text/html; charset=utf-8"),
            "hi"
        );
        assert_eq!(
            decode_page(b"\xef\xbb\xbf\xc3\xa9", "text/html; charset=latin1"),
            "\u{e9}"
        );
    }

    #[test]
    fn a_page_without_a_charset_gets_the_best_fit() {
        assert_eq!(
            decode_page(b"caf\xe9 \x80", "text/html"),
            "caf\u{e9} \u{20ac}"
        );
        let mostly_utf8 = "\u{65e5}\u{672c}\u{8a9e}".as_bytes();
        let page = [mostly_utf8, b"\xff"].concat();
        assert_eq!(decode_page(&page, ""), "\u{65e5}\u{672c}\u{8a9e}\u{fffd}");
        assert_eq!(decode_page(b"<meta charset", ""), "<meta charset");
        assert_eq!(decode_page(b"<!-- open", ""), "<!-- open");
        assert_eq!(decode_page(b"", "charset="), "");
    }

    #[test]
    fn scripts_and_styles_name_their_charset() {
        let headers = |value: &str| [("Content-Type".to_owned(), value.to_owned())];
        let latin2 = headers("text/javascript; charset=iso-8859-2");
        assert_eq!(decode_script(b"'\xb1'", &latin2), "'\u{105}'");
        assert_eq!(decode_script(b"'\xe9'", &[]), "'\u{e9}'");
        let plain = headers("text/css");
        let css = b"@charset \"iso-8859-2\";a::after{content:'\xb1'}";
        assert!(decode_style(css, &plain).ends_with("'\u{105}'}"));
        let css = "@charset \"utf-16\";a::after{content:'\u{e9}'}";
        assert_eq!(decode_style(css.as_bytes(), &plain), css);
    }
}
