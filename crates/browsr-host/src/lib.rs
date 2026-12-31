//! Trusted browser host coordinating AXP `1.0` sessions, authoritative
//! `FrameTree` ownership, human/agent control arbitration, and brokered services.

mod activation;
mod adapter;
mod app_dispatcher;
mod app_dispatcher_handlers;
mod backend_router;
mod batch;
mod cache;
mod capture_mask;
#[cfg(any(feature = "ext", feature = "ai", feature = "sync"))]
mod cli_bridge;
mod commands;
mod compat_sidecar;
mod control;
mod cosmetic;
mod crash_store;
mod downloads;
mod error;
mod frame_tree;
mod geolocation;
mod har;
mod held_commands;
mod in_process_adapter;
mod lifecycle;
mod link_router;
mod live_loop;
mod live_settle;
mod live_turn;
mod media_file;
mod media_player;
mod media_sound;
#[cfg(any(unix, windows))]
mod multi_process_adapter;
#[cfg(any(unix, windows))]
mod multi_process_nav;
mod oopif;
mod oopif_bridge;
mod oopif_bridge_attention;
mod oopif_bridge_commit;
mod oopif_bridge_input;
mod oopif_bridge_navigate;
mod oopif_bridge_release;
mod oopif_bridge_resize;
mod oopif_bridge_routing;
mod oopif_bridge_security;
mod oopif_bridge_tick;
mod os_keyring;
mod page_cursor;
mod permissions;
mod process_pool;
mod profile_registry;
mod realtime_bridge;
mod receipts;
#[cfg(any(unix, windows))]
mod runtime_factory;
mod security_policy;
mod server;
mod shell_control;
mod socket_adapter;
mod sound_out;
#[cfg(any(unix, windows))]
mod spawn;
#[cfg(any(unix, windows))]
mod supervisor;
mod updater;
mod updater_client;
mod updater_extract;
mod validity;
mod vault;
mod viewer;
mod webauthn;
mod window_context;
mod window_message;

pub use activation::{TRANSIENT_ACTIVATION_WINDOW, UserActivationState};
pub use adapter::{
    ActRequest, ActionResult, CaptureResult, EngineAdapter, FrameTickResult, InputResult,
    NavigatedState, SettledState, WatermarkState,
};
pub use app_dispatcher::HostAppDispatcher;
pub use backend_router::{
    BackendUsageMetrics, CompatOptInResult, EngineBackendRouter, MAX_CAPABILITY_LOG_ENTRIES,
};
pub use batch::{
    BatchResult, BatchStep, MAX_BATCH_STEPS, derive_step_op_id, execute_bounded_batch,
};
pub use browsr_store::{BrowserStore, StoredTabRecord, UndoEntry};
pub use cache::{
    CachedObservation, DEFAULT_CONFIRM_REVISION_TIMEOUT, DEFAULT_SETTLE_MAX_WAIT_MS,
    DEFAULT_SETTLE_QUIET_WINDOW_MS, MAX_SETTLE_MAX_WAIT_MS, MAX_SETTLE_QUIET_WINDOW_MS,
    ObservationCache, ObserveConsistency,
};
#[cfg(feature = "ai")]
pub use cli_bridge::{
    AiCompletionReport, AiLiveRequest, AiStatusReport, ai_ask, ai_frame_content, ai_status,
    ai_summarize,
};
#[cfg(feature = "ext")]
pub use cli_bridge::{
    ExtCliSummary, ExtMatchedScript, ExtUrlCheckReport, ext_check_url, ext_install_mv3, ext_list,
    ext_uninstall,
};
#[cfg(feature = "sync")]
pub use cli_bridge::{
    SyncBackendChoice, SyncRunReport, SyncStatusReport, sync_init, sync_pull, sync_push,
    sync_status,
};
pub use commands::{
    ActorContext, AiStatusSummary, AiSummaryResult, AttachPresentationResult, AuthorityKind,
    BookmarkRemoveResult, BrowserCommandService, COMMAND_IDEMPOTENCY_CAPACITY, ClearCrashesResult,
    ClearHistoryResult, CloseTabResult, CloseWindowResult, ClosedTabEntry, CommandIdempotencyStore,
    DetachPresentationResult, DiagnosticsSummary, DownloadSummary, ExecOptions, ExposureClass,
    ExtensionSummary, FrameSummary, NavCommandResult, OPERATION_REGISTRY, OperationSpec,
    PermissionSummary, PresentationMode, ProfileSummary, PromptResolution, PromptResponseResult,
    ReceiptsInspection, SaveAddress, SettingUpdateResult, SettingsSnapshot, SyncPullResult,
    SyncPushResult, SyncStatusSummary, TabCommandResult, TabFlagResult, WindowRecord,
    find_operation_spec, migrate_legacy_settings_if_empty,
};
pub use compat_sidecar::{CompatSidecarAdapter, CompatSidecarConfig};
pub use control::{
    ControlArbiter, DEFAULT_TAKEOVER_DRAIN_MS, InFlightGuard, InFlightOp, TabInFlightTracker,
    TakeoverPhase, host_protocol_version,
};
pub use cosmetic::cosmetic_rules_for_url;
pub use crash_store::{
    CRASH_DEDUP_WINDOW_SECS, CrashStore, MAX_CRASH_REPORT_BYTES, MAX_CRASH_REPORTS, submit_report,
};
pub use downloads::{
    DEFAULT_MAX_DOWNLOAD_BYTES, DownloadManager, DownloadManagerConfig, DownloadRequest,
    DownloadStore, MAX_DOWNLOAD_HISTORY_ENTRIES, PendingDownload, StoredDownload,
    allocate_unique_part_path, apply_best_effort_quarantine, resolve_default_download_dir,
};
pub use error::HostError;
pub use frame_tree::{FrameEntry, FrameTree, RectF32};
pub use geolocation::{
    DEFAULT_PERMISSION_PROMPT_TIMEOUT, DisabledProvider, GeolocationError, GeolocationErrorCode,
    GeolocationPosition, GeolocationProvider, MockGeolocationProvider, PendingPermissionSummary,
    PermissionPromptCoordinator, PermissionRequestParams,
};
pub use har::{MAX_HAR_ENTRIES, export_har_1_2};
pub use held_commands::PageCommands;
pub use in_process_adapter::InProcessTestAdapter;
pub use lifecycle::{DemotionOutcome, TabLifecycleController, WakeOutcome};
pub use link_router::{
    HostPattern, LinkRouteRule, LinkRouter, RouteDecision, RouteSource,
    apply_cross_profile_isolation,
};
pub use live_loop::{
    BACKGROUND_TAB_INTERVAL_MS, FOREGROUND_RAF_INTERVAL_MS, HistoryNavKind, LiveBgEvent,
    LiveTabScheduler, TabFrameUpdate, spawn_headless_live_loop,
};
pub use live_settle::run_tabs_until_quiet;
#[cfg(any(unix, windows))]
pub use multi_process_adapter::MultiProcessEngine;
#[cfg(any(unix, windows))]
pub use multi_process_nav::RendererCrash;
pub use oopif::{OpenerEdge, OpenerOp, OpenerRegistry};
pub use oopif_bridge::{
    CRASHED_SITE_ERROR_HTML, CrashedOopifSlot, OopifFrameBinding, OopifProcessPoolBridge,
    OopifRouteDecision, classify_child_frame_site,
};
pub use oopif_bridge_security::{
    MAX_CROSS_PROCESS_PAYLOAD_BYTES, MAX_PORTS_PER_MESSAGE, MAX_PORTS_PER_PROCESS,
    MAX_QUEUED_MESSAGES_PER_PROCESS,
};
pub use os_keyring::{FallbackVaultKeyring, KeyringBackend, KeyringManager, OsKeyringBackend};
#[cfg(target_os = "linux")]
pub use page_cursor::cursor_kind;
pub use permissions::{AgentGrantBroker, SitePermissionBroker, StoredPermission};
pub use process_pool::{
    BfCacheEntry, CoopCoepGroup, MAX_PROCESS_SLOTS, ProcessSlotId, ProcessSwapOutcome,
    SiteInstanceKey, SiteProcessPool,
};
pub use profile_registry::{
    ProfileContext, ProfileKind, ProfileRegistry, validate_profile_id_or_ephemeral,
};
pub use realtime_bridge::*;
pub use receipts::{DispatchDecision, HOT_RECEIPT_CAPACITY, OutcomeWrite, ReceiptLedger};
#[cfg(any(unix, windows))]
pub use runtime_factory::{
    DEFAULT_CRASH_CHANNEL_CAPACITY, RendererCrashEvent, RuntimeConfig, RuntimeEngine, RuntimeError,
    RuntimeFactory, RuntimeHandle, attestation_to_report, check_child_attestation,
};
pub use security_policy::{ChildProcessSecurityPolicy, PostMessageRequest, StampedPostMessage};
#[cfg(target_os = "linux")]
pub use server::run_sideband_accept_loop;
pub use server::{
    BROWSER_CAPABILITIES, BrowserServerOptions, BrowserServerState, BrowserStateProvider,
    CapturePermitGate, CapturePermitToken, ChromeFrameRenderRequest, ChromeFrameRenderer,
    HostSubsystems, M1_BROWSER_CAPABILITIES, MCP_DEFAULT_BROWSER_CAPABILITIES, NavigationPlan,
    TabRecord, TabSnapshot, build_browser_app_state,
    build_browser_app_state_and_state_with_options, build_browser_app_state_with_options,
    build_browser_provider, build_browser_runtime, build_browser_runtime_with_options,
    decode_hex_opaque_ref, detect_challenge_interstitial, detect_challenge_interstitial_multi,
    dispatch_browser_capability, encode_hex, mint_surface_token, ui_sensitive_rects_to_present,
    validate_profile_id,
};
#[cfg(feature = "sync")]
pub use server::{LiveSyncEngine, SyncStatus};
#[cfg(unix)]
pub use server::{serve_browser_unix, serve_browser_unix_with_shutdown};
pub use shell_control::{
    CrossOsShellControlServer, SHELL_CONTROL_IO_TIMEOUT, TcpShellControlServer,
    send_shell_control_request_tcp, validate_shell_control_command,
};
#[cfg(unix)]
pub use shell_control::{ShellControlServer, send_shell_control_request};
pub use socket_adapter::{
    ClickSelectorOutcome, MAX_SUBRESOURCE_ROUNDS, QuerySelectorTextOutcome, SocketPairAdapter,
    TickFrameOutcome, serve_renderer_loop,
};
#[cfg(any(unix, windows))]
pub use spawn::{
    ChildExitStatus, ChildRendererConfig, ChildRendererHandle, DEFAULT_RENDERER_BUILD_ID,
    spawn_renderer_child,
};
#[cfg(any(unix, windows))]
pub use supervisor::SupervisedRenderer;
pub use updater::{
    RELEASE_PUBLIC_KEYS, SemVer, UpdateManifest, canonical_manifest_payload, is_newer_version,
    parse_semver, verify_artifact_sha256, verify_manifest_with_keyring, verify_update_manifest,
};
pub use updater_client::{UpdateClient, UpdateClientConfig};
pub use updater_extract::{
    MAX_UNPACKED_BYTES, MAX_UNPACKED_FILES, apply_staged_binary, extract_tar_gz_safe,
    extract_zip_safe,
};
pub use validity::{MAX_VALIDITY_NODES, NO_PARENT, NodeValidityTable, ValidityEntry};
pub use vault::{CredentialVault, VaultSecret, derive_key_pbkdf2};
#[cfg(target_os = "linux")]
pub use viewer::{
    TakeoverSnapshot, ViewerBridge, attach_and_takeover, publish_live_frame, release_to_agent,
};
pub use viewer::{dispatch_viewer_input, translate_viewer_input, wire_edit_command};
pub use webauthn::{ValidatedWebAuthnRequest, WebAuthnBroker, WebAuthnRequest};
pub use window_message::WindowMessage;
