//! Bidirectional `From` conversions between `browsr-proto` `serde`-only WebAPI wire DTOs
//! and `browsr-ipc` `rkyv` + `bytecheck` transport types.

use browsr_proto as p;

use crate::{
    WireCredentialsMode, WireDialogEvent, WireDialogKind, WireDocumentSource, WireFormPost,
    WireGeolocationResult, WireHistoryContext, WireHistoryEntry, WireHistoryStep, WireModifiers,
    WireNavigation, WireOpener, WirePageAttention, WirePageFilePart, WireReferrer,
    WireUndecodedPage, WireWindowContext, WireWindowMessage,
};

impl From<p::WireCredentialsMode> for WireCredentialsMode {
    fn from(v: p::WireCredentialsMode) -> Self {
        match v {
            p::WireCredentialsMode::Omit => Self::Omit,
            p::WireCredentialsMode::SameOrigin => Self::SameOrigin,
            p::WireCredentialsMode::Include => Self::Include,
        }
    }
}

impl From<WireCredentialsMode> for p::WireCredentialsMode {
    fn from(v: WireCredentialsMode) -> Self {
        match v {
            WireCredentialsMode::Omit => Self::Omit,
            WireCredentialsMode::SameOrigin => Self::SameOrigin,
            WireCredentialsMode::Include => Self::Include,
        }
    }
}

impl From<p::WireGeolocationResult> for WireGeolocationResult {
    fn from(v: p::WireGeolocationResult) -> Self {
        match v {
            p::WireGeolocationResult::Position {
                latitude,
                longitude,
                accuracy_m,
                timestamp_ms,
            } => Self::Position {
                latitude,
                longitude,
                accuracy_m,
                timestamp_ms,
            },
            p::WireGeolocationResult::Error { code, message } => Self::Error { code, message },
        }
    }
}

impl From<WireGeolocationResult> for p::WireGeolocationResult {
    fn from(v: WireGeolocationResult) -> Self {
        match v {
            WireGeolocationResult::Position {
                latitude,
                longitude,
                accuracy_m,
                timestamp_ms,
            } => Self::Position {
                latitude,
                longitude,
                accuracy_m,
                timestamp_ms,
            },
            WireGeolocationResult::Error { code, message } => Self::Error { code, message },
        }
    }
}

impl From<p::WireModifiers> for WireModifiers {
    fn from(v: p::WireModifiers) -> Self {
        Self {
            ctrl: v.ctrl,
            shift: v.shift,
            alt: v.alt,
            meta: v.meta,
        }
    }
}

impl From<WireModifiers> for p::WireModifiers {
    fn from(v: WireModifiers) -> Self {
        Self {
            ctrl: v.ctrl,
            shift: v.shift,
            alt: v.alt,
            meta: v.meta,
        }
    }
}

impl From<p::WireDialogKind> for WireDialogKind {
    fn from(v: p::WireDialogKind) -> Self {
        match v {
            p::WireDialogKind::Alert => Self::Alert,
            p::WireDialogKind::Confirm => Self::Confirm,
            p::WireDialogKind::Prompt => Self::Prompt,
        }
    }
}

impl From<WireDialogKind> for p::WireDialogKind {
    fn from(v: WireDialogKind) -> Self {
        match v {
            WireDialogKind::Alert => Self::Alert,
            WireDialogKind::Confirm => Self::Confirm,
            WireDialogKind::Prompt => Self::Prompt,
        }
    }
}

impl From<p::WireDialogEvent> for WireDialogEvent {
    fn from(v: p::WireDialogEvent) -> Self {
        Self {
            kind: v.kind.into(),
            message: v.message,
            default_value: v.default_value,
            accepted: v.accepted,
        }
    }
}

impl From<WireDialogEvent> for p::WireDialogEvent {
    fn from(v: WireDialogEvent) -> Self {
        Self {
            kind: v.kind.into(),
            message: v.message,
            default_value: v.default_value,
            accepted: v.accepted,
        }
    }
}

impl From<p::WireFormPost> for WireFormPost {
    fn from(v: p::WireFormPost) -> Self {
        Self {
            content_type: v.content_type,
            body: v.body,
        }
    }
}

impl From<WireFormPost> for p::WireFormPost {
    fn from(v: WireFormPost) -> Self {
        Self {
            content_type: v.content_type,
            body: v.body,
        }
    }
}

impl From<p::WireReferrer> for WireReferrer {
    fn from(v: p::WireReferrer) -> Self {
        Self {
            url: v.url,
            policy: v.policy,
        }
    }
}

impl From<WireReferrer> for p::WireReferrer {
    fn from(v: WireReferrer) -> Self {
        Self {
            url: v.url,
            policy: v.policy,
        }
    }
}

impl From<p::WireNavigation> for WireNavigation {
    fn from(v: p::WireNavigation) -> Self {
        Self {
            url: v.url,
            replace: v.replace,
            reload: v.reload,
            source_origin: v.source_origin,
            post: v.post.map(Into::into),
            referrer: v.referrer.map(|r| Box::new((*r).into())),
        }
    }
}

impl From<WireNavigation> for p::WireNavigation {
    fn from(v: WireNavigation) -> Self {
        Self {
            url: v.url,
            replace: v.replace,
            reload: v.reload,
            source_origin: v.source_origin,
            post: v.post.map(Into::into),
            referrer: v.referrer.map(|r| Box::new((*r).into())),
        }
    }
}

impl From<p::WireHistoryStep> for WireHistoryStep {
    fn from(v: p::WireHistoryStep) -> Self {
        match v {
            p::WireHistoryStep::Push { url, key, state } => Self::Push { url, key, state },
            p::WireHistoryStep::Replace { url, key, state } => Self::Replace { url, key, state },
            p::WireHistoryStep::Select {
                key,
                restore_scroll,
            } => Self::Select {
                key,
                restore_scroll,
            },
            p::WireHistoryStep::Go { delta } => Self::Go { delta },
            p::WireHistoryStep::ScrollMode { key, manual } => Self::ScrollMode { key, manual },
            p::WireHistoryStep::Scrolled { key, to } => Self::Scrolled { key, to },
        }
    }
}

impl From<WireHistoryStep> for p::WireHistoryStep {
    fn from(v: WireHistoryStep) -> Self {
        match v {
            WireHistoryStep::Push { url, key, state } => Self::Push { url, key, state },
            WireHistoryStep::Replace { url, key, state } => Self::Replace { url, key, state },
            WireHistoryStep::Select {
                key,
                restore_scroll,
            } => Self::Select {
                key,
                restore_scroll,
            },
            WireHistoryStep::Go { delta } => Self::Go { delta },
            WireHistoryStep::ScrollMode { key, manual } => Self::ScrollMode { key, manual },
            WireHistoryStep::Scrolled { key, to } => Self::Scrolled { key, to },
        }
    }
}

impl From<p::WireHistoryEntry> for WireHistoryEntry {
    fn from(v: p::WireHistoryEntry) -> Self {
        Self {
            key: v.key,
            url: v.url,
            state: v.state,
            scroll: v.scroll,
            manual_scroll: v.manual_scroll,
        }
    }
}

impl From<WireHistoryEntry> for p::WireHistoryEntry {
    fn from(v: WireHistoryEntry) -> Self {
        Self {
            key: v.key,
            url: v.url,
            state: v.state,
            scroll: v.scroll,
            manual_scroll: v.manual_scroll,
        }
    }
}

impl From<p::WireHistoryContext> for WireHistoryContext {
    fn from(v: p::WireHistoryContext) -> Self {
        Self {
            before: v.before,
            after: v.after,
            entries: v.entries.into_iter().map(Into::into).collect(),
            index: v.index,
        }
    }
}

impl From<WireHistoryContext> for p::WireHistoryContext {
    fn from(v: WireHistoryContext) -> Self {
        Self {
            before: v.before,
            after: v.after,
            entries: v.entries.into_iter().map(Into::into).collect(),
            index: v.index,
        }
    }
}

impl From<p::WirePageAttention> for WirePageAttention {
    fn from(v: p::WirePageAttention) -> Self {
        match v {
            p::WirePageAttention::Hidden => Self::Hidden,
            p::WirePageAttention::Visible => Self::Visible,
            p::WirePageAttention::FocusInFrame(id) => Self::FocusInFrame(id),
            p::WirePageAttention::Focused => Self::Focused,
        }
    }
}

impl From<WirePageAttention> for p::WirePageAttention {
    fn from(v: WirePageAttention) -> Self {
        match v {
            WirePageAttention::Hidden => Self::Hidden,
            WirePageAttention::Visible => Self::Visible,
            WirePageAttention::FocusInFrame(id) => Self::FocusInFrame(id),
            WirePageAttention::Focused => Self::Focused,
        }
    }
}

impl From<p::WireWindowMessage> for WireWindowMessage {
    fn from(v: p::WireWindowMessage) -> Self {
        match v {
            p::WireWindowMessage::Open {
                window_id,
                source_frame_id,
                name,
                navigation,
                keep_opener,
                in_background,
            } => Self::Open {
                window_id,
                source_frame_id,
                name,
                navigation: navigation.map(Into::into),
                keep_opener,
                in_background,
            },
            p::WireWindowMessage::CloseSelf => Self::CloseSelf,
            p::WireWindowMessage::History(step) => Self::History(step.into()),
            p::WireWindowMessage::HistoryChanged => Self::HistoryChanged,
            p::WireWindowMessage::CopyText { text } => Self::CopyText { text },
            p::WireWindowMessage::Download { navigation, name } => Self::Download {
                navigation: navigation.into(),
                name,
            },
            p::WireWindowMessage::Disown { window_id } => Self::Disown { window_id },
            p::WireWindowMessage::State {
                window_id,
                url,
                closed,
            } => Self::State {
                window_id,
                url,
                closed,
            },
        }
    }
}

impl From<WireWindowMessage> for p::WireWindowMessage {
    fn from(v: WireWindowMessage) -> Self {
        match v {
            WireWindowMessage::Open {
                window_id,
                source_frame_id,
                name,
                navigation,
                keep_opener,
                in_background,
            } => Self::Open {
                window_id,
                source_frame_id,
                name,
                navigation: navigation.map(Into::into),
                keep_opener,
                in_background,
            },
            WireWindowMessage::CloseSelf => Self::CloseSelf,
            WireWindowMessage::History(step) => Self::History(step.into()),
            WireWindowMessage::HistoryChanged => Self::HistoryChanged,
            WireWindowMessage::CopyText { text } => Self::CopyText { text },
            WireWindowMessage::Download { navigation, name } => Self::Download {
                navigation: navigation.into(),
                name,
            },
            WireWindowMessage::Disown { window_id } => Self::Disown { window_id },
            WireWindowMessage::State {
                window_id,
                url,
                closed,
            } => Self::State {
                window_id,
                url,
                closed,
            },
        }
    }
}

impl From<p::WireOpener> for WireOpener {
    fn from(v: p::WireOpener) -> Self {
        Self {
            window_id: v.window_id,
            url: v.url,
        }
    }
}

impl From<WireOpener> for p::WireOpener {
    fn from(v: WireOpener) -> Self {
        Self {
            window_id: v.window_id,
            url: v.url,
        }
    }
}

impl From<p::WireWindowContext> for WireWindowContext {
    fn from(v: p::WireWindowContext) -> Self {
        Self {
            opener: v.opener.map(Into::into),
            name: v.name,
            opened_by_page: v.opened_by_page,
            history: v.history.into(),
            attention: v.attention.into(),
        }
    }
}

impl From<WireWindowContext> for p::WireWindowContext {
    fn from(v: WireWindowContext) -> Self {
        Self {
            opener: v.opener.map(Into::into),
            name: v.name,
            opened_by_page: v.opened_by_page,
            history: v.history.into(),
            attention: v.attention.into(),
        }
    }
}

impl From<p::WireUndecodedPage> for WireUndecodedPage {
    fn from(v: p::WireUndecodedPage) -> Self {
        Self {
            bytes: v.bytes,
            content_type: v.content_type,
        }
    }
}

impl From<WireUndecodedPage> for p::WireUndecodedPage {
    fn from(v: WireUndecodedPage) -> Self {
        Self {
            bytes: v.bytes,
            content_type: v.content_type,
        }
    }
}

impl From<p::WireDocumentSource> for WireDocumentSource {
    fn from(v: p::WireDocumentSource) -> Self {
        Self {
            referrer: v.referrer,
            referrer_policy: v.referrer_policy,
            window: v.window.into(),
            undecoded: v.undecoded.map(Into::into),
        }
    }
}

impl From<WireDocumentSource> for p::WireDocumentSource {
    fn from(v: WireDocumentSource) -> Self {
        Self {
            referrer: v.referrer,
            referrer_policy: v.referrer_policy,
            window: v.window.into(),
            undecoded: v.undecoded.map(Into::into),
        }
    }
}

impl From<p::WirePageFilePart> for WirePageFilePart {
    fn from(v: p::WirePageFilePart) -> Self {
        Self {
            total: v.total,
            content_type: v.content_type,
            bytes: v.bytes,
        }
    }
}

impl From<WirePageFilePart> for p::WirePageFilePart {
    fn from(v: WirePageFilePart) -> Self {
        Self {
            total: v.total,
            content_type: v.content_type,
            bytes: v.bytes,
        }
    }
}
