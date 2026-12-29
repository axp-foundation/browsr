//! Authoritative application command, query, receipt, port, and pure policy layer for `browsr`.

mod command;
mod error;
mod policy;
mod port;
mod receipt;
mod settings_policy;

pub use command::{
    ActorContext, AgentControlAction, BookmarkCommand, BrowserCommand, BrowserQuery,
    CommandContext, DownloadCommand, FormResendPayload, HistoryClearScope, PermissionCommand,
    QueryResponse,
};
pub use error::AppError;
pub use policy::{
    HOME_URL, MAX_ZOOM_DELTA_MILLI, ZOOM_DEFAULT_MILLI, ZOOM_MAX_MILLI, ZOOM_MIN_MILLI,
    ZOOM_STEP_MILLI, clamp_zoom_milli, format_view_source_html, is_known_setting_key,
    is_view_source_url, next_sidebar_mode, resolve_default_tab_url, setting_category,
    step_zoom_milli,
};
pub use port::{AppDispatcher, AppFuture, PersistencePort};
pub use receipt::{DomainEvent, ExecutionReceipt};
pub use settings_policy::{
    NormalizedSetting, is_allowed_desktop_control_command, normalize_setting_for_host,
};
