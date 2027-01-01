//! Signal-shutdown cleanup tests for `browsr serve`.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, UnixStream};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn make_temp_dir(tag: &str) -> TestResult<PathBuf> {
    use std::os::unix::fs::DirBuilderExt as _;
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let dir = std::env::temp_dir().join(format!("browsr-sig-{tag}-{}-{nonce}", std::process::id()));
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    Ok(dir)
}

async fn unix_rpc(socket: &Path, method: &str, params: Value) -> TestResult<Value> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    })
    .to_string();
    let req = format!(
        "POST / HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = UnixStream::connect(socket).await?;
    stream.write_all(req.as_bytes()).await?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    let text = String::from_utf8_lossy(&raw);
    let (_, body_text) = text
        .split_once("\r\n\r\n")
        .ok_or("missing HTTP body separator")?;
    Ok(serde_json::from_str(body_text)?)
}

async fn spawn_serve(
    tag: &str,
    socket: &Path,
    data_dir: &Path,
    tmpdir: &Path,
    multiprocess: bool,
) -> TestResult<Child> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_browsr"));
    cmd.arg("serve")
        .arg("--socket")
        .arg(socket)
        .arg("--data-dir")
        .arg(data_dir)
        .arg("--allow-loopback");
    if !multiprocess {
        cmd.arg("--unsafe-in-process");
    }
    let mut child = cmd
        .env("TMPDIR", tmpdir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    for _ in 0..240 {
        if let Some(status) = child.try_wait()? {
            return Err(format!("browsr serve ({tag}) exited early with {status}").into());
        }
        if UnixStream::connect(socket).await.is_ok() {
            return Ok(child);
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Err(format!("browsr serve ({tag}) socket never became ready").into())
}

async fn run_case(tag: &str, signal: &str, multiprocess: bool) -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut req = [0u8; 4096];
            let _ = stream.read(&mut req).await;
            let body = "<!doctype html><html><body>ok</body></html>";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let root = make_temp_dir(tag)?;
    let tmpdir = root.join("tmp");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&tmpdir)?;
    std::fs::create_dir_all(&data_dir)?;
    let socket = root.join("axp.sock");
    let mut child = spawn_serve(tag, &socket, &data_dir, &tmpdir, multiprocess).await?;

    let open = unix_rpc(
        &socket,
        "session.open",
        json!({
            "protocol_version": "1.0.0",
            "capabilities": ["tool:browser.open"],
        }),
    )
    .await?;
    let sid = open["result"]["session_id"]
        .as_str()
        .ok_or("missing session_id")?;
    let token = open["result"]["cap_token"]
        .as_str()
        .ok_or("missing cap_token")?;
    let started = unix_rpc(
        &socket,
        "job.start",
        json!({
            "session_id": sid,
            "cap_token": token,
            "kind": "capability",
            "name": "browser.open",
            "params": { "url": format!("http://127.0.0.1:{}/", addr.port()) },
        }),
    )
    .await?;
    assert!(
        started.get("error").is_none(),
        "job.start failed ({tag}): {started}"
    );

    let pid = child.id().to_string();
    let kill_status = Command::new("kill").arg(signal).arg(&pid).status()?;
    assert!(kill_status.success(), "kill {signal} failed ({tag})");

    let exit_status = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok::<_, std::io::Error>(status);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await??;
    assert!(
        exit_status.success(),
        "serve ({tag}) expected exit 0, got {exit_status}"
    );

    let leftovers: Vec<String> = std::fs::read_dir(&tmpdir)?
        .filter_map(|e| {
            e.ok()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
        })
        .collect();
    let _ = std::fs::remove_dir_all(&root);
    srv.abort();
    assert!(
        leftovers.is_empty(),
        "serve ({tag}) left temp files in TMPDIR after {signal}: {leftovers:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_leaves_no_temporary_files_when_stopped_by_a_signal() -> TestResult {
    run_case("term-mp", "-TERM", true).await?;
    run_case("term-inproc", "-TERM", false).await?;
    run_case("int-mp", "-INT", true).await?;
    Ok(())
}
