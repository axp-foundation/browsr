//! Referrer Policy: which part of a page address the next request can show.

use url::Url;

/// Policy of a page that sets none.
pub const DEFAULT_REFERRER_POLICY: &str = "strict-origin-when-cross-origin";

/// Longest address that a request shows. A longer one is cut to its origin.
const MAX_REFERRER_BYTES: usize = 4096;

/// Return the policy that `value` sets, or `None` when it names no known policy.
///
/// `value` is a `Referrer-Policy` header, a `<meta name="referrer">`, or a `referrerpolicy`
/// attribute. A header can list several policies. The last known one wins.
#[must_use]
pub fn parse_referrer_policy(value: &str) -> Option<&'static str> {
    value.rsplit(',').find_map(|token| {
        Some(match token.trim().to_ascii_lowercase().as_str() {
            "no-referrer" | "never" => "no-referrer",
            "no-referrer-when-downgrade" => "no-referrer-when-downgrade",
            "same-origin" => "same-origin",
            "origin" => "origin",
            "strict-origin" => "strict-origin",
            "origin-when-cross-origin" | "origin-when-crossorigin" => "origin-when-cross-origin",
            "strict-origin-when-cross-origin" | "default" => DEFAULT_REFERRER_POLICY,
            "unsafe-url" | "always" => "unsafe-url",
            _ => return None,
        })
    })
}

/// Return the `Referer` value for a request from the page at `source` to `target`.
///
/// `None` means that the request must not show where it comes from. An unknown `policy` counts as
/// [`DEFAULT_REFERRER_POLICY`]. The value never holds a fragment, a user name, or a password.
#[must_use]
pub fn referrer_for(policy: &str, source: &str, target: &str) -> Option<String> {
    let mut source = Url::parse(source).ok()?;
    if !matches!(source.scheme(), "http" | "https") {
        return None;
    }
    source.set_fragment(None);
    source.set_username("").ok()?;
    source.set_password(None).ok()?;
    let target = Url::parse(target).ok();
    let same_origin = target
        .as_ref()
        .is_some_and(|target| target.origin() == source.origin());
    let downgrade = source.scheme() == "https"
        && target
            .as_ref()
            .is_some_and(|target| target.scheme() == "http");
    let origin = format!("{}/", source.origin().ascii_serialization());
    let full = if source.as_str().len() > MAX_REFERRER_BYTES {
        origin.clone()
    } else {
        source.into()
    };
    match parse_referrer_policy(policy).unwrap_or(DEFAULT_REFERRER_POLICY) {
        "no-referrer" => None,
        "unsafe-url" => Some(full),
        "origin" => Some(origin),
        "strict-origin" => (!downgrade).then_some(origin),
        "same-origin" => same_origin.then_some(full),
        "no-referrer-when-downgrade" => (!downgrade).then_some(full),
        "origin-when-cross-origin" => Some(if same_origin { full } else { origin }),
        _ if same_origin => Some(full),
        _ => (!downgrade).then_some(origin),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "https://user:pw@a.test/path?q=1#part";
    const SAME: &str = "https://a.test/next";
    const OTHER: &str = "https://b.test/";
    const PLAIN: &str = "http://b.test/";

    #[test]
    fn each_policy_shows_only_what_it_permits() {
        let full = Some("https://a.test/path?q=1");
        let origin = Some("https://a.test/");
        for (policy, same, other, plain) in [
            ("no-referrer", None, None, None),
            ("unsafe-url", full, full, full),
            ("origin", origin, origin, origin),
            ("strict-origin", origin, origin, None),
            ("same-origin", full, None, None),
            ("no-referrer-when-downgrade", full, full, None),
            ("origin-when-cross-origin", full, origin, origin),
            ("strict-origin-when-cross-origin", full, origin, None),
            ("", full, origin, None),
            ("nonsense", full, origin, None),
        ] {
            assert_eq!(
                referrer_for(policy, PAGE, SAME).as_deref(),
                same,
                "{policy}"
            );
            assert_eq!(
                referrer_for(policy, PAGE, OTHER).as_deref(),
                other,
                "{policy}"
            );
            assert_eq!(
                referrer_for(policy, PAGE, PLAIN).as_deref(),
                plain,
                "{policy}"
            );
        }
        assert_eq!(referrer_for("unsafe-url", "data:text/html,x", OTHER), None);
        let long = format!("https://a.test/{}", "x".repeat(5000));
        assert_eq!(referrer_for("", &long, SAME).as_deref(), origin);
    }

    #[test]
    fn last_known_policy_in_a_header_wins() {
        assert_eq!(
            parse_referrer_policy("no-referrer, origin, future-policy"),
            Some("origin")
        );
        assert_eq!(parse_referrer_policy("future-policy"), None);
        assert_eq!(parse_referrer_policy(""), None);
    }
}
