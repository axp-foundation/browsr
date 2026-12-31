//! Partitioned cookie jar storage, validation, and request-header formatting.

use std::collections::HashMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use browsr_proto::ThirdPartyCookiePolicy;
use url::Url;

use crate::error::NetError;
use crate::storage::PartitionedStorage;

use super::codec::{
    COOKIE_LAST_VISITED_KEY, COOKIE_MANIFEST_TOP_SITE, COOKIE_STORAGE_KEY, decode_cookie_bucket,
    encode_cookie_bucket, encode_last_visited, escape_field, read_cookie_manifest,
    read_last_visited,
};
use super::parse::{Cookie, MAX_COOKIE_BYTES, PUBLIC_SUFFIXES, SameSite, schemeful_site};
use super::policy::CookieRetentionConfig;

/// Maximum permitted cookies stored for a single `(profile_id, top_site, origin)` key.
pub const MAX_COOKIES_PER_ORIGIN: usize = 180;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PartitionKey {
    profile_id: String,
    top_site: String,
    origin: String,
}

impl PartitionKey {
    fn new(profile_id: &str, top_site: &str, origin: &str) -> Self {
        Self {
            profile_id: profile_id.to_owned(),
            top_site: normalize_partition_component(top_site),
            origin: normalize_partition_component(origin),
        }
    }
}

fn normalize_partition_component(raw: &str) -> String {
    if let Ok(url) = Url::parse(raw)
        && let Some(host) = url.host_str()
    {
        let scheme = url.scheme().to_ascii_lowercase();
        let host_lower = host.to_ascii_lowercase();
        // RFC 6265 §8.5: cookies are scoped by scheme/domain/path, never port.
        return format!("{scheme}://{host_lower}");
    }
    raw.to_ascii_lowercase()
}

/// Cookie jar partitioned by `(profile_id, top_site, origin)`.
#[derive(Default)]
pub struct CookieJar {
    buckets: HashMap<PartitionKey, Vec<Cookie>>,
    backing: Option<(String, PartitionedStorage)>,
    third_party_policy: ThirdPartyCookiePolicy,
    retention: Option<CookieRetentionConfig>,
    last_visited: HashMap<String, u64>,
}

impl std::fmt::Debug for CookieJar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CookieJar")
            .field("buckets", &self.buckets)
            .field("persistent", &self.backing.is_some())
            .field("third_party_policy", &self.third_party_policy)
            .field("retention", &self.retention)
            .finish()
    }
}

impl CookieJar {
    /// Create an empty partitioned cookie jar.
    ///
    /// Defaults `third_party_policy` to [`ThirdPartyCookiePolicy::Allow`] so
    /// existing partitioned-origin tests and callers opt in explicitly via
    /// [`CookieJar::with_third_party_policy`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            buckets: HashMap::new(),
            backing: None,
            third_party_policy: ThirdPartyCookiePolicy::Allow,
            retention: None,
            last_visited: HashMap::new(),
        }
    }

    /// Configure the [`ThirdPartyCookiePolicy`] enforced on cross-site reads and writes.
    #[must_use]
    pub const fn with_third_party_policy(mut self, policy: ThirdPartyCookiePolicy) -> Self {
        self.third_party_policy = policy;
        self
    }

    /// Configure optional cookie lifetime caps enforced on writes.
    #[must_use]
    pub const fn with_retention_config(mut self, retention: CookieRetentionConfig) -> Self {
        self.retention = Some(retention);
        self
    }

    /// Record a visit timestamp (Unix epoch seconds) for `origin`.
    pub fn mark_origin_visited(&mut self, origin: &str, now_epoch_secs: u64) {
        self.last_visited
            .insert(normalize_partition_component(origin), now_epoch_secs);
        if let Some((attached_profile, _)) = &self.backing {
            let _ = self.flush_if_attached(attached_profile);
        }
    }

    /// Open a persistent cookie jar backed by `storage.redb` at `path` for `profile_id`.
    pub fn open_persistent(path: &Path, profile_id: &str) -> Result<Self, NetError> {
        validate_no_control("profile_id", profile_id)?;
        let storage = PartitionedStorage::open(path)?;
        let mut jar = Self::load_from_storage(&storage, profile_id)?;
        jar.backing = Some((profile_id.to_owned(), storage));
        Ok(jar)
    }

    /// Return the persistent profile ID attached to this cookie jar, if any.
    #[must_use]
    pub fn attached_profile(&self) -> Option<&str> {
        self.backing
            .as_ref()
            .map(|(profile_id, _)| profile_id.as_str())
    }

    /// Persist all non-expired cookies for `profile_id` into `storage`.
    pub fn save_to_storage(
        &self,
        storage: &PartitionedStorage,
        profile_id: &str,
    ) -> Result<(), NetError> {
        validate_no_control("profile_id", profile_id)?;
        let now = now_unix();
        let prev = read_cookie_manifest(storage, profile_id)?;
        let mut active: Vec<(&str, &str, Vec<&Cookie>)> = self
            .buckets
            .iter()
            .filter(|(k, _)| k.profile_id == profile_id)
            .filter_map(|(k, cs)| {
                let live: Vec<&Cookie> = cs.iter().filter(|c| !is_expired(c, now)).collect();
                (!live.is_empty()).then_some((k.top_site.as_str(), k.origin.as_str(), live))
            })
            .collect();
        active.sort_by_key(|(top, origin, _)| (*top, *origin));
        for (old_top, old_origin) in &prev {
            if !active
                .iter()
                .any(|(t, o, _)| *t == old_top && *o == old_origin)
            {
                storage.remove(old_top, old_origin, COOKIE_STORAGE_KEY)?;
            }
        }
        let mut manifest = Vec::with_capacity(active.len());
        for (top, origin, cookies) in active {
            let body = encode_cookie_bucket(&cookies);
            storage.set(top, origin, COOKIE_STORAGE_KEY, body.as_bytes())?;
            manifest.push(format!("{}\t{}", escape_field(top), escape_field(origin)));
        }
        if manifest.is_empty() {
            storage.remove(COOKIE_MANIFEST_TOP_SITE, profile_id, COOKIE_STORAGE_KEY)?;
        } else {
            let bytes = manifest.join("\n");
            storage.set(
                COOKIE_MANIFEST_TOP_SITE,
                profile_id,
                COOKIE_STORAGE_KEY,
                bytes.as_bytes(),
            )?;
        }
        if self.last_visited.is_empty() {
            storage.remove(
                COOKIE_MANIFEST_TOP_SITE,
                profile_id,
                COOKIE_LAST_VISITED_KEY,
            )?;
        } else {
            let lv_bytes = encode_last_visited(&self.last_visited);
            storage.set(
                COOKIE_MANIFEST_TOP_SITE,
                profile_id,
                COOKIE_LAST_VISITED_KEY,
                lv_bytes.as_bytes(),
            )?;
        }
        Ok(())
    }

    /// Load all non-expired cookies for `profile_id` from `storage`.
    pub fn load_from_storage(
        storage: &PartitionedStorage,
        profile_id: &str,
    ) -> Result<Self, NetError> {
        validate_no_control("profile_id", profile_id)?;
        let now = now_unix();
        let now_u64 = u64::try_from(now).unwrap_or(0);
        let mut jar = Self::new();
        jar.last_visited = read_last_visited(storage, profile_id)?;
        for (top, origin) in read_cookie_manifest(storage, profile_id)? {
            let Some(raw) = storage.get(&top, &origin, COOKIE_STORAGE_KEY)? else {
                continue;
            };
            let live: Vec<Cookie> = decode_cookie_bucket(&raw)?
                .into_iter()
                .filter(|c| !is_expired(c, now))
                .collect();
            if !live.is_empty() {
                let key = PartitionKey::new(profile_id, &top, &origin);
                jar.last_visited
                    .entry(key.origin.clone())
                    .or_insert(now_u64);
                jar.buckets.insert(key, live);
            }
        }
        Ok(jar)
    }

    fn flush_if_attached(&self, profile_id: &str) -> Result<(), NetError> {
        if let Some((attached_profile, storage)) = &self.backing
            && attached_profile == profile_id
        {
            self.save_to_storage(storage, attached_profile)?;
        }
        Ok(())
    }

    /// Validate and store `cookie` under `(profile_id, top_site, origin)`.
    pub fn set_cookie(
        &mut self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
        mut cookie: Cookie,
    ) -> Result<(), NetError> {
        validate_no_control("profile_id", profile_id)?;
        validate_no_control("top_site", top_site)?;
        validate_no_control("origin", origin)?;
        validate_cookie_fields(&cookie)?;
        validate_cookie_origin(origin, &cookie)?;
        let is_cross_site = schemeful_site(top_site) != schemeful_site(origin);
        if is_cross_site && !third_party_allows(self.third_party_policy, &cookie) {
            return Err(invalid_cookie("blocked by third-party cookie policy"));
        }

        let key = PartitionKey::new(profile_id, top_site, origin);
        let now = now_unix();
        if let Some(max_age) = cookie.max_age_secs {
            if max_age <= 0 {
                self.remove_matching_cookie(&key, &cookie);
                return self.flush_if_attached(profile_id);
            }
            cookie.expires_at_unix = Some(now.saturating_add(max_age));
        } else if cookie.expires_at_unix.is_some_and(|ts| ts <= now) {
            self.remove_matching_cookie(&key, &cookie);
            return self.flush_if_attached(profile_id);
        }
        apply_retention_cap(&mut cookie, self.retention, now);
        self.last_visited
            .insert(key.origin.clone(), u64::try_from(now).unwrap_or(0));

        let bucket = self.buckets.entry(key).or_default();
        let new_domain = normalized_opt_domain(cookie.domain.as_deref());
        if let Some(existing) = bucket.iter_mut().find(|item| {
            item.name == cookie.name
                && normalized_opt_domain(item.domain.as_deref()) == new_domain
                && item.path == cookie.path
        }) {
            *existing = cookie;
            return self.flush_if_attached(profile_id);
        }
        if bucket.len() >= MAX_COOKIES_PER_ORIGIN {
            return Err(invalid_cookie(format!(
                "origin cookie limit of {MAX_COOKIES_PER_ORIGIN} reached"
            )));
        }
        bucket.push(cookie);
        self.flush_if_attached(profile_id)
    }

    fn remove_matching_cookie(&mut self, key: &PartitionKey, cookie: &Cookie) {
        let Some(bucket) = self.buckets.get_mut(key) else {
            return;
        };
        let target_domain = normalized_opt_domain(cookie.domain.as_deref());
        bucket.retain(|item| {
            !(item.name == cookie.name
                && normalized_opt_domain(item.domain.as_deref()) == target_domain
                && item.path == cookie.path)
        });
        if bucket.is_empty() {
            self.buckets.remove(key);
        }
    }

    /// Validate and store a cookie written via `document.cookie`, rejecting `HttpOnly`
    /// attributes and refusing to overwrite an existing `HttpOnly` cookie (RFC 6265 §5.3).
    pub fn set_cookie_from_script(
        &mut self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
        cookie: Cookie,
    ) -> Result<(), NetError> {
        if cookie.http_only {
            return Err(invalid_cookie("HttpOnly cookies cannot be set by script"));
        }
        let key = PartitionKey::new(profile_id, top_site, origin);
        let new_domain = normalized_opt_domain(cookie.domain.as_deref());
        let matches_http_only = |bucket: &[Cookie], unpartitioned_only: bool| {
            bucket.iter().any(|item| {
                item.http_only
                    && (!unpartitioned_only || !item.partitioned)
                    && item.name == cookie.name
                    && normalized_opt_domain(item.domain.as_deref()) == new_domain
                    && item.path == cookie.path
            })
        };
        let mut blocks_existing_http_only = self
            .buckets
            .get(&key)
            .is_some_and(|bucket| matches_http_only(bucket, false));
        if !blocks_existing_http_only && schemeful_site(top_site) != schemeful_site(origin) {
            let first_party_key = PartitionKey::new(profile_id, origin, origin);
            blocks_existing_http_only = self
                .buckets
                .get(&first_party_key)
                .is_some_and(|bucket| matches_http_only(bucket, true));
        }
        if blocks_existing_http_only {
            return Err(invalid_cookie("script cannot overwrite an HttpOnly cookie"));
        }
        self.set_cookie(profile_id, top_site, origin, cookie)
    }

    fn visible_cookies_for(&self, profile_id: &str, top_site: &str, origin: &str) -> Vec<&Cookie> {
        let now = now_unix();
        let exact_key = PartitionKey::new(profile_id, top_site, origin);
        let mut visible: Vec<&Cookie> = self
            .buckets
            .get(&exact_key)
            .map(|items| items.iter().filter(|c| !is_expired(c, now)).collect())
            .unwrap_or_default();
        if schemeful_site(top_site) != schemeful_site(origin) {
            let first_party_key = PartitionKey::new(profile_id, origin, origin);
            if first_party_key != exact_key
                && let Some(items) = self.buckets.get(&first_party_key)
            {
                for cookie in items
                    .iter()
                    .filter(|c| !c.partitioned && !is_expired(c, now))
                {
                    let domain = normalized_opt_domain(cookie.domain.as_deref());
                    let shadowed = visible.iter().any(|existing| {
                        existing.name == cookie.name
                            && normalized_opt_domain(existing.domain.as_deref()) == domain
                            && existing.path == cookie.path
                    });
                    if !shadowed {
                        visible.push(cookie);
                    }
                }
            }
        }
        visible
    }

    /// Return all non-expired, non-`HttpOnly` cookies visible to `document.cookie`
    /// for `(profile_id, top_site, origin)` as serialized attribute lines.
    ///
    /// Cross-site queries include unpartitioned cookies set during first-party visits
    /// to `origin` when `ThirdPartyCookiePolicy` and `SameSite` permit them, and never
    /// expose CHIPS `Partitioned` cookies from another top-level site.
    #[must_use]
    pub fn document_cookie_snapshot(
        &self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
    ) -> Vec<String> {
        let is_cross_site = schemeful_site(top_site) != schemeful_site(origin);
        let is_https = origin.trim().to_ascii_lowercase().starts_with("https://");
        self.visible_cookies_for(profile_id, top_site, origin)
            .into_iter()
            .filter(|c| {
                !c.http_only
                    && (!is_cross_site
                        || (third_party_allows(self.third_party_policy, c)
                            && same_site_allows(c.same_site, true, is_https, true)))
            })
            .map(|c| {
                let mut line = format!("{}={}; Path={}", c.name, c.value, c.path);
                if let Some(ref d) = c.domain {
                    line.push_str("; Domain=");
                    line.push_str(d);
                }
                if c.secure {
                    line.push_str("; Secure");
                }
                if let Some(ts) = c.expires_at_unix {
                    line.push_str("; ExpiresUnix=");
                    line.push_str(&ts.to_string());
                }
                line
            })
            .collect()
    }

    /// Return all non-expired cookies stored for `(profile_id, top_site, origin)`.
    #[must_use]
    pub fn cookies_for(&self, profile_id: &str, top_site: &str, origin: &str) -> Vec<&Cookie> {
        let now = now_unix();
        let key = PartitionKey::new(profile_id, top_site, origin);
        self.buckets
            .get(&key)
            .map(|items| items.iter().filter(|c| !is_expired(c, now)).collect())
            .unwrap_or_default()
    }

    /// Format a `Cookie` request header value for `(profile_id, top_site, origin)`,
    /// assuming a top-level safe navigation for `SameSite=Lax` evaluation.
    #[must_use]
    pub fn cookie_header(
        &self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
        path: &str,
        is_https: bool,
    ) -> Option<String> {
        self.cookie_header_for_request(profile_id, top_site, origin, path, is_https, true)
    }

    /// Format a `Cookie` request header value for `(profile_id, top_site, origin)`,
    /// filtering by `Path` prefix, `Secure`, expiration, and `SameSite` request context.
    #[must_use]
    pub fn cookie_header_for_request(
        &self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
        path: &str,
        is_https: bool,
        is_top_level_safe_navigation: bool,
    ) -> Option<String> {
        let is_cross_site = schemeful_site(top_site) != schemeful_site(origin);
        let cookies = self.visible_cookies_for(profile_id, top_site, origin);
        cookie_header_from(cookies, path, is_https, |c| {
            (!is_cross_site || third_party_allows(self.third_party_policy, c))
                && same_site_allows(
                    c.same_site,
                    is_cross_site,
                    is_https,
                    is_top_level_safe_navigation,
                )
        })
    }

    /// Format a `Cookie` request header value for the document of a tab at `origin`.
    ///
    /// The document is first-party. `from_other_site` tells whether a page of another site
    /// asked for it, so `SameSite=Strict` cookies stay out and `Lax` ones need a safe method.
    #[must_use]
    pub fn cookie_header_for_navigation(
        &self,
        profile_id: &str,
        origin: &str,
        path: &str,
        is_https: bool,
        from_other_site: bool,
        is_safe_method: bool,
    ) -> Option<String> {
        let cookies = self.visible_cookies_for(profile_id, origin, origin);
        cookie_header_from(cookies, path, is_https, |c| {
            same_site_allows(c.same_site, from_other_site, is_https, is_safe_method)
        })
    }

    /// Remove a cookie by name from `(profile_id, top_site, origin)`.
    pub fn remove_cookie(
        &mut self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
        name: &str,
    ) -> bool {
        let key = PartitionKey::new(profile_id, top_site, origin);
        let Some(bucket) = self.buckets.get_mut(&key) else {
            return false;
        };
        let before = bucket.len();
        bucket.retain(|item| item.name != name);
        let removed = bucket.len() != before;
        if bucket.is_empty() {
            self.buckets.remove(&key);
        }
        if removed {
            let _ = self.flush_if_attached(profile_id);
        }
        removed
    }

    /// Remove all cookies stored for `(profile_id, origin)` across all `top_site` partitions.
    ///
    /// Returns the total number of removed cookies.
    pub fn clear_origin(&mut self, profile_id: &str, origin: &str) -> Result<usize, NetError> {
        validate_no_control("profile_id", profile_id)?;
        validate_no_control("origin", origin)?;
        let norm_origin = normalize_partition_component(origin);
        let mut removed = 0usize;
        self.buckets.retain(|key, items| {
            if key.profile_id == profile_id && key.origin == norm_origin {
                removed = removed.saturating_add(items.len());
                false
            } else {
                true
            }
        });
        if removed > 0 {
            self.flush_if_attached(profile_id)?;
        }
        Ok(removed)
    }

    /// Purge cookies for origins that have not been visited within `auto_expire_days`,
    /// skipping origins matching `allowlist`.
    ///
    /// Returns the total number of removed cookies.
    pub fn purge_idle_origins(
        &mut self,
        now_epoch_secs: u64,
        auto_expire_days: u64,
        allowlist: &[&str],
    ) -> Result<usize, NetError> {
        let max_idle_secs = auto_expire_days.saturating_mul(86_400);
        let mut removed = 0usize;
        let mut touched_profiles = Vec::new();
        let last_visited = &self.last_visited;

        self.buckets.retain(|key, items| {
            if origin_in_allowlist(&key.origin, allowlist) {
                return true;
            }
            let visited = last_visited
                .get(&key.origin)
                .copied()
                .unwrap_or(now_epoch_secs);
            if now_epoch_secs.saturating_sub(visited) > max_idle_secs {
                removed = removed.saturating_add(items.len());
                if !touched_profiles.contains(&key.profile_id) {
                    touched_profiles.push(key.profile_id.clone());
                }
                false
            } else {
                true
            }
        });
        if removed > 0 {
            let active_origins: std::collections::HashSet<&str> =
                self.buckets.keys().map(|k| k.origin.as_str()).collect();
            self.last_visited
                .retain(|origin, _| active_origins.contains(origin.as_str()));
        }

        for profile_id in touched_profiles {
            self.flush_if_attached(&profile_id)?;
        }
        Ok(removed)
    }
}

/// Return `true` when `domain` matches a built-in public suffix.
#[must_use]
pub fn is_public_suffix(domain: &str) -> bool {
    let normalized = normalize_domain(domain);
    !normalized.is_empty() && PUBLIC_SUFFIXES.split(' ').any(|s| s == normalized)
}

fn normalize_domain(domain: &str) -> String {
    domain.trim().trim_matches('.').to_ascii_lowercase()
}

fn normalized_opt_domain(domain: Option<&str>) -> Option<String> {
    domain.map(normalize_domain)
}

fn path_matches(cookie_path: &str, request_path: &str) -> bool {
    !cookie_path.is_empty()
        && (request_path == cookie_path
            || (request_path.starts_with(cookie_path)
                && (cookie_path.ends_with('/')
                    || request_path.as_bytes().get(cookie_path.len()) == Some(&b'/'))))
}

fn invalid_cookie(reason: impl Into<String>) -> NetError {
    NetError::InvalidCookie {
        reason: reason.into(),
    }
}

fn is_expired(cookie: &Cookie, now: i64) -> bool {
    cookie.expires_at_unix.is_some_and(|ts| ts <= now)
}

fn validate_cookie_fields(cookie: &Cookie) -> Result<(), NetError> {
    if cookie.name.is_empty() && cookie.value.is_empty() {
        return Err(invalid_cookie("cookie name and value are empty"));
    }
    validate_no_control("name", &cookie.name)?;
    if cookie
        .name
        .bytes()
        .any(|b| b == b';' || b == b'=' || b.is_ascii_whitespace())
    {
        return Err(invalid_cookie("cookie name has forbidden character"));
    }
    validate_no_control("value", &cookie.value)?;
    if cookie.value.bytes().any(|b| b == b';') {
        return Err(invalid_cookie("cookie value must not contain ';'"));
    }
    validate_no_control("path", &cookie.path)?;
    if let Some(domain) = cookie.domain.as_deref() {
        validate_no_control("domain", domain)?;
        if is_public_suffix(domain) {
            return Err(invalid_cookie(format!(
                "domain `{domain}` is a public suffix"
            )));
        }
    }
    let total_bytes = cookie.name.len().saturating_add(cookie.value.len());
    if total_bytes > MAX_COOKIE_BYTES {
        return Err(invalid_cookie(format!(
            "cookie size {total_bytes} bytes exceeds limit of {MAX_COOKIE_BYTES}"
        )));
    }
    if cookie.same_site == SameSite::None && !cookie.secure {
        return Err(invalid_cookie("SameSite=None requires Secure"));
    }
    Ok(())
}

fn validate_cookie_origin(origin: &str, cookie: &Cookie) -> Result<(), NetError> {
    let parsed = Url::parse(origin).map_err(|err| NetError::InvalidUrl {
        url: origin.to_owned(),
        reason: err.to_string(),
    })?;
    let is_https = parsed.scheme().eq_ignore_ascii_case("https");
    let is_secure_prefix = cookie.name.starts_with("__Secure-");
    let is_host_prefix = cookie.name.starts_with("__Host-");
    if (cookie.secure || is_secure_prefix || is_host_prefix) && !is_https {
        return Err(invalid_cookie("Secure/__Secure-/__Host- require https://"));
    }
    if (is_secure_prefix || is_host_prefix) && !cookie.secure {
        return Err(invalid_cookie("__Secure-/__Host- require Secure"));
    }
    if is_host_prefix && cookie.path != "/" {
        return Err(invalid_cookie("__Host- cookies require Path=/"));
    }
    if is_host_prefix && cookie.domain.is_some() {
        return Err(invalid_cookie("__Host- cookies must not set Domain"));
    }
    if let Some(raw_domain) = cookie.domain.as_deref() {
        validate_domain_matches_origin(&parsed, raw_domain)?;
    }
    Ok(())
}

fn validate_domain_matches_origin(origin_url: &Url, raw_domain: &str) -> Result<(), NetError> {
    let domain = normalize_domain(raw_domain);
    if domain.is_empty() {
        return Err(invalid_cookie("cookie Domain attribute is empty"));
    }
    let Some(host_str) = origin_url.host_str() else {
        return Err(invalid_cookie("origin has no host for Domain check"));
    };
    let origin_host = host_str.trim().trim_end_matches('.').to_ascii_lowercase();
    let is_ip = origin_host.parse::<std::net::IpAddr>().is_ok();
    if origin_host != domain && (is_ip || !origin_host.ends_with(&format!(".{domain}"))) {
        return Err(invalid_cookie(format!(
            "cookie Domain `{raw_domain}` does not match origin host `{origin_host}`"
        )));
    }
    Ok(())
}

fn validate_no_control(field: &str, value: &str) -> Result<(), NetError> {
    if value.bytes().any(|b| b <= 0x1f || b == 0x7f) {
        return Err(invalid_cookie(format!("control byte in cookie {field}")));
    }
    Ok(())
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

const fn third_party_allows(policy: ThirdPartyCookiePolicy, cookie: &Cookie) -> bool {
    match policy {
        ThirdPartyCookiePolicy::BlockAll => false,
        ThirdPartyCookiePolicy::PartitionedOnly => cookie.partitioned && cookie.secure,
        ThirdPartyCookiePolicy::Allow => true,
    }
}

fn apply_retention_cap(cookie: &mut Cookie, retention: Option<CookieRetentionConfig>, now: i64) {
    let Some(cfg) = retention else {
        return;
    };
    let raw_cap = if cookie.http_only {
        cfg.first_party_max_age_secs
    } else {
        cfg.js_max_age_secs
    };
    let cap_secs = i64::try_from(raw_cap).unwrap_or(i64::MAX);
    let cap_expires = now.saturating_add(cap_secs);
    if cookie.expires_at_unix.is_some_and(|ts| ts > cap_expires) {
        cookie.expires_at_unix = Some(cap_expires);
    }
    if cookie.max_age_secs.is_some_and(|secs| secs > cap_secs) {
        cookie.max_age_secs = Some(cap_secs);
    }
}

fn origin_in_allowlist(origin: &str, allowlist: &[&str]) -> bool {
    let origin_host = Url::parse(origin)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_else(|| origin.to_ascii_lowercase());
    allowlist.iter().any(|entry| {
        let norm = entry.trim().trim_end_matches('.').to_ascii_lowercase();
        origin == norm || origin_host == norm || origin_host.ends_with(&format!(".{norm}"))
    })
}

/// Join the cookies that match `path`, the transport, and `allows` to a header value.
fn cookie_header_from(
    cookies: Vec<&Cookie>,
    path: &str,
    is_https: bool,
    allows: impl Fn(&Cookie) -> bool,
) -> Option<String> {
    let mut matching: Vec<&Cookie> = cookies
        .into_iter()
        .filter(|c| (!c.secure || is_https) && path_matches(&c.path, path) && allows(c))
        .collect();
    // RFC 6265 §5.4: cookies with longer paths are listed before shorter paths.
    matching.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
    let parts: Vec<String> = matching
        .into_iter()
        .map(|c| {
            if c.name.is_empty() {
                c.value.clone()
            } else {
                format!("{}={}", c.name, c.value)
            }
        })
        .filter(|part| http::HeaderValue::from_bytes(part.as_bytes()).is_ok())
        .collect();
    (!parts.is_empty()).then(|| parts.join("; "))
}

const fn same_site_allows(
    same_site: SameSite,
    is_cross_site: bool,
    is_https: bool,
    is_top_level_safe_navigation: bool,
) -> bool {
    match same_site {
        SameSite::Strict => !is_cross_site,
        SameSite::Lax => !is_cross_site || is_top_level_safe_navigation,
        SameSite::None => is_https,
    }
}

#[cfg(test)]
#[path = "jar_tests.rs"]
mod tests;
