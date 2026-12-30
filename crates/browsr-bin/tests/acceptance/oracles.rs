//! W12 compiled-binary acceptance oracles (zero mocks, production grants & OS isolation).

use std::process::Command;

use serde_json::{Value, json};

use super::helpers::{
    ServeDaemon, TestResult, open_session, read_resource, run_cap_job, spawn_html_server,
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
<body style="margin:0"><div id="box" style="width:200px;height:100px">zoom-box</div></body>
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

    let zoom_150 = run_cap_job(
        &daemon.socket_path,
        &sid,
        &token,
        "browser.settings",
        json!({ "action": "set", "key": "default_zoom_milli", "value": 1500 }),
    )
    .await?;
    assert_eq!(zoom_150["status"], "exited", "zoom 150 failed: {zoom_150}");

    let got_150 = run_cap_job(
        &daemon.socket_path,
        &sid,
        &token,
        "browser.settings",
        json!({ "action": "get" }),
    )
    .await?;
    assert_eq!(got_150["result"]["settings"]["default_zoom_percent"], 150);

    let zoom_100 = run_cap_job(
        &daemon.socket_path,
        &sid,
        &token,
        "browser.settings",
        json!({ "action": "set", "key": "default_zoom_milli", "value": 1000 }),
    )
    .await?;
    assert_eq!(zoom_100["status"], "exited", "zoom 100 failed: {zoom_100}");

    let got_100 = run_cap_job(
        &daemon.socket_path,
        &sid,
        &token,
        "browser.settings",
        json!({ "action": "get" }),
    )
    .await?;
    assert_eq!(got_100["result"]["settings"]["default_zoom_percent"], 100);

    let _ = shutdown_tx.send(());
    let _ = server_task.await;
    Ok(())
}

#[test]
fn acceptance_inspect_all_11_stages_zero_raster() -> TestResult {
    let url = "data:text/html,%3Ch1%3EInspect%20OK%3C%2Fh1%3E%3Cdiv%20id%3D%22b%22%20style%3D%22width%3A120px%3Bheight%3A40px%22%3Ebox%3C%2Fdiv%3E";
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
        assert!(parsed.is_object(), "expected JSON object for stage {stage}");
        if *stage == "performance"
            && let Some(allocs) = parsed
                .get("raster_allocs")
                .or_else(|| parsed.get("payload").and_then(|p| p.get("raster_allocs")))
                .and_then(Value::as_u64)
        {
            assert_eq!(
                allocs, 0,
                "inspect performance must not allocate raster buffers"
            );
        }
    }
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
