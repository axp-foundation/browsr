//! Opener and opener policy of each tab, applied when a document is committed.

use std::collections::HashMap;

use axp_browser_ipc::{WireHistoryContext, WirePageAttention, WireWindowContext};

use crate::process_pool::origin_from_url;

/// `Cross-Origin-Opener-Policy` of a document.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum OpenerPolicyValue {
    #[default]
    UnsafeNone,
    SameOriginAllowPopups,
    NoopenerAllowPopups,
    SameOrigin,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct OpenerPolicy {
    value: OpenerPolicyValue,
    origin: String,
}

impl OpenerPolicy {
    /// Read the header `raw` of the document at `url`. Only a secure page can set the policy.
    fn of_document(url: &str, raw: &str) -> Self {
        let value = match raw.split(';').next().unwrap_or("").trim() {
            _ if !is_secure(url) => OpenerPolicyValue::UnsafeNone,
            "same-origin" => OpenerPolicyValue::SameOrigin,
            "same-origin-allow-popups" => OpenerPolicyValue::SameOriginAllowPopups,
            "noopener-allow-popups" => OpenerPolicyValue::NoopenerAllowPopups,
            _ => OpenerPolicyValue::UnsafeNone,
        };
        Self {
            value,
            origin: origin_from_url(url),
        }
    }

    /// Return whether a document with `next` can keep the links of a tab with this policy.
    ///
    /// `is_popup_start` is `true` for the first document of a window that a page opened.
    fn permits(&self, next: &Self, is_popup_start: bool) -> bool {
        use OpenerPolicyValue::{NoopenerAllowPopups, SameOriginAllowPopups, UnsafeNone};
        if self.value == UnsafeNone && next.value == UnsafeNone {
            return true;
        }
        if is_popup_start
            && next.value == UnsafeNone
            && matches!(self.value, SameOriginAllowPopups | NoopenerAllowPopups)
        {
            return true;
        }
        self.value != UnsafeNone && self == next
    }
}

fn is_secure(url: &str) -> bool {
    let Ok(url) = url::Url::parse(url) else {
        return false;
    };
    url.scheme() == "https"
        || match url.host() {
            Some(url::Host::Domain(name)) => name == "localhost" || name.ends_with(".localhost"),
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        }
}

#[derive(Debug, Default)]
struct TabWindow {
    /// The address of the opener is complete here. A page sees it only with the same origin.
    context: WireWindowContext,
    policy: OpenerPolicy,
    has_document: bool,
    is_popup_start: bool,
    severed: bool,
}

/// Opener and opener policy by tab.
#[derive(Debug, Default)]
pub(crate) struct WindowContexts(HashMap<u64, TabWindow>);

impl WindowContexts {
    /// Record that a page opened `tab_id`. `opener_tab_id` is `None` when it keeps no link.
    pub(crate) fn open(
        &mut self,
        tab_id: u64,
        opener_tab_id: Option<u64>,
        context: WireWindowContext,
    ) {
        let policy = opener_tab_id
            .and_then(|id| self.0.get(&id))
            .map(|opener| opener.policy.clone())
            .unwrap_or_default();
        self.0.insert(
            tab_id,
            TabWindow {
                has_document: opener_tab_id.is_some(),
                is_popup_start: true,
                context,
                policy,
                severed: false,
            },
        );
    }

    /// Record the new address of the opener of `tab_id`. `None` removes the opener.
    pub(crate) fn set_opener_url(&mut self, tab_id: u64, url: Option<String>) {
        let Some(tab) = self.0.get_mut(&tab_id) else {
            return;
        };
        match (url, &mut tab.context.opener) {
            (Some(url), Some(opener)) => opener.url = Some(url),
            (None, opener) => *opener = None,
            (Some(_), None) => {}
        }
    }

    /// Set the place in the session history for the next document of `tab_id`.
    pub(crate) fn set_history(&mut self, tab_id: u64, history: WireHistoryContext) {
        self.0.entry(tab_id).or_default().context.history = history;
    }

    /// Set what the user sees of the next document of `tab_id`.
    pub(crate) fn set_attention(&mut self, tab_id: u64, attention: WirePageAttention) {
        self.0.entry(tab_id).or_default().context.attention = attention;
    }

    /// Return the context for the document at `url`, and record its opener policy.
    pub(crate) fn commit(&mut self, tab_id: u64, url: &str, policy: &str) -> WireWindowContext {
        let tab = self.0.entry(tab_id).or_default();
        let next = OpenerPolicy::of_document(url, policy);
        // The empty first document of a window has the policy of its opener.
        if !url.eq_ignore_ascii_case("about:blank") {
            if tab.has_document && !tab.policy.permits(&next, tab.is_popup_start) {
                tab.severed = true;
                tab.context.opener = None;
                tab.context.name.clear();
            }
            tab.policy = next;
            tab.has_document = true;
            tab.is_popup_start = false;
        }
        let history = std::mem::take(&mut tab.context.history);
        let mut context = tab.context.clone();
        context.history = history;
        if let Some(opener) = &mut context.opener {
            let origin = origin_from_url(url);
            opener.url = opener
                .url
                .take()
                .filter(|opener| origin != "null" && origin_from_url(opener) == origin);
        }
        context
    }

    /// Return whether the last document cut the links of `tab_id`, and forget it.
    pub(crate) fn take_severed(&mut self, tab_id: u64) -> bool {
        self.0
            .get_mut(&tab_id)
            .is_some_and(|tab| std::mem::take(&mut tab.severed))
    }

    pub(crate) fn remove(&mut self, tab_id: u64) {
        self.0.remove(&tab_id);
    }
}

#[cfg(test)]
mod tests {
    use axp_browser_ipc::{WireOpener, window_id};

    use super::*;

    const PAGE: &str = "https://a.example/";
    const OTHER: &str = "https://b.example/";

    /// Open tab 2 from tab 1 and return whether its document at `url` keeps the opener.
    fn keeps_opener(opener_policy: &str, url: &str, policy: &str) -> bool {
        let mut contexts = WindowContexts::default();
        contexts.commit(1, PAGE, opener_policy);
        let context = WireWindowContext {
            opener: Some(WireOpener {
                window_id: window_id(1, true),
                url: Some(PAGE.to_owned()),
            }),
            name: String::new(),
            opened_by_page: true,
            ..WireWindowContext::default()
        };
        contexts.open(2, Some(1), context);
        assert!(contexts.commit(2, "about:blank", "").opener.is_some());
        let kept = contexts.commit(2, url, policy).opener.is_some();
        assert_eq!(contexts.take_severed(2), !kept);
        kept
    }

    #[test]
    fn opener_policy_decides_whether_a_popup_keeps_its_opener() {
        assert!(keeps_opener("", OTHER, ""));
        assert!(!keeps_opener("", OTHER, "same-origin"));
        assert!(!keeps_opener("same-origin", OTHER, ""));
        assert!(!keeps_opener("same-origin", OTHER, "same-origin"));
        assert!(keeps_opener("same-origin", PAGE, "same-origin"));
        assert!(keeps_opener("same-origin-allow-popups", OTHER, ""));
        assert!(!keeps_opener(
            "same-origin-allow-popups",
            OTHER,
            "same-origin"
        ));
    }

    #[test]
    fn only_the_same_origin_sees_the_address_of_the_opener() {
        let mut contexts = WindowContexts::default();
        let context = WireWindowContext {
            opener: Some(WireOpener {
                window_id: window_id(1, true),
                url: Some(PAGE.to_owned()),
            }),
            name: String::new(),
            opened_by_page: true,
            ..WireWindowContext::default()
        };
        contexts.open(2, None, context);
        let url = |context: WireWindowContext| context.opener.and_then(|opener| opener.url);
        assert_eq!(url(contexts.commit(2, OTHER, "")), None);
        let same = contexts.commit(2, "https://a.example/next", "");
        assert_eq!(url(same).as_deref(), Some(PAGE));
    }

    #[test]
    fn an_insecure_page_has_no_opener_policy() {
        let policy = |url| OpenerPolicy::of_document(url, "same-origin").value;
        assert_eq!(policy("http://a.example/"), OpenerPolicyValue::UnsafeNone);
        assert_eq!(
            policy("http://127.0.0.1:80/"),
            OpenerPolicyValue::SameOrigin
        );
    }
}
