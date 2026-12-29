//! Unified authoritative browser command layer shared by AXP providers,
//! `browser.ui.*` chrome controls, and host-internal callers.

mod advanced;
mod bookmarks_history;
mod downloads;
mod envelope;
mod form_resend;
mod groups_workspaces;
mod idempotency;
mod interaction;
mod load_failure;
mod navigation;
mod page_area;
mod page_history;
mod page_windows;
mod permissions;
mod presentation;
mod privacy_creds;
mod profiles;
mod registry;
mod save_address;
mod settings;
pub(crate) mod settings_migrate;
pub(crate) mod settings_schema;
mod tabs;
mod tabs_ext;
mod wake;
mod wave8;
mod wave8_recovery;
mod windows;

pub(crate) use advanced::presentation_mode_label;
pub use advanced::{DiagnosticsSummary, ExtensionSummary, FrameSummary};
pub use bookmarks_history::{BookmarkRemoveResult, ClearHistoryResult};
pub use downloads::DownloadSummary;
pub use envelope::{
    ActorContext, BrowserCommandService, CloseTabResult, ExecOptions, NavCommandResult,
    TabCommandResult,
};
pub(crate) use form_resend::SentForm;
pub use groups_workspaces::UpdateTabGroupParams;
pub(crate) use groups_workspaces::{TAB_GROUPS_URI, WORKSPACES_URI};
pub use idempotency::{COMMAND_IDEMPOTENCY_CAPACITY, CommandIdempotencyStore};
pub(crate) use navigation::{MAX_SCRIPT_REDIRECTS, NavKind};
pub(crate) use page_history::take_history_news;
pub use permissions::PermissionSummary;
pub use presentation::{AttachPresentationResult, DetachPresentationResult, PresentationMode};
pub(crate) use privacy_creds::{COOKIES_URI, CREDENTIALS_URI};
pub use profiles::ProfileSummary;
pub use registry::{
    AuthorityKind, ExposureClass, OPERATION_REGISTRY, OperationSpec, find_operation_spec,
};
pub use save_address::SaveAddress;
pub use settings::{SettingUpdateResult, SettingsSnapshot};
pub use settings_migrate::migrate_legacy_settings_if_empty;
pub use tabs_ext::{ClosedTabEntry, MAX_CLOSED_TABS, TabFlagResult};
pub(crate) use wave8::{AI_URI, PROMPTS_URI, SYNC_URI};
pub use wave8::{
    AiStatusSummary, AiSummaryResult, PromptResolution, PromptResponseResult, SyncPullResult,
    SyncPushResult, SyncStatusSummary,
};
pub(crate) use wave8_recovery::RECOVERY_URI;
pub use wave8_recovery::{ClearCrashesResult, ReceiptsInspection};
pub use windows::{CloseWindowResult, DEFAULT_WINDOW_ID, WindowRecord};
