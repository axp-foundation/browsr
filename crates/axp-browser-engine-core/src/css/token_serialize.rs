//! CSS Syntax Level 3 §9 consecutive-token serialization with `/**/` separators.

#![allow(dead_code)]

/// Token categories relevant to CSS Syntax 3 consecutive-token comment insertion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokKind {
    Ident,
    Function,
    AtKeyword,
    Hash,
    Dimension,
    Number,
    Percentage,
    Url,
    Cdc,
    OpenParen,
    DelimAt,
    DelimHash,
    DelimMinus,
    DelimDot,
    DelimPlus,
    DelimSlash,
    DelimStar,
    DelimPercent,
    StringTok,
    Other,
}

/// Strip leading and trailing CSS comments (`/* ... */`) without touching quoted strings or interior comments.
#[must_use]
pub fn strip_outer_comments(input: &str) -> &str {
    let bytes = input.as_bytes();
    let mut start = 0usize;
    while start + 1 < bytes.len() && bytes[start] == b'/' && bytes[start + 1] == b'*' {
        let Some(end_rel) = input[start + 2..].find("*/") else {
            return "";
        };
        start = start + 2 + end_rel + 2;
    }
    let mut end = bytes.len();
    loop {
        if end < start + 2 {
            break;
        }
        let slice = &input[start..end];
        if !slice.ends_with("*/") {
            break;
        }
        let Some(open) = find_last_top_level_comment_start(slice) else {
            break;
        };
        if slice[open + 2..slice.len() - 2].contains("*/") {
            break;
        }
        end = start + open;
    }
    &input[start..end]
}

fn find_last_top_level_comment_start(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut last_comment = None;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => {
                quote = Some(b);
                i += 1;
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                let start = i;
                let Some(rel) = s[i + 2..].find("*/") else {
                    break;
                };
                i = i + 2 + rel + 2;
                if i == bytes.len() {
                    last_comment = Some(start);
                }
            }
            _ => i += 1,
        }
    }
    last_comment
}

fn last_token_kind(s: &str) -> Option<TokKind> {
    let trimmed = strip_outer_comments(s);
    if trimmed.is_empty() {
        return None;
    }
    let bytes = trimmed.as_bytes();
    let mut i = 0usize;
    let mut last = TokKind::Other;
    while i < bytes.len() {
        let (kind, next) = scan_one_token(trimmed, i);
        last = kind;
        i = next;
    }
    Some(last)
}

fn first_token_kind(s: &str) -> Option<TokKind> {
    let trimmed = strip_outer_comments(s);
    if trimmed.is_empty() {
        return None;
    }
    let (kind, _) = scan_one_token(trimmed, 0);
    Some(kind)
}

fn scan_one_token(s: &str, start: usize) -> (TokKind, usize) {
    let b = s.as_bytes();
    let c = b[start];
    if c == b'"' || c == b'\'' {
        let mut i = start + 1;
        while i < b.len() {
            if b[i] == b'\\' && i + 1 < b.len() {
                i += 2;
                continue;
            }
            if b[i] == c {
                return (TokKind::StringTok, i + 1);
            }
            i += 1;
        }
        return (TokKind::StringTok, b.len());
    }
    if c == b'/' && start + 1 < b.len() && b[start + 1] == b'*' {
        let next = s[start + 2..]
            .find("*/")
            .map_or(b.len(), |r| start + 2 + r + 2);
        return (TokKind::Other, next);
    }
    if c == b'-' && s[start..].starts_with("-->") {
        return (TokKind::Cdc, start + 3);
    }
    if c == b'@' {
        let end = scan_ident_end(b, start + 1);
        return if end > start + 1 {
            (TokKind::AtKeyword, end)
        } else {
            (TokKind::DelimAt, start + 1)
        };
    }
    if c == b'#' {
        let end = scan_ident_end(b, start + 1);
        return if end > start + 1 {
            (TokKind::Hash, end)
        } else {
            (TokKind::DelimHash, start + 1)
        };
    }
    if c.is_ascii_digit()
        || (matches!(c, b'+' | b'-' | b'.') && b.get(start + 1).is_some_and(u8::is_ascii_digit))
    {
        return scan_numeric_token(b, start);
    }
    if is_ident_start(c) {
        let end = scan_ident_end(b, start);
        if b.get(end) == Some(&b'(') {
            if s[start..end].eq_ignore_ascii_case("url") {
                return (TokKind::Url, scan_paren_end(b, end));
            }
            return (TokKind::Function, scan_paren_end(b, end));
        }
        return (TokKind::Ident, end);
    }
    let kind = match c {
        b'(' => TokKind::OpenParen,
        b'-' => TokKind::DelimMinus,
        b'.' => TokKind::DelimDot,
        b'+' => TokKind::DelimPlus,
        b'/' => TokKind::DelimSlash,
        b'*' => TokKind::DelimStar,
        b'%' => TokKind::DelimPercent,
        _ => TokKind::Other,
    };
    (kind, start + 1)
}

fn scan_numeric_token(b: &[u8], start: usize) -> (TokKind, usize) {
    let mut i = start;
    if matches!(b[i], b'+' | b'-') {
        i += 1;
    }
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i + 1 < b.len() && b[i] == b'.' && b[i + 1].is_ascii_digit() {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    if b.get(i) == Some(&b'%') {
        return (TokKind::Percentage, i + 1);
    }
    if i < b.len() && is_ident_start(b[i]) {
        return (TokKind::Dimension, scan_ident_end(b, i));
    }
    (TokKind::Number, i)
}

fn scan_ident_end(b: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < b.len() && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'-' | b'_')) {
        i += 1;
    }
    i
}

fn scan_paren_end(b: &[u8], open: usize) -> usize {
    let mut i = open + 1;
    let mut depth = 1usize;
    while i < b.len() && depth > 0 {
        match b[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    i
}

const fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn needs_separator_comment(left: TokKind, right: TokKind) -> bool {
    use TokKind as K;
    let is_ident_like = matches!(
        right,
        K::Ident | K::Function | K::Url | K::DelimMinus | K::Number | K::Percentage | K::Dimension
    );
    match left {
        K::Ident => is_ident_like || matches!(right, K::Cdc | K::OpenParen),
        K::AtKeyword | K::Hash | K::Dimension => is_ident_like || right == K::Cdc,
        K::DelimAt => matches!(right, K::Ident | K::Function | K::Url | K::DelimMinus),
        K::DelimHash | K::DelimMinus => is_ident_like,
        K::Number => matches!(
            right,
            K::Ident
                | K::Function
                | K::Url
                | K::Number
                | K::Percentage
                | K::Dimension
                | K::DelimPercent
        ),
        K::DelimDot | K::DelimPlus => matches!(right, K::Number | K::Percentage | K::Dimension),
        K::DelimSlash => right == K::DelimStar,
        K::Other => false,
        _ => false,
    }
}

/// Strip only trailing top-level CSS comments (`/* ... */`) from `input`.
#[must_use]
pub fn strip_trailing_comments(input: &str) -> &str {
    let mut end = input.len();
    loop {
        if end < 2 {
            break;
        }
        let slice = &input[..end];
        if !slice.ends_with("*/") {
            break;
        }
        let Some(open) = find_last_top_level_comment_start(slice) else {
            break;
        };
        if slice[open + 2..slice.len() - 2].contains("*/") {
            break;
        }
        end = open;
    }
    &input[..end]
}

/// Append `next` onto `out`, stripping outer comments on the boundary and inserting `/**/`
/// when consecutive tokens would re-tokenize into a different token stream.
pub fn push_token_fragment(out: &mut String, next: &str) {
    let left_raw = strip_trailing_comments(out);
    let left_len = left_raw.len();
    let right = strip_outer_comments(next);
    if right.is_empty() {
        out.truncate(left_len);
        return;
    }
    let sep = match (last_token_kind(left_raw), first_token_kind(right)) {
        (Some(l), Some(r)) => needs_separator_comment(l, r),
        _ => false,
    };
    out.truncate(left_len);
    if sep {
        out.push_str("/**/");
    }
    out.push_str(right);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn join(a: &str, b: &str) -> String {
        let mut out = a.to_owned();
        push_token_fragment(&mut out, b);
        out
    }

    #[test]
    fn inserts_comment_for_consecutive_merging_tokens() {
        assert_eq!(join("foo", "bar"), "foo/**/bar");
        assert_eq!(join("foo", "bar()"), "foo/**/bar()");
        assert_eq!(join("foo", "url(bar)"), "foo/**/url(bar)");
        assert_eq!(join("foo", "-"), "foo/**/-");
        assert_eq!(join("foo", "123"), "foo/**/123");
        assert_eq!(join("foo", "123%"), "foo/**/123%");
        assert_eq!(join("foo", "123em"), "foo/**/123em");
        assert_eq!(join("foo", "-->"), "foo/**/-->");
        assert_eq!(join("foo", "()"), "foo/**/()");
        assert_eq!(join("@foo", "bar"), "@foo/**/bar");
        assert_eq!(join("#foo", "123"), "#foo/**/123");
        assert_eq!(join("123foo", "-->"), "123foo/**/-->");
        assert_eq!(join("#", "bar"), "#/**/bar");
        assert_eq!(join("-", "-"), "-/**/-");
        assert_eq!(join("123", "%"), "123/**/%");
        assert_eq!(join(".", "123"), "./**/123");
        assert_eq!(join("+", "123em"), "+/**/123em");
        assert_eq!(join("/", "*"), "//**/*");
        assert_eq!(join("@", "bar"), "@/**/bar");
        assert_eq!(join("@", "bar()"), "@/**/bar()");
        assert_eq!(join("@", "url(bar)"), "@/**/url(bar)");
        assert_eq!(join("@", "-"), "@/**/-");
    }

    #[test]
    fn handles_comments_and_strings() {
        assert_eq!(join("a/* comment */", "b"), "a/**/b");
        assert_eq!(join("a", "/* comment */b"), "a/**/b");
        assert_eq!(join("'a/* unfinished '", "b"), "'a/* unfinished 'b");
        assert_eq!(join("'a \" '/* comment */", "b"), "'a \" 'b");
    }
}
