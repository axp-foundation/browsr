//! Entry of the process that decodes one media file (`axp-browser media-child`).

use std::process::ExitCode;

/// Serve the host over the inherited IPC descriptor until the host closes it.
pub(crate) fn run_media_child(
    ipc_fd: u64,
    sandbox: bool,
    allow_degraded_sandbox: bool,
    parent_pid: Option<u32>,
) -> ExitCode {
    match serve(ipc_fd, sandbox, allow_degraded_sandbox, parent_pid) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("axp-browser media-child failed: {err}");
            ExitCode::from(1)
        }
    }
}

#[cfg(unix)]
fn serve(
    ipc_fd: u64,
    sandbox: bool,
    allow_degraded_sandbox: bool,
    parent_pid: Option<u32>,
) -> Result<(), String> {
    use axp_browser_host::DEFAULT_RENDERER_BUILD_ID;
    use axp_browser_ipc::SyncFramedTransport;

    let stream = crate::renderer_child::adopt_blocking_stream(ipc_fd)?;
    if sandbox {
        crate::renderer_child::apply_child_sandbox(
            &stream,
            axp_browser_sandbox::SandboxProfile::default(),
            allow_degraded_sandbox,
            parent_pid,
        )?;
    } else if allow_degraded_sandbox {
        return Err("--allow-degraded-sandbox requires --sandbox".to_owned());
    }
    let mut transport = SyncFramedTransport::new(stream);
    transport
        .handshake_renderer(DEFAULT_RENDERER_BUILD_ID)
        .map_err(|err| err.to_string())?;
    axp_browser_media::serve_media(transport).map_err(|err| err.to_string())
}

#[cfg(windows)]
fn serve(
    ipc_handle: u64,
    sandbox: bool,
    allow_degraded_sandbox: bool,
    _parent_pid: Option<u32>,
) -> Result<(), String> {
    use axp_browser_host::DEFAULT_RENDERER_BUILD_ID;
    use axp_browser_ipc::{
        FramedTransport, HostToMedia, IpcError, MediaToHost, adopt_inherited_pipe_handle,
    };

    struct BlockingLink {
        runtime: tokio::runtime::Runtime,
        transport: FramedTransport,
    }

    impl axp_browser_media::MediaLink for BlockingLink {
        fn recv(&mut self) -> Result<HostToMedia, IpcError> {
            self.runtime.block_on(self.transport.recv_for_media())
        }

        fn send(&mut self, message: &MediaToHost) -> Result<(), IpcError> {
            self.runtime
                .block_on(self.transport.send_from_media(message))
        }
    }

    if allow_degraded_sandbox && !sandbox {
        return Err("--allow-degraded-sandbox requires --sandbox".to_owned());
    }
    let raw_handle = usize::try_from(ipc_handle)
        .ok()
        .filter(|handle| *handle != 0)
        .ok_or_else(|| format!("invalid inherited Windows pipe handle {ipc_handle}"))?;
    if sandbox {
        let profile = axp_browser_sandbox::SandboxProfile::default();
        let report = axp_browser_sandbox::apply_cross_os_sandbox(&profile)
            .map_err(|err| format!("failed to apply Windows media sandbox: {err}"))?;
        if !report.is_enforced() {
            return Err(format!(
                "Windows media sandbox did not report enforced status: {:?}",
                report.status
            ));
        }
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .map_err(|err| format!("failed to build media Tokio runtime: {err}"))?;
    let transport = runtime.block_on(async {
        let stream = adopt_inherited_pipe_handle(raw_handle)
            .map_err(|err| format!("failed to adopt inherited pipe handle {raw_handle}: {err}"))?;
        let mut transport = FramedTransport::new(stream);
        transport
            .handshake_renderer(DEFAULT_RENDERER_BUILD_ID)
            .await
            .map_err(|err| err.to_string())?;
        Ok::<_, String>(transport)
    })?;
    axp_browser_media::serve_media(BlockingLink { runtime, transport })
        .map_err(|err| err.to_string())
}

#[cfg(not(any(unix, windows)))]
fn serve(
    _ipc_fd: u64,
    _sandbox: bool,
    _allow_degraded_sandbox: bool,
    _parent_pid: Option<u32>,
) -> Result<(), String> {
    Err("media-child is unsupported on this platform".to_owned())
}
