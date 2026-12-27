//! Encodings of a form entry list for a navigation request.

use axp_browser_ipc::WireFormPost;
use url::Url;

/// Largest encoded form body that a page can send.
const MAX_FORM_BODY_BYTES: usize = 8 * 1024 * 1024;

/// One named value of a submitted form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FormEntry {
    /// Text of a control.
    Text(String, String),
    /// File control without a chosen file.
    EmptyFile(String),
}

impl FormEntry {
    /// Return the name and the text value.
    pub(crate) fn into_pair(self) -> (String, String) {
        match self {
            Self::Text(name, value) => (name, value),
            Self::EmptyFile(name) => (name, String::new()),
        }
    }
}

/// Body encoding from the `enctype` attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Encoding {
    UrlEncoded,
    Multipart,
    TextPlain,
}

impl Encoding {
    pub(super) fn from_attr(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some(v) if v.eq_ignore_ascii_case("multipart/form-data") => Self::Multipart,
            Some(v) if v.eq_ignore_ascii_case("text/plain") => Self::TextPlain,
            _ => Self::UrlEncoded,
        }
    }
}

/// Change each lone CR or LF to CRLF.
fn normalize_newlines(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                let _ = chars.next_if_eq(&'\n');
                out.push_str("\r\n");
            }
            '\n' => out.push_str("\r\n"),
            other => out.push(other),
        }
    }
    out
}

fn text_pairs(entries: &[FormEntry]) -> impl Iterator<Item = (String, String)> + '_ {
    entries.iter().map(|entry| match entry {
        FormEntry::Text(name, value) => (normalize_newlines(name), normalize_newlines(value)),
        FormEntry::EmptyFile(name) => (normalize_newlines(name), String::new()),
    })
}

fn url_encode(entries: &[FormEntry]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(text_pairs(entries))
        .finish()
}

/// Return `action` with its query replaced by the encoded `entries`.
pub(super) fn get_url(action: &str, entries: &[FormEntry]) -> Option<String> {
    let mut url = Url::parse(action).ok()?;
    url.set_query(Some(&url_encode(entries)));
    Some(url.into())
}

/// Encode `entries` as a request body. Return `None` when the body is too large.
pub(super) fn post_body(entries: &[FormEntry], encoding: Encoding) -> Option<WireFormPost> {
    let post = match encoding {
        Encoding::UrlEncoded => WireFormPost {
            content_type: "application/x-www-form-urlencoded".to_owned(),
            body: url_encode(entries).into_bytes(),
        },
        Encoding::TextPlain => WireFormPost {
            content_type: "text/plain".to_owned(),
            body: text_pairs(entries)
                .map(|(name, value)| format!("{name}={value}\r\n"))
                .collect::<String>()
                .into_bytes(),
        },
        Encoding::Multipart => multipart_body(entries),
    };
    (post.body.len() <= MAX_FORM_BODY_BYTES).then_some(post)
}

fn multipart_body(entries: &[FormEntry]) -> WireFormPost {
    let boundary = unused_boundary(entries);
    let mut body = String::new();
    for entry in entries {
        body.push_str("--");
        body.push_str(&boundary);
        body.push_str("\r\nContent-Disposition: form-data; name=\"");
        match entry {
            FormEntry::Text(name, value) => {
                body.push_str(&escape_part_name(name));
                body.push_str("\"\r\n\r\n");
                body.push_str(&normalize_newlines(value));
            }
            FormEntry::EmptyFile(name) => {
                body.push_str(&escape_part_name(name));
                body.push_str(
                    "\"; filename=\"\"\r\nContent-Type: application/octet-stream\r\n\r\n",
                );
            }
        }
        body.push_str("\r\n");
    }
    body.push_str("--");
    body.push_str(&boundary);
    body.push_str("--\r\n");
    WireFormPost {
        content_type: format!("multipart/form-data; boundary={boundary}"),
        body: body.into_bytes(),
    }
}

fn escape_part_name(name: &str) -> String {
    normalize_newlines(name)
        .replace('\r', "%0D")
        .replace('\n', "%0A")
        .replace('"', "%22")
}

/// Return a boundary that no entry contains.
fn unused_boundary(entries: &[FormEntry]) -> String {
    let mut serial = 0u32;
    loop {
        let boundary = format!("----AxpFormBoundary{serial:016x}");
        let used = entries.iter().any(|entry| match entry {
            FormEntry::Text(name, value) => name.contains(&boundary) || value.contains(&boundary),
            FormEntry::EmptyFile(name) => name.contains(&boundary),
        });
        if !used {
            return boundary;
        }
        serial = serial.wrapping_add(1);
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    fn text(name: &str, value: &str) -> FormEntry {
        FormEntry::Text(name.to_owned(), value.to_owned())
    }

    #[test]
    fn get_replaces_the_query_and_keeps_the_fragment() {
        let url = get_url(
            "https://a.test/p?old=1#top",
            &[text("q", "a b&c"), text("é", "")],
        );
        assert_eq!(
            url.as_deref(),
            Some("https://a.test/p?q=a+b%26c&%C3%A9=#top")
        );
    }

    #[test]
    fn url_encoded_body_uses_crlf_newlines() {
        let post = post_body(&[text("t", "x\ny\r\nz\rw")], Encoding::UrlEncoded).expect("body");
        assert_eq!(post.content_type, "application/x-www-form-urlencoded");
        assert_eq!(post.body, b"t=x%0D%0Ay%0D%0Az%0D%0Aw");
    }

    #[test]
    fn multipart_body_escapes_names_and_avoids_its_boundary() {
        let clash = "----AxpFormBoundary0000000000000000";
        let entries = [text("a\"b", clash), FormEntry::EmptyFile("f".to_owned())];
        let post = post_body(&entries, Encoding::Multipart).expect("body");
        let boundary = "----AxpFormBoundary0000000000000001";
        assert_eq!(
            post.content_type,
            format!("multipart/form-data; boundary={boundary}")
        );
        assert_eq!(
            String::from_utf8(post.body).expect("utf-8"),
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"a%22b\"\r\n\r\n{clash}\r\n\
                 --{boundary}\r\nContent-Disposition: form-data; name=\"f\"; filename=\"\"\r\n\
                 Content-Type: application/octet-stream\r\n\r\n\r\n--{boundary}--\r\n"
            )
        );
    }

    #[test]
    fn body_over_the_limit_is_refused() {
        let big = "x".repeat(MAX_FORM_BODY_BYTES);
        assert_eq!(post_body(&[text("a", &big)], Encoding::TextPlain), None);
    }
}
