//! Out-of-process renderer child entrypoint (`browsr renderer-child`).

use std::process::ExitCode;

use browsr_ipc::SandboxAttestation;

fn mk_attestation(
    backend: &str,
    (enforced, degraded, allow_jit): (bool, bool, bool),
    reason: Option<String>,
    stages_applied: Vec<String>,
    seccomp_instructions: u64,
    landlock_abi: Option<u8>,
) -> SandboxAttestation {
    SandboxAttestation {
        backend: backend.to_owned(),
        enforced,
        degraded,
        degraded_reason: reason,
        allow_jit,
        stages_applied,
        seccomp_instructions,
        landlock_abi,
        seatbelt_enforced: enforced && backend == "macos",
        appcontainer_enforced: enforced && backend == "windows",
    }
}

fn unenforced_attestation(allow_jit: bool) -> SandboxAttestation {
    mk_attestation(
        std::env::consts::OS,
        (false, true, allow_jit),
        Some("renderer started without --sandbox".to_owned()),
        Vec::new(),
        0,
        None,
    )
}

/// Adopt the inherited IPC socket descriptor, apply the OS sandbox when requested,
/// and serve `CoreRenderer` commands until the host closes the transport.
#[cfg(unix)]
pub fn run_renderer_child(
    ipc_fd: u64,
    sandbox: bool,
    allow_degraded_sandbox: bool,
    allow_jit: bool,
    parent_pid: Option<u32>,
) -> ExitCode {
    match run_renderer_child_inner(
        ipc_fd,
        sandbox,
        allow_degraded_sandbox,
        allow_jit,
        parent_pid,
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("browsr renderer-child failed: {err}");
            ExitCode::from(1)
        }
    }
}

/// Adopt the inherited Windows Named Pipe handle, apply the Windows sandbox when requested,
/// and serve `CoreRenderer` commands until the host closes the transport.
#[cfg(windows)]
pub fn run_renderer_child(
    ipc_fd: u64,
    sandbox: bool,
    allow_degraded_sandbox: bool,
    allow_jit: bool,
    parent_pid: Option<u32>,
) -> ExitCode {
    match run_renderer_child_windows(
        ipc_fd,
        sandbox,
        allow_degraded_sandbox,
        allow_jit,
        parent_pid,
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("browsr renderer-child failed: {err}");
            ExitCode::from(1)
        }
    }
}

/// Reject `renderer-child` on platforms without native IPC adoption support.
#[cfg(not(any(unix, windows)))]
pub fn run_renderer_child(
    _ipc_fd: u64,
    _sandbox: bool,
    _allow_degraded_sandbox: bool,
    _allow_jit: bool,
    _parent_pid: Option<u32>,
) -> ExitCode {
    eprintln!("browsr renderer-child is unsupported on this platform");
    ExitCode::from(1)
}

#[cfg(windows)]
fn run_renderer_child_windows(
    ipc_handle: u64,
    sandbox: bool,
    allow_degraded_sandbox: bool,
    allow_jit: bool,
    _parent_pid: Option<u32>,
) -> Result<(), String> {
    use browsr_engine_core::CoreRenderer;
    use browsr_host::DEFAULT_RENDERER_BUILD_ID;
    use browsr_ipc::{FramedTransport, adopt_inherited_pipe_handle};
    use browsr_sandbox::SandboxProfile;

    if allow_degraded_sandbox && !sandbox {
        return Err("--allow-degraded-sandbox requires --sandbox".to_owned());
    }
    let raw_handle = usize::try_from(ipc_handle)
        .map_err(|_| format!("invalid inherited Windows pipe handle {ipc_handle}"))?;
    if raw_handle == 0 {
        return Err("invalid null inherited Windows pipe handle".to_owned());
    }

    let attestation = if sandbox {
        let profile = SandboxProfile {
            allow_jit,
            ..SandboxProfile::default()
        };
        let report = browsr_sandbox::apply_cross_os_sandbox(&profile)
            .map_err(|err| format!("failed to apply Windows renderer sandbox: {err}"))?;
        let enforced = report.is_enforced();
        if !enforced && !allow_degraded_sandbox {
            return Err(format!(
                "Windows renderer sandbox did not report enforced status: {:?}",
                report.status
            ));
        }
        mk_attestation(
            "windows",
            (enforced, !enforced, allow_jit),
            (!enforced).then(|| format!("windows status: {:?}", report.status)),
            vec!["appcontainer".to_owned(), "job_object".to_owned()],
            0,
            None,
        )
    } else {
        unenforced_attestation(allow_jit)
    };

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .map_err(|err| format!("failed to build renderer Tokio runtime: {err}"))?;

    rt.block_on(async move {
        let stream = adopt_inherited_pipe_handle(raw_handle)
            .map_err(|err| format!("failed to adopt inherited pipe handle {raw_handle}: {err}"))?;
        let mut renderer = CoreRenderer::new();
        renderer.set_allow_jit(allow_jit);
        renderer.set_sandbox_attestation(attestation);
        renderer
            .serve_loop(FramedTransport::new(stream), DEFAULT_RENDERER_BUILD_ID)
            .await
            .map_err(|err| err.to_string())
    })
}

#[cfg(target_os = "linux")]
const SYSTEM_FONT_CANDIDATES: &[(&str, u16, bool, &str)] = &[
    (
        "DejaVu Sans",
        400,
        false,
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ),
    (
        "DejaVu Sans",
        700,
        false,
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    ),
    (
        "DejaVu Sans Mono",
        400,
        false,
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    ),
    (
        "DejaVu Sans Mono",
        700,
        false,
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf",
    ),
    (
        "Noto Sans",
        400,
        false,
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    ),
];

#[cfg(target_os = "linux")]
fn load_renderer_font_slab() -> Option<browsr_ipc::SharedFontSlab> {
    use browsr_engine_core::{BUNDLED_LIBERATION_FONTS, BUNDLED_ORLO_FONTS};
    use browsr_ipc::{SharedFontSlab, SharedFontSlabBuilder};

    let mut builder = SharedFontSlabBuilder::new();
    let mut loaded = 0usize;
    for face in BUNDLED_LIBERATION_FONTS.iter().chain(BUNDLED_ORLO_FONTS) {
        if !face.bytes.is_empty()
            && builder
                .add_font(face.family, face.weight, face.italic, face.bytes)
                .is_ok()
        {
            loaded += 1;
        }
    }
    for &(family, weight, italic, path) in SYSTEM_FONT_CANDIDATES {
        if let Ok(bytes) = std::fs::read(path)
            && !bytes.is_empty()
            && builder.add_font(family, weight, italic, &bytes).is_ok()
        {
            loaded += 1;
        }
    }
    if loaded == 0 {
        return None;
    }
    SharedFontSlab::from_fd(builder.seal_to_memfd().ok()?).ok()
}

/// Adopt the inherited IPC socket `ipc_fd` for blocking use.
#[cfg(unix)]
pub(crate) fn adopt_blocking_stream(ipc_fd: u64) -> Result<std::os::unix::net::UnixStream, String> {
    let raw_fd =
        i32::try_from(ipc_fd).map_err(|_| format!("invalid inherited Unix ipc fd {ipc_fd}"))?;
    let stream = browsr_ipc::adopt_inherited_stream(raw_fd)
        .map_err(|err| format!("failed to adopt inherited ipc fd {raw_fd}: {err}"))?;
    stream
        .set_nonblocking(false)
        .map_err(|err| format!("failed to set ipc stream blocking: {err}"))?;
    Ok(stream)
}

/// Lock this process down and return the post-apply child attestation.
#[cfg(target_os = "linux")]
pub(crate) fn apply_child_sandbox(
    stream: &std::os::unix::net::UnixStream,
    profile: browsr_sandbox::SandboxProfile,
    allow_degraded_sandbox: bool,
    parent_pid: Option<u32>,
) -> Result<SandboxAttestation, String> {
    use std::os::fd::AsRawFd as _;

    use browsr_sandbox::{SandboxApplyOptions, apply_renderer_sandbox};

    let base_options = SandboxApplyOptions::strict().with_allow_degraded(allow_degraded_sandbox);
    let options = match parent_pid {
        Some(ppid) => base_options.with_expected_parent_pid(ppid),
        None => base_options,
    };
    let raw_fd =
        u32::try_from(stream.as_raw_fd()).map_err(|_| "adopted ipc fd is negative".to_owned())?;
    let report = apply_renderer_sandbox(&profile, &options, raw_fd.max(2))
        .map_err(|err| format!("failed to apply renderer sandbox: {err}"))?;
    if report.degraded {
        eprintln!(
            "WARNING: event=sandbox_degraded_active backend={} landlock_status={:?}",
            report.backend.as_str(),
            report.landlock_status
        );
    }
    let landlock_abi = report.landlock_status.and_then(|s| match s {
        browsr_sandbox::LandlockStatus::FullyEnforced => Some(5),
        browsr_sandbox::LandlockStatus::PartiallyEnforced => Some(1),
        browsr_sandbox::LandlockStatus::Unsupported => None,
    });
    Ok(mk_attestation(
        report.backend.as_str(),
        (
            !report.stages_applied.is_empty(),
            report.degraded,
            profile.allow_jit,
        ),
        report
            .degraded
            .then(|| format!("landlock_status={:?}", report.landlock_status)),
        report
            .stages_applied
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
        report.seccomp_instructions as u64,
        landlock_abi,
    ))
}

/// Lock this process down with the OS sandbox and return the post-apply attestation.
#[cfg(all(unix, not(target_os = "linux")))]
pub(crate) fn apply_child_sandbox(
    _stream: &std::os::unix::net::UnixStream,
    profile: browsr_sandbox::SandboxProfile,
    allow_degraded_sandbox: bool,
    _parent_pid: Option<u32>,
) -> Result<SandboxAttestation, String> {
    let report = browsr_sandbox::apply_cross_os_sandbox(&profile)
        .map_err(|err| format!("failed to apply cross-OS renderer sandbox: {err}"))?;
    let enforced = report.is_enforced();
    if !enforced && !allow_degraded_sandbox {
        return Err(format!(
            "cross-OS renderer sandbox did not report enforced status: backend={} status={:?}",
            report.backend, report.status
        ));
    }
    Ok(mk_attestation(
        report.backend,
        (enforced, !enforced, profile.allow_jit),
        (!enforced).then(|| format!("status={:?}", report.status)),
        vec!["seatbelt".to_owned()],
        0,
        None,
    ))
}

#[cfg(unix)]
fn run_renderer_child_inner(
    ipc_fd: u64,
    sandbox: bool,
    allow_degraded_sandbox: bool,
    allow_jit: bool,
    parent_pid: Option<u32>,
) -> Result<(), String> {
    use browsr_engine_core::CoreRenderer;
    use browsr_host::DEFAULT_RENDERER_BUILD_ID;
    use browsr_ipc::SyncFramedTransport;
    use browsr_sandbox::SandboxProfile;

    if allow_degraded_sandbox && !sandbox {
        return Err("--allow-degraded-sandbox requires --sandbox".to_owned());
    }
    let stream = adopt_blocking_stream(ipc_fd)?;

    #[cfg(target_os = "linux")]
    let font_slab = load_renderer_font_slab();

    let attestation = if sandbox {
        browsr_engine_core::preload_system_fonts();
        let profile = SandboxProfile {
            allow_jit,
            ..SandboxProfile::default()
        };
        apply_child_sandbox(&stream, profile, allow_degraded_sandbox, parent_pid)?
    } else {
        unenforced_attestation(allow_jit)
    };

    let mut renderer = CoreRenderer::new();
    renderer.set_allow_jit(allow_jit);
    renderer.set_sandbox_attestation(attestation);
    #[cfg(target_os = "linux")]
    if let Some(slab) = font_slab {
        renderer.set_font_slab(slab);
    }
    renderer
        .serve_loop_sync(SyncFramedTransport::new(stream), DEFAULT_RENDERER_BUILD_ID)
        .map_err(|err| err.to_string())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn rejects_allow_degraded_sandbox_without_sandbox() {
        let err = run_renderer_child_inner(0, false, true, false, None)
            .expect_err("degraded sandbox without --sandbox must fail");
        assert!(err.contains("--allow-degraded-sandbox requires --sandbox"));
    }

    #[test]
    fn rejects_out_of_range_unix_fd() {
        let err = run_renderer_child_inner(u64::MAX, false, false, false, None)
            .expect_err("out-of-range unix fd must fail");
        assert!(err.contains("invalid inherited Unix ipc fd"));
    }
}
