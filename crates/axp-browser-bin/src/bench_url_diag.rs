//! Per-frame timeout diagnostics collection and formatting for `axp-browser bench-url`.

use axp_browser_host::SocketPairAdapter;
use serde::Serialize;

/// Per-frame diagnostic snapshot emitted when `bench-url` times out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FrameTimeoutDiagnostic {
    /// Frame URL (document URL or `about:blank`).
    pub url: String,
    /// Current `document.readyState` value (`"loading"`, `"interactive"`, or `"complete"`).
    pub ready_state: String,
    /// First JavaScript error recorded on this frame, if any.
    pub first_script_error: Option<String>,
    /// Most recent JavaScript error recorded on this frame, if any.
    pub last_script_error: Option<String>,
    /// Unhandled promise rejection reasons recorded on this frame.
    pub unhandled_rejections: Vec<String>,
    /// `console.error(...)` messages recorded on this frame.
    pub console_errors: Vec<String>,
    /// Open/in-flight request URLs known to this frame.
    pub open_requests: Vec<String>,
}

/// Collect per-frame diagnostics from the renderer and host when `bench-url` times out.
pub(crate) async fn collect_timeout_diagnostics(
    adapter: &SocketPairAdapter,
    frame_id: u64,
    first_script_error: Option<&str>,
    last_script_error: Option<&str>,
) -> Vec<FrameTimeoutDiagnostic> {
    let raw = adapter
        .query_frame_diagnostics(frame_id)
        .await
        .unwrap_or_default();
    let mut out: Vec<FrameTimeoutDiagnostic> = raw
        .into_iter()
        .enumerate()
        .map(|(idx, f)| FrameTimeoutDiagnostic {
            url: f.url,
            ready_state: f.ready_state,
            first_script_error: f.first_script_error.or_else(|| {
                if idx == 0 {
                    first_script_error.map(str::to_owned)
                } else {
                    None
                }
            }),
            last_script_error: f.last_script_error.or_else(|| {
                if idx == 0 {
                    last_script_error.map(str::to_owned)
                } else {
                    None
                }
            }),
            unhandled_rejections: f.unhandled_rejections,
            console_errors: f.console_errors,
            open_requests: f.open_requests,
        })
        .collect();
    let host_in_flight = adapter.in_flight_fetch_count(frame_id);
    if let Some(top) = out.first_mut()
        && host_in_flight > 0
        && top.open_requests.is_empty()
    {
        top.open_requests
            .push(format!("{host_in_flight} in-flight host request(s)"));
    }
    out
}

/// Emit a concise per-frame timeout diagnostic summary to `stderr`.
pub(crate) fn print_timeout_diagnostics(diags: &[FrameTimeoutDiagnostic]) {
    eprintln!(
        "axp-browser bench-url: timeout diagnostics ({} frame(s)):",
        diags.len()
    );
    for (idx, f) in diags.iter().enumerate() {
        eprintln!(
            "  frame[{idx}] url={} readyState={} open_requests={}",
            f.url,
            f.ready_state,
            f.open_requests.len()
        );
        if let Some(ref err) = f.first_script_error {
            eprintln!("    first_script_error: {err}");
        }
        if let Some(ref err) = f.last_script_error {
            eprintln!("    last_script_error: {err}");
        }
        for rej in &f.unhandled_rejections {
            eprintln!("    unhandled_rejection: {rej}");
        }
        for ce in &f.console_errors {
            eprintln!("    console_error: {ce}");
        }
        for req in &f.open_requests {
            eprintln!("    open_request: {req}");
        }
    }
}

/// Visible layout box record emitted by `axp-browser bench-url` under `site-replay`.
#[cfg(feature = "site-replay")]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VisibleBox {
    /// Deterministic tag path from `body` (e.g. `body>div:nth(0)>h1:nth(0)`).
    pub path: String,
    /// Trimmed normalized text snippet (first 60 chars, collapsed whitespace).
    pub text: String,
    /// Viewport-relative left edge in CSS pixels, rounded to 1 decimal.
    pub x: f32,
    /// Viewport-relative top edge in CSS pixels, rounded to 1 decimal.
    pub y: f32,
    /// Box width in CSS pixels, rounded to 1 decimal.
    pub w: f32,
    /// Box height in CSS pixels, rounded to 1 decimal.
    pub h: f32,
}

/// Query visible layout boxes touching the first two `1280x720` screens.
#[cfg(feature = "site-replay")]
pub(crate) async fn collect_visible_boxes(
    adapter: &SocketPairAdapter,
    frame_id: u64,
) -> Vec<VisibleBox> {
    adapter
        .query_visible_boxes(frame_id)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|b| VisibleBox {
            path: b.path,
            text: b.text,
            x: b.x,
            y: b.y,
            w: b.w,
            h: b.h,
        })
        .collect()
}

/// Wait for pending `<img>` and CSS image URLs to finish loading before taking a screenshot.
#[cfg(feature = "site-replay")]
pub(crate) async fn wait_for_visible_images(
    adapter: &SocketPairAdapter,
    frame_id: &mut u64,
    current_url: &mut String,
    st: &mut crate::bench_url::BenchState,
) -> Result<(), String> {
    use std::time::{Duration, Instant};

    const IMAGE_WAIT_MAX_DURATION: Duration = Duration::from_secs(2);
    let img_deadline = st.deadline.min(Instant::now() + IMAGE_WAIT_MAX_DURATION);
    let _ =
        crate::bench_url::drain_all_subresources(adapter, frame_id, current_url, Vec::new(), st)
            .await?;
    loop {
        let had_subresources =
            crate::bench_url::step_tick(adapter, frame_id, current_url, st).await?;
        let in_flight = adapter.in_flight_fetch_count(*frame_id);
        let pending_images = adapter
            .query_frame_diagnostics(*frame_id)
            .await
            .ok()
            .and_then(|frames| frames.into_iter().next())
            .is_some_and(|top| top.open_requests.iter().any(|r| r.starts_with("IMAGE ")));
        if !had_subresources && in_flight == 0 && !pending_images {
            break;
        }
        if Instant::now() >= img_deadline {
            break;
        }
        if in_flight > 0 || pending_images {
            tokio::time::sleep(Duration::from_millis(crate::bench_url::TICK_ADVANCE_MS)).await;
        } else {
            tokio::task::yield_now().await;
        }
    }
    Ok(())
}

/// Capture a 1280x720 PNG screenshot of `frame_id` for `bench-url --screenshot-out`.
#[cfg(feature = "site-replay")]
pub(crate) async fn capture_bench_screenshot(
    adapter: &SocketPairAdapter,
    frame_id: u64,
    output: &std::path::Path,
) -> Result<(), String> {
    use axp_browser_host::EngineAdapter;
    use axp_browser_present::{
        DamageRect, SensitiveReason, SensitiveRect, encode_rgba_png, mask_rgba_for_agent,
    };
    const WIDTH: u32 = 1280;
    const HEIGHT: u32 = 720;
    const MAX_BYTES: usize = 64 * 1024 * 1024;
    let mut capture = adapter
        .capture(frame_id, WIDTH, HEIGHT)
        .await
        .map_err(|err| err.to_string())?;
    let sensitive_rects: Vec<SensitiveRect> = capture
        .sensitive_rects
        .iter()
        .map(|r| SensitiveRect {
            rect: DamageRect {
                x: r.x,
                y: r.y,
                width: r.width,
                height: r.height,
            },
            reason: SensitiveReason::HostPolicyRule,
        })
        .collect();
    mask_rgba_for_agent(
        capture.width,
        capture.height,
        &mut capture.rgba,
        &sensitive_rects,
    )
    .map_err(|err| err.to_string())?;
    let png = encode_rgba_png(capture.width, capture.height, &capture.rgba, MAX_BYTES)
        .map_err(|err| format!("failed to encode PNG: {err}"))?;
    std::fs::write(output, png)
        .map_err(|err| format!("failed to write screenshot {}: {err}", output.display()))
}
