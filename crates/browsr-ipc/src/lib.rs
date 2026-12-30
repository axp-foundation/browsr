//! Length-capped framed IPC transport, DoS caps, and `rkyv` + `bytecheck`
//! wire types shared between `browsr-host` and sandboxed renderers.

mod aligned;
mod app_id;
mod codec;
#[cfg(feature = "bench-cpu-clock")]
mod cpu_clock;
mod cursor_wire;
mod error;
#[cfg(unix)]
mod file_map;
#[cfg(target_os = "linux")]
mod font_slab;
mod frame;
mod history_wire;
#[cfg(unix)]
mod inherit;
mod input_wire;
mod ipc_stream;
mod limits;
#[cfg(target_os = "macos")]
mod macos_shm;
mod media_stream_wire;
mod media_wire;
mod menu_wire;
mod messages;
mod messages_oopif;
mod messages_permissions;
mod navigation_wire;
mod patch_limits;
mod pixels;
#[cfg(unix)]
mod poll;
mod proto_convert;
mod proto_convert_media;
#[cfg(unix)]
mod scm_rights;
#[cfg(target_os = "linux")]
mod sealed_memfd;
mod surface_transport;
#[cfg(unix)]
mod sync_transport;
mod transport;
mod window_wire;
#[cfg(target_os = "windows")]
mod windows_shm;
#[cfg(target_os = "windows")]
mod windows_spawn;

pub use app_id::set_current_process_app_user_model_id;
pub use codec::{
    decode_checked_patch, decode_checked_request, decode_checked_response, encode_checked_patch,
    encode_checked_request, encode_checked_response,
};
#[cfg(feature = "bench-cpu-clock")]
pub use cpu_clock::current_thread_cpu_time_ns;
pub use cursor_wire::WireCursor;
pub use error::IpcError;
#[cfg(unix)]
pub use file_map::ReadOnlyFileMap;
#[cfg(target_os = "linux")]
pub use font_slab::{
    MAX_FONT_SLAB_BYTES, MAX_FONT_SLAB_ENTRIES, SharedFontEntry, SharedFontSlab,
    SharedFontSlabBuilder,
};
pub use frame::{
    ArchivedHandshake, ArchivedSandboxAttestation, FrameHeader, Handshake, HandshakeResolver,
    MessageTag, SandboxAttestation,
};
pub use history_wire::{WireHistoryContext, WireHistoryEntry, WireHistoryStep};
#[cfg(unix)]
pub use inherit::{
    RENDERER_IPC_FD, adopt_inherited_stream, configure_child_ipc_fd, inheritable_socketpair,
    prepare_inherited_fd3,
};
pub use input_wire::{
    ArchivedWireInputEvent, ArchivedWireInputOutcome, ArchivedWireModifiers, MAX_COPIED_TEXT_BYTES,
    WireInputEvent, WireInputOutcome, WireModifiers,
};
pub use ipc_stream::{IpcReadHalf, IpcStream, IpcWriteHalf};
pub use limits::{
    FRAME_HEADER_BYTES, IPC_MAGIC, IPC_PROTOCOL_VERSION, MAX_FDS_PER_MSG, MAX_FRAME_BYTES,
    MAX_NODES_PER_PATCH, MAX_PIXEL_FRAME_BYTES, MAX_TREE_DEPTH,
};
#[cfg(target_os = "macos")]
pub use macos_shm::{MacOsShmMap, MacOsShmSurfaceTransport};
pub use media_stream_wire::{
    ArchivedWireAppendRules, ArchivedWireStreamInit, ArchivedWireStreamOrder,
    ArchivedWireStreamState, ArchivedWireStreamWork, MAX_STREAM_RANGES, NO_APPEND_LIMIT_US,
    WireAppendRules, WireStreamInit, WireStreamOrder, WireStreamState, WireStreamWork,
};
pub use media_wire::{
    ArchivedHostToMedia, ArchivedMediaToHost, ArchivedWireMediaInfo, ArchivedWireMediaPicture,
    ArchivedWireSoundBlock, ArchivedWireSoundStart, HostToMedia, MAX_MEDIA_PICTURE_BYTES,
    MAX_MEDIA_READ_BYTES, MAX_SOUND_BLOCK_FRAMES, MediaToHost, WireMediaInfo, WireMediaPicture,
    WireSoundBlock, WireSoundStart,
};
pub use menu_wire::{
    MAX_MENU_TEXT_CHARS, MAX_MENU_URL_BYTES, WireEditCommand, WireInputFollowUp, WireMenuField,
    WireMenuTarget,
};
pub use messages::{
    ArchivedHostToRenderer, ArchivedRendererToHost, ArchivedWireActionOp, ArchivedWireDialogEvent,
    ArchivedWireDialogKind, ArchivedWireFrameDiagnostics, ArchivedWireGeometryScrollDelta,
    ArchivedWireIdbDbSeed, ArchivedWireIdbOp, ArchivedWireMediaSound, ArchivedWireMediaSource,
    ArchivedWireNodeEntry, ArchivedWireNodeRef, ArchivedWireObservation,
    ArchivedWireProjectionPatch, ArchivedWireRealtimeCommand, ArchivedWireRealtimeEvent,
    ArchivedWireRect, ArchivedWireRequest, ArchivedWireResponse, ArchivedWireSubresourceHint,
    HostToRenderer, MAX_IDB_OPS_PER_REPLY, MAX_IDB_SEED_DBS, MAX_LOCAL_STORAGE_WRITES,
    MAX_REALTIME_COMMANDS_PER_TICK, MAX_SUBRESOURCE_CHUNK_BYTES, MAX_SUBRESOURCE_CREDITS,
    MAX_SUBRESOURCE_HINTS, MAX_UPLOAD_FILE_BYTES, NO_PARENT_SLOT, RendererToHost, WireActionOp,
    WireDialogEvent, WireDialogKind, WireFrameDiagnostics, WireGeometryScrollDelta, WireIdbDbSeed,
    WireIdbOp, WireMediaSound, WireMediaSource, WireNodeEntry, WireNodeRef, WireObservation,
    WireProjectionPatch, WireRealtimeCommand, WireRealtimeEvent, WireRect, WireRequest,
    WireResponse, WireSubresourceHint,
};
#[cfg(feature = "site-replay")]
pub use messages::{ArchivedWireVisibleBox, WireVisibleBox};
pub use messages_oopif::{
    ArchivedWireCrossProcessMessage, ArchivedWireOopifRect, WireCrossProcessMessage, WireOopifRect,
};
pub use messages_permissions::{
    ArchivedWireCredentialsMode, ArchivedWireGeolocationResult, ArchivedWirePermissionDecision,
    ArchivedWirePermissionKind, ArchivedWireSubresourceKind, WireCredentialsMode,
    WireGeolocationResult, WirePermissionDecision, WirePermissionKind, WireSubresourceKind,
    fnv1a_64_hex,
};
pub use navigation_wire::{
    ArchivedWireFormPost, ArchivedWireNavigation, WireDocumentSource, WireFormPost, WireNavigation,
    WireReferrer, WireUndecodedPage,
};
pub use patch_limits::check_patch_limits;
#[cfg(unix)]
pub use poll::{PollFlags, PollTarget, poll_fds};
#[cfg(target_os = "macos")]
pub use scm_rights::set_nosigpipe;
#[cfg(unix)]
pub use scm_rights::{current_euid, peer_uid, recv_with_fds, send_with_fds};
#[cfg(target_os = "linux")]
pub use sealed_memfd::SealedMemfdMap;
#[cfg(target_os = "linux")]
pub use surface_transport::MemfdSurfaceTransport;
pub use surface_transport::SharedSurfaceTransport;
#[cfg(unix)]
pub use sync_transport::SyncFramedTransport;
pub use transport::{FramedReader, FramedTransport, FramedWriter};
pub use window_wire::{
    ArchivedWirePageAttention, MAX_PAGE_FILE_PART_BYTES, WireOpener, WirePageAttention,
    WirePageFilePart, WireWindowContext, WireWindowMessage, is_window_id, window_id,
};
#[cfg(target_os = "windows")]
pub use windows_shm::{WindowsFileMappingMap, WindowsSurfaceTransport};
#[cfg(target_os = "windows")]
pub use windows_spawn::{
    CREATE_NO_WINDOW, WindowsAppContainerCapabilities, WindowsChildProcess, WindowsSpawnConfig,
    adopt_inherited_pipe_handle, create_appcontainer_capabilities,
    create_inheritable_named_pipe_pair, spawn_windows_child, spawn_windows_child_with_capabilities,
};
