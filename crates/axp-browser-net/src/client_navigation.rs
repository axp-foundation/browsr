//! Request rules for the document of a tab: cookies, `Origin`, and `Sec-Fetch-Site` per hop.

use std::sync::PoisonError;

use http::Method;
use url::Url;

use crate::client::NetworkClient;
use crate::client_http::TargetUrl;
use crate::cookies::schemeful_site;

/// Marks a [`crate::NetworkRequest`] that loads the document of a tab.
///
/// Each redirect then becomes the top-level site of its own cookies.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TopLevelNavigation {
    /// Origin of the page that asked, or `"null"` for an opaque origin.
    ///
    /// `None` means that the user asked, for example in the address bar.
    pub initiator_origin: Option<String>,
}

/// Distance between the page that asked and the requested URLs, from near to far.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Relation {
    SameOrigin,
    SameSite,
    CrossSite,
}

/// Navigation state that lasts for all hops of one request.
#[derive(Debug)]
pub(crate) struct NavigationHops {
    initiator_origin: Option<String>,
    /// Farthest hop so far.
    relation: Relation,
    /// Origin of the previous hop.
    previous_origin: Option<String>,
    /// `true` after another origin than the initiator redirected to a third origin.
    ///
    /// That third origin must not learn who asked, so it gets `Origin: null`.
    origin_tainted: bool,
}

impl NavigationHops {
    pub(crate) fn new(navigation: TopLevelNavigation) -> Self {
        Self {
            initiator_origin: navigation.initiator_origin,
            relation: Relation::SameOrigin,
            previous_origin: None,
            origin_tainted: false,
        }
    }

    fn record_hop(&mut self, target: &TargetUrl) {
        let previous = self.previous_origin.replace(target.origin.clone());
        if let Some(previous) = previous
            && previous != target.origin
            && self.initiator_origin.as_deref() != Some(previous.as_str())
        {
            self.origin_tainted = true;
        }
    }

    fn relation_to(&self, target: &TargetUrl) -> Option<Relation> {
        let initiator = self.initiator_origin.as_deref()?;
        let same_origin = Url::parse(initiator)
            .is_ok_and(|u| u.origin().is_tuple() && u.origin() == target.url.origin());
        Some(if same_origin {
            Relation::SameOrigin
        } else if initiator != "null" && schemeful_site(initiator) == schemeful_site(&target.origin)
        {
            Relation::SameSite
        } else {
            Relation::CrossSite
        })
    }
}

impl NetworkClient {
    /// Return the request headers for the next hop of a document navigation.
    pub(crate) fn navigation_hop_headers(
        &self,
        hops: &mut NavigationHops,
        target: &TargetUrl,
        profile_id: Option<&str>,
        method: &Method,
        base_headers: &[(String, String)],
    ) -> Vec<(String, String)> {
        let mut headers = base_headers.to_vec();
        let relation = hops.relation_to(target);
        hops.record_hop(target);
        let is_safe = *method == Method::GET || *method == Method::HEAD;
        if let Some(relation) = relation {
            hops.relation = hops.relation.max(relation);
            if self.config.browser_headers {
                let site = match hops.relation {
                    Relation::SameOrigin => "same-origin",
                    Relation::SameSite => "same-site",
                    Relation::CrossSite => "cross-site",
                };
                headers.push(("sec-fetch-site".to_owned(), site.to_owned()));
            }
            if !is_safe {
                let origin = hops
                    .initiator_origin
                    .as_deref()
                    .filter(|_| !hops.origin_tainted)
                    .unwrap_or("null");
                headers.push(("origin".to_owned(), origin.to_owned()));
            }
        }
        if let (Some(jar), Some(profile_id)) = (self.cookie_jar.as_ref(), profile_id) {
            let guard = jar.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(cookies) = guard.cookie_header_for_navigation(
                profile_id,
                &target.origin,
                target.url.path(),
                target.is_tls,
                relation == Some(Relation::CrossSite),
                is_safe,
            ) {
                headers.push(("cookie".to_owned(), cookies));
            }
        }
        headers
    }
}
