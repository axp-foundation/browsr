//! Pure application policies (zoom math, URL/sidebar rules, `view-source:` formatting).

use browsr_proto::{BrowserSettings, WELCOME_URL};

use crate::error::AppError;

/// Default home page URL opened once onboarding completes.
pub const HOME_URL: &str = "browsr://home";

/// Minimum allowed page zoom in milli-scale units (`25%`).
pub const ZOOM_MIN_MILLI: u32 = 250;
/// Default page zoom in milli-scale units (`100%`).
pub const ZOOM_DEFAULT_MILLI: u32 = 1000;
/// Maximum allowed page zoom in milli-scale units (`500%`).
pub const ZOOM_MAX_MILLI: u32 = 5000;
/// Default single-step zoom increment in milli-scale units (`10%`).
pub const ZOOM_STEP_MILLI: u32 = 100;
/// Maximum absolute delta permitted for a single zoom step command.
pub const MAX_ZOOM_DELTA_MILLI: i32 = 4000;

/// Clamp any milli-scale zoom value into `ZOOM_MIN_MILLI..=ZOOM_MAX_MILLI`.
#[must_use]
pub const fn clamp_zoom_milli(zoom_milli: u32) -> u32 {
    if zoom_milli < ZOOM_MIN_MILLI {
        ZOOM_MIN_MILLI
    } else if zoom_milli > ZOOM_MAX_MILLI {
        ZOOM_MAX_MILLI
    } else {
        zoom_milli
    }
}

/// Apply a signed zoom delta to `current_milli`, rejecting zero or out-of-bounds deltas.
pub fn step_zoom_milli(current_milli: u32, delta_milli: i32) -> Result<u32, AppError> {
    if delta_milli == 0 || delta_milli.abs() > MAX_ZOOM_DELTA_MILLI {
        return Err(AppError::InvalidInput(format!(
            "zoom delta_milli {delta_milli} out of bounds"
        )));
    }
    Ok(clamp_zoom_milli(
        current_milli.saturating_add_signed(delta_milli),
    ))
}

/// Resolve the default URL for startup or new empty tabs from persisted settings.
#[must_use]
pub fn resolve_default_tab_url(settings: &BrowserSettings) -> String {
    if !settings.onboarding_completed {
        return WELCOME_URL.to_owned();
    }
    let home = settings.home_url.trim();
    if !home.is_empty() && home != WELCOME_URL {
        home.to_owned()
    } else {
        HOME_URL.to_owned()
    }
}

/// Advance the sidebar mode cycle when toggling.
#[must_use]
pub fn next_sidebar_mode(current: &str) -> &'static str {
    match current {
        "expanded" => "compact",
        "compact" => "auto_hide",
        "auto_hide" => "collapsed",
        _ => "expanded",
    }
}

/// Return `true` when `url` uses the `view-source:` pseudo-scheme.
#[must_use]
pub fn is_view_source_url(url: &str) -> bool {
    url.trim().len() >= 12 && url.trim()[..12].eq_ignore_ascii_case("view-source:")
}

/// Format raw HTML source text as a safe escaped `view-source:` HTML document.
#[must_use]
pub fn format_view_source_html(source_url: &str, raw_html: &str) -> String {
    let escaped_url = escape_html(source_url);
    let escaped_body = escape_html(raw_html);
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>view-source:{escaped_url}</title></head><body><pre>{escaped_body}</pre></body></html>"
    )
}

fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// Classify a canonical setting key into its UI category label.
#[must_use]
pub fn setting_category(key: &str) -> &'static str {
    if key.starts_with("filter_list.") {
        return "privacy";
    }
    match key {
        "theme"
        | "theme_dark"
        | "default_zoom"
        | "default_zoom_percent"
        | "default_zoom_milli"
        | "show_home_button"
        | "home_url"
        | "layout"
        | "accent_rgb"
        | "bookmarks_bar"
        | "sidebar_mode"
        | "toolbar_density"
        | "show_tab_previews" => "appearance",
        "search_suggestions" | "search_engine" => "search",
        "javascript_enabled"
        | "do_not_track"
        | "check_for_updates"
        | "shield_mode"
        | "autoplay_policy"
        | "crash_report_endpoint" => "privacy",
        "download_dir" | "ask_download_location" | "max_concurrent_downloads" => "downloads",
        "open_on_startup"
        | "confirm_before_closing"
        | "restore_pinned_tabs"
        | "last_tab_close_behavior" => "tabs",
        _ => "general",
    }
}

/// Return `true` when `key` is recognized as a core or desktop-extra setting key.
#[must_use]
pub fn is_known_setting_key(key: &str) -> bool {
    if key.starts_with("filter_list.") {
        return true;
    }
    matches!(
        key,
        "theme"
            | "theme_dark"
            | "home_url"
            | "default_zoom"
            | "default_zoom_percent"
            | "default_zoom_milli"
            | "javascript_enabled"
            | "do_not_track"
            | "search_suggestions"
            | "search_engine"
            | "show_home_button"
            | "check_for_updates"
            | "ask_download_location"
            | "onboarding_completed"
            | "max_concurrent_downloads"
            | "download_dir"
            | "layout"
            | "accent_rgb"
            | "shield_mode"
            | "autoplay_policy"
            | "crash_report_endpoint"
            | "last_tab_close_behavior"
            | "bookmarks_bar"
            | "sidebar_mode"
            | "open_on_startup"
            | "confirm_before_closing"
            | "toolbar_density"
            | "show_tab_previews"
            | "restore_pinned_tabs"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_math_clamps_and_rejects_out_of_bounds_deltas() {
        assert_eq!(clamp_zoom_milli(10), ZOOM_MIN_MILLI);
        assert_eq!(clamp_zoom_milli(9000), ZOOM_MAX_MILLI);
        assert_eq!(step_zoom_milli(1000, 250), Ok(1250));
        assert_eq!(step_zoom_milli(300, -200), Ok(ZOOM_MIN_MILLI));
        assert_eq!(step_zoom_milli(4900, 500), Ok(ZOOM_MAX_MILLI));
        assert!(step_zoom_milli(1000, 0).is_err());
        assert!(step_zoom_milli(1000, 5000).is_err());
    }

    #[test]
    fn view_source_detection_and_escaping() {
        assert!(is_view_source_url("view-source:https://example.test"));
        assert!(is_view_source_url("VIEW-SOURCE:https://example.test"));
        assert!(!is_view_source_url("https://example.test"));
        let doc = format_view_source_html("https://a.test", "<script>alert('x')</script>");
        assert!(doc.contains("&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt;"));
    }

    #[test]
    fn setting_keys_and_categories_match_contract() {
        assert!(is_known_setting_key("default_zoom_milli"));
        assert!(is_known_setting_key("filter_list.easylist"));
        assert!(!is_known_setting_key("bookmark.add"));
        assert_eq!(setting_category("bookmarks_bar"), "appearance");
        assert_eq!(setting_category("filter_list.easylist"), "privacy");
        assert_eq!(setting_category("open_on_startup"), "tabs");
    }
}
