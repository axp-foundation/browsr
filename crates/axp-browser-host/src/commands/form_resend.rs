//! Consent for a page load that sends a form again.

use std::sync::Arc;

use axp_browser_ipc::WireNavigation;

use super::navigation::{NavKind, ResolvedTarget, page_request};
use crate::adapter::EngineAdapter;
use crate::commands::envelope::BrowserCommandService;
use crate::error::HostError;
use crate::server::state::TabRecord;

/// Form that a page load sends again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SentForm {
    /// Number of the document that answered the form in its tab.
    pub(crate) id: u64,
    /// History entry of that document, relative to the current one.
    pub(crate) delta: i32,
    /// Request that sent the form.
    pub(crate) request: Arc<WireNavigation>,
}

impl ResolvedTarget {
    const fn form(&self) -> Option<&SentForm> {
        match self {
            Self::Step(target) => target.form.as_ref(),
            Self::Reload { form, .. } | Self::Retry { form, .. } => form.as_ref(),
            Self::Push(_) | Self::Replace(_) => None,
        }
    }
}

impl NavKind<'_> {
    /// Return whether the user or the agent agreed to send `form` again.
    fn agrees_to_send(&self, form: &SentForm) -> bool {
        matches!(self, Self::Resend { form: agreed, .. } if agreed.is_none_or(|id| id == form.id))
    }
}

/// Build the request that loads `resolved` in `tab`.
///
/// Return `None` for a plain `GET` that no page asked for. Return an error when the load sends
/// a form again and nobody agreed to that.
pub(super) fn load_request(
    tab: &TabRecord,
    kind: &NavKind<'_>,
    resolved: &ResolvedTarget,
) -> Result<Option<WireNavigation>, HostError> {
    let Some(form) = resolved.form() else {
        return Ok(page_request(kind, &tab.url, resolved.url()));
    };
    if !kind.agrees_to_send(form) {
        return Err(HostError::FormResend {
            tab_id: tab.tab_id,
            delta: form.delta,
            form: form.id,
        });
    }
    Ok(Some(WireNavigation {
        url: resolved.url().to_owned(),
        ..form.request.as_ref().clone()
    }))
}

impl<A: EngineAdapter + 'static> BrowserCommandService<'_, A> {
    /// Remember the form of `request` when the document that `tab_id` shows now answers it.
    pub(super) fn remember_form(
        &self,
        tab_id: u64,
        posted: bool,
        request: Option<&WireNavigation>,
    ) {
        let Some(request) = request.filter(|request| posted && request.post.is_some()) else {
            return;
        };
        if let Ok(mut history) = self.state.tab_history.lock() {
            history.remember_form(tab_id, Arc::new(request.clone()));
        }
    }
}
