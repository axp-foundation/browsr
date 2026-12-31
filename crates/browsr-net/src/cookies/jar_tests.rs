#![cfg(test)]

use super::*;

#[test]
fn parse_set_cookie_extracts_attributes_and_base64_values() {
    let basic = Cookie::parse_set_cookie("sid=abc==");
    assert_eq!(basic, Some(Cookie::new("sid", "abc==")));

    let full = Cookie::parse_set_cookie(
        "session=tok123; Path=/app; Domain=.example.com; Secure; HttpOnly; SameSite=Lax",
    );
    assert_eq!(
        full,
        Some(Cookie {
            name: "session".to_owned(),
            value: "tok123".to_owned(),
            domain: Some(".example.com".to_owned()),
            path: "/app".to_owned(),
            secure: true,
            http_only: true,
            same_site: SameSite::Lax,
            max_age_secs: None,
            expires_at_unix: None,
            partitioned: false,
        })
    );

    let relative_path = Cookie::parse_set_cookie("k=v; Path=relative");
    assert_eq!(relative_path, Some(Cookie::new("k", "v")));
}

#[test]
fn parse_set_cookie_fails_closed_on_malformed_or_control_inputs() {
    for bad in [
        "",
        "=",
        "noequals",
        "bad name=val",
        "bad\tname=val",
        "k=v\r\nX-Injected: 1",
        "k=v\x00",
        "k=v\x7f",
    ] {
        assert_eq!(
            Cookie::parse_set_cookie(bad),
            None,
            "expected None for {bad:?}"
        );
    }

    let oversize = format!("k={}", "a".repeat(MAX_COOKIE_BYTES));
    assert_eq!(Cookie::parse_set_cookie(&oversize), None);
}

#[test]
fn parse_set_cookie_handles_same_site_and_rejects_insecure_none() {
    let strict = Cookie::parse_set_cookie("s=1; SameSite=Strict");
    assert_eq!(strict.as_ref().map(|c| c.same_site), Some(SameSite::Strict));

    let lax = Cookie::parse_set_cookie("l=1; samesite=LAX");
    assert_eq!(lax.as_ref().map(|c| c.same_site), Some(SameSite::Lax));

    let none_before_secure = Cookie::parse_set_cookie("n=1; SameSite=None; Secure");
    assert_eq!(
        none_before_secure.as_ref().map(|c| (c.same_site, c.secure)),
        Some((SameSite::None, true))
    );

    let secure_before_none = Cookie::parse_set_cookie("n=1; Secure; samesite=none");
    assert_eq!(
        secure_before_none.as_ref().map(|c| (c.same_site, c.secure)),
        Some((SameSite::None, true))
    );

    assert_eq!(Cookie::parse_set_cookie("n=1; SameSite=None"), None);
    assert_eq!(Cookie::parse_set_cookie("x=1; SameSite=Unknown"), None);
    assert_eq!(Cookie::parse_set_cookie("x=1; SameSite"), None);
}

#[test]
fn set_cookie_rejects_same_site_none_without_secure_and_enforces_header_policy()
-> Result<(), NetError> {
    let mut jar = CookieJar::new();

    let mut bad_none = Cookie::new("bad", "1");
    bad_none.same_site = SameSite::None;
    assert!(matches!(
        jar.set_cookie("p1", "https://a.example", "https://a.example", bad_none),
        Err(NetError::InvalidCookie { .. })
    ));

    let mut strict = Cookie::new("strict", "1");
    strict.same_site = SameSite::Strict;
    let lax = Cookie::new("lax", "2");
    let mut none_sec = Cookie::new("none", "3");
    none_sec.same_site = SameSite::None;
    none_sec.secure = true;

    jar.set_cookie(
        "p1",
        "https://top.example",
        "https://top.example",
        strict.clone(),
    )?;
    jar.set_cookie(
        "p1",
        "https://top.example",
        "https://top.example",
        lax.clone(),
    )?;
    jar.set_cookie(
        "p1",
        "https://top.example",
        "https://top.example",
        none_sec.clone(),
    )?;
    assert_eq!(
        jar.cookie_header(
            "p1",
            "https://top.example",
            "https://top.example",
            "/",
            true
        )
        .as_deref(),
        Some("strict=1; lax=2; none=3")
    );

    jar.set_cookie("p1", "https://top.example", "https://sub.example", strict)?;
    jar.set_cookie("p1", "https://top.example", "https://sub.example", lax)?;
    jar.set_cookie("p1", "https://top.example", "https://sub.example", none_sec)?;
    assert_eq!(
        jar.cookie_header(
            "p1",
            "https://top.example",
            "https://sub.example",
            "/",
            true
        )
        .as_deref(),
        Some("lax=2; none=3")
    );
    assert_eq!(
        jar.cookie_header(
            "p1",
            "https://top.example",
            "https://sub.example",
            "/",
            false
        )
        .as_deref(),
        Some("lax=2")
    );
    Ok(())
}

#[test]
fn max_age_zero_and_negative_delete_cookie_and_positive_precedes_expires() -> Result<(), NetError> {
    let mut jar = CookieJar::new();
    jar.set_cookie(
        "p1",
        "https://a.example",
        "https://a.example",
        Cookie::new("sid", "live"),
    )?;
    assert_eq!(
        jar.cookies_for("p1", "https://a.example", "https://a.example")
            .len(),
        1
    );

    let delete_zero = Cookie::parse_set_cookie("sid=gone; Max-Age=0");
    assert!(delete_zero.is_some());
    if let Some(c) = delete_zero {
        jar.set_cookie("p1", "https://a.example", "https://a.example", c)?;
    }
    assert!(
        jar.cookies_for("p1", "https://a.example", "https://a.example")
            .is_empty()
    );

    jar.set_cookie(
        "p1",
        "https://a.example",
        "https://a.example",
        Cookie::new("sid", "live2"),
    )?;
    let delete_neg = Cookie::parse_set_cookie("sid=gone; Max-Age=-1");
    assert!(delete_neg.is_some());
    if let Some(c) = delete_neg {
        jar.set_cookie("p1", "https://a.example", "https://a.example", c)?;
    }
    assert!(
        jar.cookies_for("p1", "https://a.example", "https://a.example")
            .is_empty()
    );

    let override_past =
        Cookie::parse_set_cookie("sid=fresh; Max-Age=3600; Expires=Wed, 21 Oct 2015 07:28:00 GMT");
    assert!(override_past.is_some());
    if let Some(c) = override_past {
        jar.set_cookie("p1", "https://a.example", "https://a.example", c)?;
    }
    assert_eq!(
        jar.cookie_header("p1", "https://a.example", "https://a.example", "/", true)
            .as_deref(),
        Some("sid=fresh")
    );

    let bad_max_age = Cookie::parse_set_cookie("k=v; Max-Age=notanumber");
    assert_eq!(bad_max_age.and_then(|c| c.max_age_secs), None);
    Ok(())
}

#[test]
fn expires_parses_imf_fixdate_and_filters_past_vs_future() -> Result<(), NetError> {
    let past = Cookie::parse_set_cookie("old=1; Expires=Wed, 21 Oct 2015 07:28:00 GMT");
    assert_eq!(
        past.as_ref().and_then(|c| c.expires_at_unix),
        Some(1_445_412_480)
    );

    let future = Cookie::parse_set_cookie("new=2; Expires=Thu, 01 Jan 2099 00:00:00 GMT");
    assert!(
        future
            .as_ref()
            .and_then(|c| c.expires_at_unix)
            .is_some_and(|ts| ts > now_unix())
    );

    let mut jar = CookieJar::new();
    jar.set_cookie(
        "p1",
        "https://a.example",
        "https://a.example",
        Cookie::new("old", "existing"),
    )?;
    if let Some(c) = past {
        jar.set_cookie("p1", "https://a.example", "https://a.example", c)?;
    }
    assert!(
        jar.cookies_for("p1", "https://a.example", "https://a.example")
            .is_empty()
    );

    if let Some(c) = future {
        jar.set_cookie("p1", "https://a.example", "https://a.example", c)?;
    }
    assert_eq!(
        jar.cookie_header("p1", "https://a.example", "https://a.example", "/", true)
            .as_deref(),
        Some("new=2")
    );

    let mut already_expired = Cookie::new("stale", "x");
    already_expired.expires_at_unix = Some(1);
    jar.buckets
        .entry(PartitionKey::new(
            "p1",
            "https://a.example",
            "https://a.example",
        ))
        .or_default()
        .push(already_expired);
    assert_eq!(
        jar.cookie_header("p1", "https://a.example", "https://a.example", "/", true)
            .as_deref(),
        Some("new=2")
    );
    Ok(())
}

#[test]
fn same_site_lax_omitted_on_cross_site_unsafe_or_subresource_and_sent_on_top_level_get()
-> Result<(), NetError> {
    let mut jar = CookieJar::new();
    let mut strict = Cookie::new("strict", "1");
    strict.same_site = SameSite::Strict;
    let lax = Cookie::new("lax", "2");
    let mut none_sec = Cookie::new("none", "3");
    none_sec.same_site = SameSite::None;
    none_sec.secure = true;

    for cookie in [strict, lax, none_sec] {
        jar.set_cookie("p1", "https://top.example", "https://sub.example", cookie)?;
    }

    assert_eq!(
        jar.cookie_header_for_request(
            "p1",
            "https://top.example",
            "https://sub.example",
            "/",
            true,
            false,
        )
        .as_deref(),
        Some("none=3")
    );
    assert_eq!(
        jar.cookie_header_for_request(
            "p1",
            "https://top.example",
            "https://sub.example",
            "/",
            false,
            false,
        ),
        None
    );
    assert_eq!(
        jar.cookie_header_for_request(
            "p1",
            "https://top.example",
            "https://sub.example",
            "/",
            true,
            true,
        )
        .as_deref(),
        Some("lax=2; none=3")
    );
    Ok(())
}

#[test]
fn cookies_for_omits_expired_cookies() -> Result<(), NetError> {
    let mut jar = CookieJar::new();
    jar.set_cookie(
        "p1",
        "https://a.example",
        "https://a.example",
        Cookie::new("live", "1"),
    )?;
    let mut stale = Cookie::new("stale", "0");
    stale.expires_at_unix = Some(1);
    jar.buckets
        .entry(PartitionKey::new(
            "p1",
            "https://a.example",
            "https://a.example",
        ))
        .or_default()
        .push(stale);

    let visible = jar.cookies_for("p1", "https://a.example", "https://a.example");
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].name, "live");
    Ok(())
}

#[test]
fn persistent_cookie_jar_round_trips_across_drop_and_reopen() -> Result<(), NetError> {
    let db_path = std::env::temp_dir().join(format!(
        "axp-cookie-persist-{}-{}.redb",
        std::process::id(),
        now_unix()
    ));
    let _ = std::fs::remove_file(&db_path);

    let mut rich = Cookie::new("sid", "tok=1\\2");
    rich.domain = Some(".a.example".to_owned());
    rich.path = "/app".to_owned();
    rich.secure = true;
    rich.http_only = true;
    rich.same_site = SameSite::None;
    rich.max_age_secs = Some(3_600);

    {
        let mut jar = CookieJar::open_persistent(&db_path, "p1")?;
        jar.set_cookie("p1", "https://a.example", "https://a.example", rich.clone())?;
        jar.set_cookie(
            "p1",
            "https://b.example",
            "https://b.example",
            Cookie::new("temp", "gone"),
        )?;
        assert!(jar.remove_cookie("p1", "https://b.example", "https://b.example", "temp"));
    }

    let reopened = CookieJar::open_persistent(&db_path, "p1")?;
    let cookies = reopened.cookies_for("p1", "https://a.example", "https://a.example");
    assert_eq!(cookies.len(), 1);
    assert_eq!(cookies[0].name, "sid");
    assert_eq!(cookies[0].value, "tok=1\\2");
    assert_eq!(cookies[0].domain.as_deref(), Some(".a.example"));
    assert_eq!(cookies[0].path, "/app");
    assert!(cookies[0].secure);
    assert!(cookies[0].http_only);
    assert_eq!(cookies[0].same_site, SameSite::None);
    assert_eq!(cookies[0].max_age_secs, Some(3_600));
    assert!(cookies[0].expires_at_unix.is_some());
    assert!(
        reopened
            .cookies_for("p1", "https://b.example", "https://b.example")
            .is_empty()
    );

    drop(reopened);
    let _ = std::fs::remove_file(&db_path);
    Ok(())
}

#[test]
fn same_site_allows_subdomains_sharing_etld_plus_one() -> Result<(), NetError> {
    let mut jar = CookieJar::new();
    let mut strict = Cookie::new("strict", "1");
    strict.same_site = SameSite::Strict;
    let lax = Cookie::new("lax", "2");

    for cookie in [strict, lax] {
        jar.set_cookie(
            "p1",
            "https://app.example.com",
            "https://api.example.com",
            cookie,
        )?;
    }

    assert_eq!(
        jar.cookie_header_for_request(
            "p1",
            "https://app.example.com",
            "https://api.example.com",
            "/",
            true,
            false,
        )
        .as_deref(),
        Some("strict=1; lax=2")
    );
    assert_eq!(
        jar.cookie_header_for_request(
            "p1",
            "https://app.example.com",
            "https://api.example.com",
            "/",
            true,
            true,
        )
        .as_deref(),
        Some("strict=1; lax=2")
    );
    Ok(())
}

#[test]
fn same_site_blocks_strict_on_scheme_mismatch() -> Result<(), NetError> {
    let mut jar = CookieJar::new();
    let mut strict = Cookie::new("strict", "1");
    strict.same_site = SameSite::Strict;
    let lax = Cookie::new("lax", "2");

    for cookie in [strict, lax] {
        jar.set_cookie("p1", "http://example.com", "https://example.com", cookie)?;
    }

    assert_eq!(
        jar.cookie_header_for_request(
            "p1",
            "http://example.com",
            "https://example.com",
            "/",
            true,
            false,
        ),
        None
    );
    assert_eq!(
        jar.cookie_header_for_request(
            "p1",
            "http://example.com",
            "https://example.com",
            "/",
            true,
            true,
        )
        .as_deref(),
        Some("lax=2")
    );
    Ok(())
}

#[test]
fn same_site_respects_multi_label_public_suffixes() -> Result<(), NetError> {
    let mut jar = CookieJar::new();
    let mut strict = Cookie::new("strict", "1");
    strict.same_site = SameSite::Strict;
    let lax = Cookie::new("lax", "2");

    for cookie in [strict.clone(), lax.clone()] {
        jar.set_cookie("p1", "https://a.co.uk", "https://b.co.uk", cookie)?;
    }
    assert_eq!(
        jar.cookie_header_for_request(
            "p1",
            "https://a.co.uk",
            "https://b.co.uk",
            "/",
            true,
            false,
        ),
        None
    );
    assert_eq!(
        jar.cookie_header_for_request("p1", "https://a.co.uk", "https://b.co.uk", "/", true, true,)
            .as_deref(),
        Some("lax=2")
    );

    for cookie in [strict, lax] {
        jar.set_cookie("p1", "https://x.a.co.uk", "https://y.a.co.uk", cookie)?;
    }
    assert_eq!(
        jar.cookie_header_for_request(
            "p1",
            "https://x.a.co.uk",
            "https://y.a.co.uk",
            "/",
            true,
            false,
        )
        .as_deref(),
        Some("strict=1; lax=2")
    );
    Ok(())
}

#[test]
fn same_site_treats_platform_public_suffix_subdomains_as_cross_site() -> Result<(), NetError> {
    let mut jar = CookieJar::new();
    let mut strict = Cookie::new("strict", "1");
    strict.same_site = SameSite::Strict;
    let lax = Cookie::new("lax", "2");

    for cookie in [strict, lax] {
        jar.set_cookie("p1", "https://a.github.io", "https://b.github.io", cookie)?;
    }

    assert_eq!(
        jar.cookie_header_for_request(
            "p1",
            "https://a.github.io",
            "https://b.github.io",
            "/",
            true,
            false,
        ),
        None
    );
    assert_eq!(
        jar.cookie_header_for_request(
            "p1",
            "https://a.github.io",
            "https://b.github.io",
            "/",
            true,
            true,
        )
        .as_deref(),
        Some("lax=2")
    );
    Ok(())
}

#[test]
fn third_party_policy_enforces_block_all_and_partitioned_only() -> Result<(), NetError> {
    let mut block_jar = CookieJar::new().with_third_party_policy(ThirdPartyCookiePolicy::BlockAll);
    let partitioned = Cookie::parse_set_cookie("p=1; Secure; SameSite=None; Partitioned");
    let Some(partitioned) = partitioned else {
        return Err(invalid_cookie("failed to parse partitioned cookie"));
    };
    assert!(partitioned.partitioned);
    assert!(
        block_jar
            .set_cookie(
                "p1",
                "https://top.example",
                "https://third.example",
                partitioned.clone()
            )
            .is_err()
    );

    let mut part_jar =
        CookieJar::new().with_third_party_policy(ThirdPartyCookiePolicy::PartitionedOnly);
    let unpartitioned = Cookie::parse_set_cookie("u=1; Secure; SameSite=None");
    let Some(unpartitioned) = unpartitioned else {
        return Err(invalid_cookie("failed to parse unpartitioned cookie"));
    };
    assert!(
        part_jar
            .set_cookie(
                "p1",
                "https://top.example",
                "https://third.example",
                unpartitioned
            )
            .is_err()
    );
    part_jar.set_cookie(
        "p1",
        "https://top.example",
        "https://third.example",
        partitioned,
    )?;
    assert_eq!(
        part_jar
            .cookie_header(
                "p1",
                "https://top.example",
                "https://third.example",
                "/",
                true
            )
            .as_deref(),
        Some("p=1")
    );
    Ok(())
}

#[test]
fn retention_cap_idle_purge_and_clear_origin() -> Result<(), NetError> {
    let cfg = CookieRetentionConfig {
        js_max_age_secs: 60,
        first_party_max_age_secs: 120,
    };
    let mut jar = CookieJar::new().with_retention_config(cfg);
    let mut js_cookie = Cookie::new("js_sid", "abc");
    js_cookie.max_age_secs = Some(99_999);
    jar.set_cookie(
        "p1",
        "https://keep.example",
        "https://keep.example",
        js_cookie,
    )?;
    let mut http_only_cookie = Cookie::new("ho_sid", "xyz");
    http_only_cookie.http_only = true;
    http_only_cookie.max_age_secs = Some(99_999);
    jar.set_cookie(
        "p1",
        "https://keep.example",
        "https://keep.example",
        http_only_cookie,
    )?;
    let stored = jar.cookies_for("p1", "https://keep.example", "https://keep.example");
    assert_eq!(stored.len(), 2);
    let js_stored = stored.iter().find(|c| c.name == "js_sid");
    let ho_stored = stored.iter().find(|c| c.name == "ho_sid");
    assert!(js_stored.is_some_and(|c| c.max_age_secs == Some(60)));
    assert!(ho_stored.is_some_and(|c| c.max_age_secs == Some(120)));

    jar.set_cookie(
        "p1",
        "https://stale.example",
        "https://stale.example",
        Cookie::new("old", "1"),
    )?;
    jar.mark_origin_visited("https://stale.example", 1_000);
    jar.mark_origin_visited("https://keep.example", 1_000);

    let purged = jar.purge_idle_origins(1_000 + 30 * 86_400 + 1, 30, &["keep.example"])?;
    assert_eq!(purged, 1);
    assert!(
        jar.cookies_for("p1", "https://stale.example", "https://stale.example")
            .is_empty()
    );
    assert_eq!(
        jar.cookies_for("p1", "https://keep.example", "https://keep.example")
            .len(),
        2
    );

    let cleared = jar.clear_origin("p1", "https://keep.example")?;
    assert_eq!(cleared, 2);
    assert!(
        jar.cookies_for("p1", "https://keep.example", "https://keep.example")
            .is_empty()
    );
    Ok(())
}

#[test]
fn persistent_last_visited_survives_reopen_and_protects_recent_origins() -> Result<(), NetError> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("axp-cookie-lv-{}-{nonce}", std::process::id()));
    let path = dir.join("storage.redb");
    let now = u64::try_from(now_unix()).unwrap_or(0);

    {
        let mut jar = CookieJar::open_persistent(&path, "p1")?;
        jar.set_cookie(
            "p1",
            "https://recent.example",
            "https://recent.example",
            Cookie::new("r", "1"),
        )?;
        jar.set_cookie(
            "p1",
            "https://old.example",
            "https://old.example",
            Cookie::new("o", "1"),
        )?;
        jar.mark_origin_visited("https://recent.example", now);
        jar.mark_origin_visited("https://old.example", now.saturating_sub(40 * 86_400));
    }

    {
        let mut reopened = CookieJar::open_persistent(&path, "p1")?;
        let purged = reopened.purge_idle_origins(now, 30, &[])?;
        assert_eq!(purged, 1);
        assert_eq!(
            reopened
                .cookies_for("p1", "https://recent.example", "https://recent.example")
                .len(),
            1
        );
        assert!(
            reopened
                .cookies_for("p1", "https://old.example", "https://old.example")
                .is_empty()
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn codec_decodes_legacy_9_field_row_and_round_trips_partitioned() -> Result<(), NetError> {
    let legacy = b"a\t1\t\t/\t1\t0\tN\t\t";
    let decoded = decode_cookie_bucket(legacy)?;
    assert_eq!(decoded.len(), 1);
    assert!(!decoded[0].partitioned);

    let mut partitioned = Cookie::new("p", "2");
    partitioned.secure = true;
    partitioned.partitioned = true;
    let encoded = encode_cookie_bucket(&[&partitioned]);
    let round_tripped = decode_cookie_bucket(encoded.as_bytes())?;
    assert_eq!(round_tripped.len(), 1);
    assert!(round_tripped[0].partitioned);
    Ok(())
}

#[test]
fn unpartitioned_first_party_cookie_visible_cross_site_when_same_site_allows()
-> Result<(), NetError> {
    let mut jar = CookieJar::new();
    let mut strict = Cookie::new("strict", "1");
    strict.same_site = SameSite::Strict;
    let lax = Cookie::new("lax", "2");
    let mut none_sec = Cookie::new("none", "3");
    none_sec.same_site = SameSite::None;
    none_sec.secure = true;
    let mut chips = Cookie::new("chips", "4");
    chips.same_site = SameSite::None;
    chips.secure = true;
    chips.partitioned = true;
    let mut http_only = Cookie::new("ho", "secret");
    http_only.http_only = true;
    http_only.same_site = SameSite::Lax;

    for cookie in [strict, lax, none_sec, chips, http_only] {
        jar.set_cookie("p1", "https://b.example", "https://b.example", cookie)?;
    }

    // Cross-site HTTPS iframe on a.example sees Lax + None; Secure, not Strict or CHIPS.
    let snap = jar.document_cookie_snapshot("p1", "https://a.example", "https://b.example");
    assert!(snap.iter().any(|l| l.starts_with("lax=2;")));
    assert!(snap.iter().any(|l| l.starts_with("none=3;")));
    assert!(!snap.iter().any(|l| l.starts_with("strict=")));
    assert!(!snap.iter().any(|l| l.starts_with("chips=")));
    assert!(!snap.iter().any(|l| l.starts_with("ho=")));

    assert_eq!(
        jar.cookie_header_for_request(
            "p1",
            "https://a.example",
            "https://b.example",
            "/",
            true,
            true,
        )
        .as_deref(),
        Some("lax=2; none=3; ho=secret")
    );
    assert_eq!(
        jar.cookie_header_for_request(
            "p1",
            "https://a.example",
            "https://b.example",
            "/",
            true,
            false,
        )
        .as_deref(),
        Some("none=3")
    );

    // Cross-site script cannot overwrite a first-party HttpOnly cookie.
    assert!(
        jar.set_cookie_from_script(
            "p1",
            "https://a.example",
            "https://b.example",
            Cookie::new("ho", "tampered"),
        )
        .is_err()
    );

    // ThirdPartyCookiePolicy::BlockAll hides unpartitioned first-party cookies cross-site.
    let mut blocked = CookieJar::new().with_third_party_policy(ThirdPartyCookiePolicy::BlockAll);
    blocked.set_cookie(
        "p1",
        "https://b.example",
        "https://b.example",
        Cookie::new("lax", "2"),
    )?;
    assert!(
        blocked
            .document_cookie_snapshot("p1", "https://a.example", "https://b.example")
            .is_empty()
    );
    assert_eq!(
        blocked.cookie_header("p1", "https://a.example", "https://b.example", "/", true),
        None
    );

    // ThirdPartyCookiePolicy::PartitionedOnly also hides unpartitioned cookies cross-site.
    let mut part_only =
        CookieJar::new().with_third_party_policy(ThirdPartyCookiePolicy::PartitionedOnly);
    part_only.set_cookie(
        "p1",
        "https://b.example",
        "https://b.example",
        Cookie::new("lax", "2"),
    )?;
    assert!(
        part_only
            .document_cookie_snapshot("p1", "https://a.example", "https://b.example")
            .is_empty()
    );
    Ok(())
}
