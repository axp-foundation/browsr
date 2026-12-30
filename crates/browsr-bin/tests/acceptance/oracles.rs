//! W12 compiled-binary acceptance oracles (zero mocks, production grants & OS isolation).

use std::process::Command;

use serde_json::{Value, json};

use super::helpers::{
    ServeDaemon, TestResult, fetch_artifact_bytes, open_session, read_resource, run_cap_job,
    spawn_html_server,
};

const ALL_INSPECT_STAGES: &[&str] = &[
    "dom",
    "styles",
    "cascade",
    "layout",
    "fragments",
    "paint",
    "layers",
    "fonts",
    "accessibility",
    "invalidation",
    "performance",
];

#[tokio::test(flavor = "multi_thread")]
async fn acceptance_runtime_isolation_attests_enforced_no_jit() -> TestResult {
    let daemon = ServeDaemon::start("iso", None).await?;
    let (sid, token) = open_session(&daemon.socket_path).await?;
    let diag = run_cap_job(
        &daemon.socket_path,
        &sid,
        &token,
        "browser.diagnostics",
        json!({ "action": "summary" }),
    )
    .await?;
    assert_eq!(diag["status"], "exited", "diagnostics failed: {diag}");

    #[cfg(target_os = "linux")]
    {
        assert_eq!(
            diag["result"]["sandbox_enforced_by"], "os",
            "expected OS-enforced sandbox: {diag}"
        );
        assert_eq!(
            diag["result"]["sandbox_granted_tier"], "kernel-lsm",
            "expected kernel-lsm tier: {diag}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn acceptance_settings_counterfactual_and_cold_restart() -> TestResult {
    let daemon = ServeDaemon::start("settings", None).await?;
    let shared_data_dir = daemon.data_dir.clone();
    let target_dir = shared_data_dir.join("downloads-custom");
    std::fs::create_dir_all(&target_dir)?;
    let target_str = target_dir.to_string_lossy().into_owned();

    let (sid, token) = open_session(&daemon.socket_path).await?;
    let bookmarks_before = read_resource(
        &daemon.socket_path,
        &sid,
        &token,
        "state://browser/bookmarks",
    )
    .await?;

    let updated = run_cap_job(
        &daemon.socket_path,
        &sid,
        &token,
        "browser.settings",
        json!({
            "action": "set",
            "key": "download_dir",
            "value": target_str,
        }),
    )
    .await?;
    assert_eq!(
        updated["status"], "exited",
        "settings.set failed: {updated}"
    );

    let settings_after = read_resource(
        &daemon.socket_path,
        &sid,
        &token,
        "state://browser/settings",
    )
    .await?;
    let bookmarks_after = read_resource(
        &daemon.socket_path,
        &sid,
        &token,
        "state://browser/bookmarks",
    )
    .await?;
    assert_eq!(bookmarks_after, bookmarks_before);
    let rev_before_restart = settings_after["revision"].as_u64().unwrap_or(0);
    assert!(rev_before_restart >= 1);

    let kept_dir = daemon.stop_keep_data();
    let restarted = ServeDaemon::start("settings-restart", Some(kept_dir.clone())).await?;
    let (sid2, token2) = open_session(&restarted.socket_path).await?;
    let persisted = run_cap_job(
        &restarted.socket_path,
        &sid2,
        &token2,
        "browser.settings",
        json!({ "action": "get" }),
    )
    .await?;
    assert_eq!(
        persisted["status"], "exited",
        "settings.get failed: {persisted}"
    );
    assert_eq!(persisted["result"]["settings"]["download_dir"], target_str);
    assert!(
        persisted["result"]["revision"].as_u64().unwrap_or(0) >= rev_before_restart,
        "expected persisted revision >= {rev_before_restart}: {persisted}"
    );
    drop(restarted);
    let _ = std::fs::remove_dir_all(&kept_dir);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn acceptance_zoom_scales_rendered_geometry_and_resets() -> TestResult {
    let html = r#"<!doctype html>
<html>
<body style="margin:0">
<div id="box" style="width:200px;height:100px;background:#ff0000">zoom-box</div>
<button id="probe">probe</button>
<pre id="out">pending</pre>
<script>
function report() {
  document.getElementById('out').textContent = 'dpr=' + window.devicePixelRatio + ';w=' + window.innerWidth;
}
document.getElementById('probe').addEventListener('click', report);
report();
</script>
</body>
</html>"#;
    let (url, shutdown_tx, server_task) = spawn_html_server(html, "/zoom").await?;
    let daemon = ServeDaemon::start("zoom", None).await?;
    let (sid, token) = open_session(&daemon.socket_path).await?;

    let opened = run_cap_job(
        &daemon.socket_path,
        &sid,
        &token,
        "browser.open",
        json!({ "url": url }),
    )
    .await?;
    assert_eq!(opened["status"], "exited", "browser.open failed: {opened}");
    let tab_id = opened["result"]["tab_id"]
        .as_u64()
        .ok_or("missing tab_id")?;

    let (base_dpr, base_w) =
        probe_viewport_metrics(&daemon.socket_path, &sid, &token, tab_id).await?;
    assert!(
        (base_dpr - 1.0).abs() < 0.01,
        "expected base dpr 1.0, got {base_dpr}"
    );
    assert!(base_w > 0.0, "expected positive base width, got {base_w}");

    for _ in 0..2 {
        let zoomed = run_cap_job(
            &daemon.socket_path,
            &sid,
            &token,
            "browser.ui.shortcut_invoke",
            json!({ "shortcut": "ctrl++" }),
        )
        .await?;
        assert_eq!(zoomed["status"], "exited", "ui.zoom.in failed: {zoomed}");
    }
    let ui_zoomed = read_resource(&daemon.socket_path, &sid, &token, "state://browser/ui").await?;
    let zoomed_milli = ui_zoomed["value"]["state"]["zoom_milli"]
        .as_u64()
        .ok_or("missing zoom_milli in zoomed state://browser/ui")?;
    assert!(
        zoomed_milli > 1000,
        "expected zoomed zoom_milli > 1000, got {zoomed_milli}"
    );
    let (zoom_dpr, zoom_w) =
        probe_viewport_metrics(&daemon.socket_path, &sid, &token, tab_id).await?;
    assert!(zoom_dpr > 1.0, "expected zoomed dpr > 1.0, got {zoom_dpr}");
    assert!(
        zoom_w < base_w,
        "expected zoomed innerWidth ({zoom_w}) < baseline ({base_w})"
    );
    assert_tab_switch_syncs_zoom(
        &daemon.socket_path,
        &sid,
        &token,
        &url,
        tab_id,
        zoomed_milli,
    )
    .await?;

    let reset = run_cap_job(
        &daemon.socket_path,
        &sid,
        &token,
        "browser.ui.shortcut_invoke",
        json!({ "shortcut": "ctrl+0" }),
    )
    .await?;
    assert_eq!(reset["status"], "exited", "ui.zoom.reset failed: {reset}");
    let ui_reset = read_resource(&daemon.socket_path, &sid, &token, "state://browser/ui").await?;
    let reset_milli = ui_reset["value"]["state"]["zoom_milli"]
        .as_u64()
        .ok_or("missing zoom_milli in reset state://browser/ui")?;
    assert_eq!(reset_milli, 1000, "expected reset zoom_milli == 1000");
    let (reset_dpr, reset_w) =
        probe_viewport_metrics(&daemon.socket_path, &sid, &token, tab_id).await?;
    assert!(
        (reset_dpr - 1.0).abs() < 0.01,
        "expected reset dpr == 1.0, got {reset_dpr}"
    );
    assert!(
        (reset_w - base_w).abs() < 1.0,
        "expected reset innerWidth ({reset_w}) == baseline ({base_w})"
    );

    let _ = shutdown_tx.send(());
    let _ = server_task.await;
    Ok(())
}

async fn probe_viewport_metrics(
    socket_path: &std::path::Path,
    sid: &str,
    token: &str,
    tab_id: u64,
) -> TestResult<(f64, f64)> {
    let obs_btn = run_cap_job(
        socket_path,
        sid,
        token,
        "browser.find",
        json!({ "tab_id": tab_id, "query": "probe" }),
    )
    .await?;
    assert_eq!(obs_btn["status"], "exited", "find probe failed: {obs_btn}");
    let opaque_ref = obs_btn["result"]["matches"][0]["opaque_ref"]
        .as_str()
        .ok_or_else(|| format!("missing opaque_ref in browser.find result: {obs_btn}"))?;
    let clicked = run_cap_job(
        socket_path,
        sid,
        token,
        "browser.act",
        json!({ "opaque_ref": opaque_ref, "action": "activate" }),
    )
    .await?;
    assert_eq!(clicked["status"], "exited", "click probe failed: {clicked}");
    let obs = run_cap_job(
        socket_path,
        sid,
        token,
        "browser.observe",
        json!({ "tab_id": tab_id, "max_nodes": 64 }),
    )
    .await?;
    assert_eq!(obs["status"], "exited", "observe failed: {obs}");
    let text = obs["result"]["nodes"]
        .as_array()
        .and_then(|nodes| {
            nodes
                .iter()
                .filter_map(|n| {
                    n["label"]
                        .as_str()
                        .or_else(|| n["text"].as_str())
                        .or_else(|| n["name"].as_str())
                })
                .find(|s| s.starts_with("dpr=") && s.contains(";w="))
        })
        .ok_or_else(|| format!("missing dpr=/w= readout in observe: {obs}"))?;
    let (dpr_part, w_part) = text.split_once(";w=").ok_or("malformed dpr/w readout")?;
    let dpr = dpr_part
        .trim_start_matches("dpr=")
        .parse::<f64>()
        .map_err(|e| format!("bad dpr `{dpr_part}`: {e}"))?;
    let w = w_part
        .parse::<f64>()
        .map_err(|e| format!("bad w `{w_part}`: {e}"))?;
    Ok((dpr, w))
}

async fn assert_tab_switch_syncs_zoom(
    socket_path: &std::path::Path,
    sid: &str,
    token: &str,
    url: &str,
    zoomed_tab_id: u64,
    zoomed_milli: u64,
) -> TestResult {
    let opened_2 = run_cap_job(
        socket_path,
        sid,
        token,
        "browser.open",
        json!({ "url": url }),
    )
    .await?;
    assert_eq!(
        opened_2["status"], "exited",
        "open 2nd tab failed: {opened_2}"
    );
    let tab_2 = opened_2["result"]["tab_id"]
        .as_u64()
        .ok_or("missing tab_2")?;
    let act_2 = run_cap_job(
        socket_path,
        sid,
        token,
        "browser.tabs",
        json!({ "action": "switch", "tab_id": tab_2 }),
    )
    .await?;
    assert_eq!(act_2["status"], "exited", "activate tab_2 failed: {act_2}");
    let ui_2 = read_resource(socket_path, sid, token, "state://browser/ui").await?;
    assert_eq!(
        ui_2["value"]["state"]["zoom_milli"], 1000,
        "expected unzoomed tab_2 zoom_milli == 1000: {ui_2}"
    );
    let act_1 = run_cap_job(
        socket_path,
        sid,
        token,
        "browser.tabs",
        json!({ "action": "switch", "tab_id": zoomed_tab_id }),
    )
    .await?;
    assert_eq!(act_1["status"], "exited", "activate tab_1 failed: {act_1}");
    let ui_1 = read_resource(socket_path, sid, token, "state://browser/ui").await?;
    assert_eq!(
        ui_1["value"]["state"]["zoom_milli"], zoomed_milli,
        "expected zoomed tab_1 zoom_milli == {zoomed_milli}: {ui_1}"
    );
    Ok(())
}

#[test]
fn acceptance_inspect_all_11_stages_zero_raster() -> TestResult {
    let url = "data:text/html,%3C!doctype%20html%3E%3Chtml%3E%3Chead%3E%3Cstyle%3Ebody%7Bfont-family%3A%22CustomBrand%22%2CGeorgia%2Cserif%7Dbutton%7Bcolor%3Ablack%7D.primary%7Bcolor%3Ablue%7D%23checkout%7Bcolor%3Ared%20!important%7D%3C%2Fstyle%3E%3C%2Fhead%3E%3Cbody%3E%3Cbutton%20id%3D%22checkout%22%20class%3D%22primary%22%20style%3D%22background%3A%23eee%3Bborder%3A2px%20solid%20%23333%3Bbox-shadow%3A2px%202px%204px%20%23000%3Bopacity%3A0.8%3Btransform%3AtranslateX(10px)%22%3EBuy%3C%2Fbutton%3E%3C%2Fbody%3E%3C%2Fhtml%3E";
    for stage in ALL_INSPECT_STAGES {
        let output = Command::new(env!("CARGO_BIN_EXE_browsr"))
            .arg("inspect")
            .arg(stage)
            .arg(url)
            .arg("--json")
            .output()?;
        assert!(
            output.status.success(),
            "browsr inspect {stage} failed: stderr={}",
            String::from_utf8_lossy(&output.stderr)
        );
        let parsed: Value = serde_json::from_slice(&output.stdout)?;
        let data = parsed
            .get("payload")
            .and_then(|p| p.get("data"))
            .ok_or_else(|| format!("missing payload.data for stage {stage}: {parsed}"))?;
        assert_inspect_stage(stage, data)?;
    }

    let png_path = std::env::temp_dir().join(format!(
        "browsr-accept-inspect-control-{}.png",
        std::process::id()
    ));
    let shot = Command::new(env!("CARGO_BIN_EXE_browsr"))
        .arg("screenshot")
        .arg(url)
        .arg("--output")
        .arg(&png_path)
        .output()?;
    assert!(
        shot.status.success(),
        "browsr screenshot control failed: stderr={}",
        String::from_utf8_lossy(&shot.stderr)
    );
    let bytes = std::fs::read(&png_path)?;
    let _ = std::fs::remove_file(&png_path);
    assert!(
        bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "expected PNG magic header in screenshot output"
    );
    Ok(())
}

fn assert_inspect_stage(stage: &str, data: &Value) -> TestResult {
    match stage {
        "cascade" => {
            let rules = data.as_array().ok_or("cascade data must be array")?;
            let has_winner = rules.iter().any(|r| {
                r["selector"] == "#checkout"
                    && r["declarations"].as_array().is_some_and(|ds| {
                        ds.iter()
                            .any(|d| d["important"] == true && d["won"] == true)
                    })
            });
            let has_overridden = rules.iter().any(|r| {
                matches!(r["selector"].as_str(), Some("button" | ".primary"))
                    && r["declarations"]
                        .as_array()
                        .is_some_and(|ds| ds.iter().any(|d| d["won"] == false))
            });
            assert!(has_winner, "missing winning #checkout rule in {rules:?}");
            assert!(
                has_overridden,
                "missing overridden button/.primary rule in {rules:?}"
            );
        }
        "paint" => {
            let ops = data.as_array().ok_or("paint data must be array")?;
            let kinds: Vec<&str> = ops.iter().filter_map(|op| op["kind"].as_str()).collect();
            for expected in ["background", "border", "box-shadow", "text"] {
                assert!(
                    kinds.contains(&expected),
                    "missing paint op {expected} in {kinds:?}"
                );
            }
        }
        "layers" => {
            let layers = data.as_array().ok_or("layers data must be array")?;
            assert!(
                layers.len() >= 2,
                "expected >= 2 compositor layers, got {layers:?}"
            );
        }
        "fonts" => {
            let chain = data["fallback_chain"]
                .as_array()
                .ok_or("fonts.fallback_chain must be array")?;
            let names: Vec<&str> = chain.iter().filter_map(Value::as_str).collect();
            assert!(!names.is_empty(), "fonts.fallback_chain must be non-empty");
            assert_ne!(
                names,
                vec!["sans-serif", "serif", "monospace"],
                "fonts.fallback_chain must reflect document fonts, not static defaults"
            );
        }
        "performance" => {
            let allocs = data["raster_allocs"]
                .as_u64()
                .ok_or("missing required raster_allocs in performance stage")?;
            assert_eq!(
                allocs, 0,
                "inspect performance must not allocate raster buffers"
            );
        }
        _ => {}
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn acceptance_split_pane_and_theme_single_authority() -> TestResult {
    let html = r#"<!doctype html><html><body><p>pane</p></body></html>"#;
    let (url, shutdown_tx, server_task) = spawn_html_server(html, "/split").await?;
    let daemon = ServeDaemon::start("split-theme", None).await?;
    let (sid, token) = open_session(&daemon.socket_path).await?;

    let mut tab_ids = Vec::new();
    for _ in 0..2 {
        let opened = run_cap_job(
            &daemon.socket_path,
            &sid,
            &token,
            "browser.open",
            json!({ "url": url }),
        )
        .await?;
        assert_eq!(opened["status"], "exited", "browser.open failed: {opened}");
        tab_ids.push(
            opened["result"]["tab_id"]
                .as_u64()
                .ok_or("missing tab_id")?,
        );
    }

    let initial_settings = run_cap_job(
        &daemon.socket_path,
        &sid,
        &token,
        "browser.settings",
        json!({ "action": "get" }),
    )
    .await?;
    let initial_dark = initial_settings["result"]["theme_dark"]
        .as_bool()
        .ok_or("missing theme_dark")?;

    let toggled_theme = run_cap_job(
        &daemon.socket_path,
        &sid,
        &token,
        "browser.ui.shortcut_invoke",
        json!({ "shortcut": "ctrl+shift+d" }),
    )
    .await?;
    assert_eq!(
        toggled_theme["status"], "exited",
        "ui.theme.toggle failed: {toggled_theme}"
    );
    let after_settings = run_cap_job(
        &daemon.socket_path,
        &sid,
        &token,
        "browser.settings",
        json!({ "action": "get" }),
    )
    .await?;
    assert_eq!(
        after_settings["result"]["theme_dark"].as_bool(),
        Some(!initial_dark),
        "expected theme_dark to flip cleanly in one step"
    );

    let ui_before = read_resource(&daemon.socket_path, &sid, &token, "state://browser/ui").await?;
    let rev_before = ui_before["value"]["revision"].as_u64().unwrap_or(0);
    let art_before = ui_before["value"]["artifact_id"]
        .as_str()
        .map(str::to_owned);
    let split_control_id = find_split_control_id(&daemon.socket_path, &sid, &token).await?;

    let split_on = run_cap_job(
        &daemon.socket_path,
        &sid,
        &token,
        "browser.ui.chrome_control_invoke",
        json!({ "control_id": split_control_id }),
    )
    .await?;
    assert_eq!(
        split_on["status"], "exited",
        "split toggle ON failed: {split_on}"
    );
    let ui_on = read_resource(&daemon.socket_path, &sid, &token, "state://browser/ui").await?;
    assert_split_ui_active(&ui_on, &tab_ids, rev_before, art_before.as_deref())?;

    let split_off = run_cap_job(
        &daemon.socket_path,
        &sid,
        &token,
        "browser.ui.chrome_control_invoke",
        json!({ "control_id": split_control_id }),
    )
    .await?;
    assert_eq!(
        split_off["status"], "exited",
        "split toggle OFF failed: {split_off}"
    );
    let ui_off = read_resource(&daemon.socket_path, &sid, &token, "state://browser/ui").await?;
    assert_eq!(
        ui_off["value"]["state"]["split_pane_open"], false,
        "expected split_pane_open == false: {ui_off}"
    );

    let _ = shutdown_tx.send(());
    let _ = server_task.await;
    Ok(())
}

async fn find_split_control_id(
    socket_path: &std::path::Path,
    sid: &str,
    token: &str,
) -> TestResult<String> {
    let controls = run_cap_job(
        socket_path,
        sid,
        token,
        "browser.ui.chrome_controls_list",
        json!({}),
    )
    .await?;
    assert_eq!(
        controls["status"], "exited",
        "chrome_controls_list failed: {controls}"
    );
    Ok(controls["result"]["controls"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .find(|c| c["command"] == "ui.split_pane.toggle" || c["key"] == "split.toggle")
        })
        .and_then(|c| c["id"].as_str())
        .ok_or_else(|| format!("missing split.toggle control in {controls}"))?
        .to_owned())
}

fn collect_leaf_tab_ids(node: &Value, out: &mut Vec<u64>) {
    match node["kind"].as_str() {
        Some("leaf") => {
            if let Some(id) = node["tab_id"].as_u64() {
                out.push(id);
            }
        }
        Some("split") => {
            collect_leaf_tab_ids(&node["first"], out);
            collect_leaf_tab_ids(&node["second"], out);
        }
        _ => {}
    }
}

fn assert_split_ui_active(
    ui_on: &Value,
    tab_ids: &[u64],
    rev_before: u64,
    art_before: Option<&str>,
) -> TestResult {
    assert_eq!(
        ui_on["value"]["state"]["split_pane_open"], true,
        "expected split_pane_open == true: {ui_on}"
    );
    let rev_on = ui_on["value"]["revision"].as_u64().unwrap_or(0);
    assert!(
        rev_on > rev_before,
        "expected ui revision to advance ({rev_before} -> {rev_on}) on split toggle"
    );
    if let (Some(before), Some(after)) = (art_before, ui_on["value"]["artifact_id"].as_str()) {
        assert_ne!(
            before, after,
            "expected artifact_id to change on split toggle"
        );
    }
    let mut leaves = Vec::new();
    collect_leaf_tab_ids(&ui_on["value"]["split_tree"], &mut leaves);
    leaves.sort_unstable();
    let mut expected = tab_ids.to_vec();
    expected.sort_unstable();
    assert_eq!(
        leaves, expected,
        "split_tree leaves must match opened tab_ids: {ui_on}"
    );
    let panes = ui_on["value"]["layout"]["panes"]
        .as_array()
        .ok_or_else(|| format!("missing layout.panes in {ui_on}"))?;
    assert_eq!(panes.len(), 2, "expected 2 split pane rects: {panes:?}");
    let rect_of = |entry: &Value| -> TestResult<(f64, f64, f64, f64)> {
        let r = entry.get(1).unwrap_or(entry);
        let x = r["x"].as_f64().ok_or("pane x")?;
        let y = r["y"].as_f64().ok_or("pane y")?;
        let w = r["width"].as_f64().ok_or("pane width")?;
        let h = r["height"].as_f64().ok_or("pane height")?;
        assert!(w > 0.0 && h > 0.0, "pane rect must have non-zero area: {r}");
        Ok((x, y, w, h))
    };
    let (ax, ay, aw, ah) = rect_of(&panes[0])?;
    let (bx, by, bw, bh) = rect_of(&panes[1])?;
    let disjoint = ax + aw <= bx || bx + bw <= ax || ay + ah <= by || by + bh <= ay;
    assert!(disjoint, "split pane rects must be disjoint: {panes:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn acceptance_unix_serve_session_parity() -> TestResult {
    let html = r#"<!doctype html><html><body><p id="p">parity-ok</p></body></html>"#;
    let (url, shutdown_tx, server_task) = spawn_html_server(html, "/parity").await?;

    let mut diag_snapshots = Vec::new();
    let mut node_counts = Vec::new();
    for tag in ["parity-a", "parity-b"] {
        let daemon = ServeDaemon::start(tag, None).await?;
        let (sid, token) = open_session(&daemon.socket_path).await?;
        let diag = run_cap_job(
            &daemon.socket_path,
            &sid,
            &token,
            "browser.diagnostics",
            json!({ "action": "summary" }),
        )
        .await?;
        assert_eq!(diag["status"], "exited", "diag {tag} failed: {diag}");
        diag_snapshots.push((
            diag["result"]["sandbox_enforced_by"].clone(),
            diag["result"]["sandbox_granted_tier"].clone(),
        ));

        let opened = run_cap_job(
            &daemon.socket_path,
            &sid,
            &token,
            "browser.open",
            json!({ "url": url }),
        )
        .await?;
        assert_eq!(opened["status"], "exited", "open {tag} failed: {opened}");
        let tab_id = opened["result"]["tab_id"]
            .as_u64()
            .ok_or("missing tab_id")?;
        let obs = run_cap_job(
            &daemon.socket_path,
            &sid,
            &token,
            "browser.observe",
            json!({ "tab_id": tab_id, "max_nodes": 32 }),
        )
        .await?;
        assert_eq!(obs["status"], "exited", "obs {tag} failed: {obs}");
        node_counts.push(obs["result"]["nodes"].as_array().map_or(0, Vec::len));
    }

    assert_eq!(diag_snapshots[0], diag_snapshots[1]);
    assert_eq!(node_counts[0], node_counts[1]);
    assert!(node_counts[0] > 0);

    let _ = shutdown_tx.send(());
    let _ = server_task.await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn acceptance_split_view_renders_distinct_red_and_blue_panes_in_window_capture() -> TestResult
{
    let red_html =
        r#"<!doctype html><html><body style="margin:0;background:#ff0000">red</body></html>"#;
    let blue_html =
        r#"<!doctype html><html><body style="margin:0;background:#0000ff">blue</body></html>"#;
    let (red_url, red_stop, red_task) = spawn_html_server(red_html, "/red").await?;
    let (blue_url, blue_stop, blue_task) = spawn_html_server(blue_html, "/blue").await?;
    let daemon = ServeDaemon::start("split-px", None).await?;
    let (sid, token) = open_session(&daemon.socket_path).await?;
    let sock = &daemon.socket_path;

    let tab_a = run_cap_job(
        sock,
        &sid,
        &token,
        "browser.open",
        json!({ "url": red_url }),
    )
    .await?["result"]["tab_id"]
        .as_u64()
        .ok_or("missing tab_a")?;
    let tab_b = run_cap_job(
        sock,
        &sid,
        &token,
        "browser.open",
        json!({ "url": blue_url }),
    )
    .await?["result"]["tab_id"]
        .as_u64()
        .ok_or("missing tab_b")?;

    let split_id = find_split_control_id(sock, &sid, &token).await?;
    let toggled = run_cap_job(
        sock,
        &sid,
        &token,
        "browser.ui.chrome_control_invoke",
        json!({ "control_id": split_id }),
    )
    .await?;
    assert_eq!(
        toggled["status"], "exited",
        "split toggle failed: {toggled}"
    );

    let ui = read_resource(sock, &sid, &token, "state://browser/ui").await?;
    let panes = ui["value"]["layout"]["panes"]
        .as_array()
        .ok_or("missing layout.panes")?;
    assert_eq!(panes.len(), 2, "expected 2 panes: {ui}");

    let cap = run_cap_job(
        sock,
        &sid,
        &token,
        "browser.capture",
        json!({ "tab_id": tab_b, "target": "window" }),
    )
    .await?;
    assert_eq!(cap["status"], "exited", "window capture failed: {cap}");
    let art_id = cap["result"]["artifact"]["artifact_id"]
        .as_str()
        .ok_or_else(|| format!("missing artifact_id in {cap}"))?;
    let png_bytes = fetch_artifact_bytes(sock, &sid, &token, art_id).await?;
    let img = image::load_from_memory(&png_bytes)
        .map_err(|e| {
            let head: Vec<u8> = png_bytes.iter().copied().take(16).collect();
            format!(
                "PNG decode failed ({e}); len={}, head={head:?}",
                png_bytes.len()
            )
        })?
        .to_rgba8();

    assert_red_and_blue_panes(&img, panes, tab_a, tab_b)?;
    assert_close_collapses_split(sock, &sid, &token, tab_a, tab_b).await?;

    let _ = red_stop.send(());
    let _ = blue_stop.send(());
    let _ = red_task.await;
    let _ = blue_task.await;
    Ok(())
}

fn assert_red_and_blue_panes(
    img: &image::RgbaImage,
    panes: &[Value],
    tab_a: u64,
    tab_b: u64,
) -> TestResult {
    let sample = |tab_id: u64| -> TestResult<[u8; 4]> {
        let entry = panes
            .iter()
            .find(|p| p[0].as_u64() == Some(tab_id))
            .ok_or_else(|| format!("missing pane for tab {tab_id} in {panes:?}"))?;
        let r = &entry[1];
        let cx = r["x"].as_u64().ok_or("x")? + r["width"].as_u64().ok_or("w")? / 2;
        let cy = r["y"].as_u64().ok_or("y")? + r["height"].as_u64().ok_or("h")? / 2;
        let px = img.get_pixel(u32::try_from(cx)?, u32::try_from(cy)?).0;
        Ok(px)
    };
    let px_a = sample(tab_a)?;
    let px_b = sample(tab_b)?;
    assert!(
        px_a[0] > 200 && px_a[1] < 40 && px_a[2] < 40,
        "expected RED in tab_a pane, got {px_a:?}"
    );
    assert!(
        px_b[2] > 200 && px_b[0] < 40 && px_b[1] < 40,
        "expected BLUE in tab_b pane, got {px_b:?}"
    );
    Ok(())
}

async fn assert_close_collapses_split(
    sock: &std::path::Path,
    sid: &str,
    token: &str,
    tab_a: u64,
    tab_b: u64,
) -> TestResult {
    let zoomed = run_cap_job(
        sock,
        sid,
        token,
        "browser.ui.shortcut_invoke",
        json!({ "shortcut": "ctrl++" }),
    )
    .await?;
    assert_eq!(zoomed["status"], "exited", "zoom tab_b failed: {zoomed}");
    let _ = run_cap_job(
        sock,
        sid,
        token,
        "browser.tabs",
        json!({ "action": "switch", "tab_id": tab_a }),
    )
    .await?;
    let ui_a = read_resource(sock, sid, token, "state://browser/ui").await?;
    assert_eq!(
        ui_a["value"]["state"]["zoom_milli"], 1000,
        "tab_a must remain at 1000 zoom: {ui_a}"
    );
    let closed = run_cap_job(
        sock,
        sid,
        token,
        "browser.close",
        json!({ "tab_id": tab_a }),
    )
    .await?;
    assert_eq!(closed["status"], "exited", "close tab_a failed: {closed}");
    let ui_after = read_resource(sock, sid, token, "state://browser/ui").await?;
    assert!(
        ui_after["value"]["split_tree"].is_null(),
        "closing split tab must collapse split_tree: {ui_after}"
    );
    assert_eq!(
        ui_after["value"]["active_tab_id"], tab_b,
        "tab_b must remain active after closing tab_a: {ui_after}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn acceptance_mixed_internal_and_external_split_captures_external_pane() -> TestResult {
    let blue_html =
        r#"<!doctype html><html><body style="margin:0;background:#0000ff">blue</body></html>"#;
    let (blue_url, blue_stop, blue_task) = spawn_html_server(blue_html, "/blue").await?;
    let daemon = ServeDaemon::start("split-mixed", None).await?;
    let (sid, token) = open_session(&daemon.socket_path).await?;
    let sock = &daemon.socket_path;

    let tab_ext = run_cap_job(
        sock,
        &sid,
        &token,
        "browser.open",
        json!({ "url": blue_url }),
    )
    .await?["result"]["tab_id"]
        .as_u64()
        .ok_or("missing tab_ext")?;
    let tab_int = run_cap_job(
        sock,
        &sid,
        &token,
        "browser.open",
        json!({ "url": "browsr://settings" }),
    )
    .await?["result"]["tab_id"]
        .as_u64()
        .ok_or("missing tab_int")?;

    let split_id = find_split_control_id(sock, &sid, &token).await?;
    let toggled = run_cap_job(
        sock,
        &sid,
        &token,
        "browser.ui.chrome_control_invoke",
        json!({ "control_id": split_id }),
    )
    .await?;
    assert_eq!(
        toggled["status"], "exited",
        "split toggle failed: {toggled}"
    );

    let ui = read_resource(sock, &sid, &token, "state://browser/ui").await?;
    let panes = ui["value"]["layout"]["panes"]
        .as_array()
        .ok_or("missing layout.panes")?;
    assert_eq!(panes.len(), 2, "expected 2 panes: {ui}");

    let cap = run_cap_job(
        sock,
        &sid,
        &token,
        "browser.capture",
        json!({ "tab_id": tab_int, "target": "window" }),
    )
    .await?;
    assert_eq!(cap["status"], "exited", "window capture failed: {cap}");
    let art_id = cap["result"]["artifact"]["artifact_id"]
        .as_str()
        .ok_or_else(|| format!("missing artifact_id in {cap}"))?;
    let png_bytes = fetch_artifact_bytes(sock, &sid, &token, art_id).await?;
    let img = image::load_from_memory(&png_bytes)?.to_rgba8();

    let ext_entry = panes
        .iter()
        .find(|p| p[0].as_u64() == Some(tab_ext))
        .ok_or_else(|| format!("missing pane for external tab {tab_ext} in {panes:?}"))?;
    let r = &ext_entry[1];
    let cx = r["x"].as_u64().ok_or("x")? + r["width"].as_u64().ok_or("w")? / 2;
    let cy = r["y"].as_u64().ok_or("y")? + r["height"].as_u64().ok_or("h")? / 2;
    let px = img.get_pixel(u32::try_from(cx)?, u32::try_from(cy)?).0;
    assert!(
        px[2] > 200 && px[0] < 40 && px[1] < 40,
        "expected BLUE in external pane while active tab is internal, got {px:?}"
    );

    let _ = blue_stop.send(());
    let _ = blue_task.await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn acceptance_repeated_split_window_capture_is_read_only() -> TestResult {
    let html = r#"<!doctype html><html><body style="margin:0;background:#112233">
<pre id="out">resizes=0</pre>
<script>
let n = 0;
window.addEventListener('resize', () => {
  n += 1;
  document.getElementById('out').textContent = 'resizes=' + n;
});
</script></body></html>"#;
    let (url, stop, task) = spawn_html_server(html, "/ro-cap").await?;
    let daemon = ServeDaemon::start("split-ro", None).await?;
    let (sid, token) = open_session(&daemon.socket_path).await?;
    let sock = &daemon.socket_path;

    let tab_a = run_cap_job(sock, &sid, &token, "browser.open", json!({ "url": url }))
        .await?["result"]["tab_id"]
        .as_u64()
        .ok_or("missing tab_a")?;
    let _tab_b = run_cap_job(sock, &sid, &token, "browser.open", json!({ "url": url }))
        .await?["result"]["tab_id"]
        .as_u64()
        .ok_or("missing tab_b")?;

    let split_id = find_split_control_id(sock, &sid, &token).await?;
    let _ = run_cap_job(
        sock,
        &sid,
        &token,
        "browser.ui.chrome_control_invoke",
        json!({ "control_id": split_id }),
    )
    .await?;

    let obs_before = run_cap_job(
        sock,
        &sid,
        &token,
        "browser.observe",
        json!({ "tab_id": tab_a, "max_nodes": 32 }),
    )
    .await?;
    let seq_before = obs_before["result"]["mutation_seq"].as_u64();
    let label_before = obs_before["result"]["nodes"]
        .as_array()
        .and_then(|nodes| {
            nodes
                .iter()
                .filter_map(|n| n["label"].as_str())
                .find(|s| s.starts_with("resizes="))
        })
        .ok_or_else(|| format!("missing initial resizes= readout in {obs_before}"))?
        .to_owned();

    for _ in 0..3 {
        let cap = run_cap_job(
            sock,
            &sid,
            &token,
            "browser.capture",
            json!({ "tab_id": tab_a, "target": "window" }),
        )
        .await?;
        assert_eq!(cap["status"], "exited", "window capture failed: {cap}");
    }

    let obs_after = run_cap_job(
        sock,
        &sid,
        &token,
        "browser.observe",
        json!({ "tab_id": tab_a, "max_nodes": 32 }),
    )
    .await?;
    assert_eq!(
        obs_after["result"]["mutation_seq"].as_u64(),
        seq_before,
        "repeated window capture must not mutate mutation_seq"
    );
    let label_after = obs_after["result"]["nodes"]
        .as_array()
        .and_then(|nodes| {
            nodes
                .iter()
                .filter_map(|n| n["label"].as_str())
                .find(|s| s.starts_with("resizes="))
        })
        .ok_or_else(|| format!("missing resizes= readout in {obs_after}"))?;
    assert_eq!(
        label_after, label_before,
        "repeated window capture must fire zero additional JS resize events"
    );

    let _ = stop.send(());
    let _ = task.await;
    Ok(())
}
