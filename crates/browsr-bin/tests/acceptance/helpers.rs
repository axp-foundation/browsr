//! Shared Unix-socket RPC and daemon helpers for W12 acceptance tests.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use browsr_host::BROWSER_CAPABILITIES;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, UnixStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Owns a spawned `browsr serve` process and removes its temp directory on drop.
pub(super) struct ServeDaemon {
    child: Child,
    dir: PathBuf,
    pub(super) socket_path: PathBuf,
    pub(super) data_dir: PathBuf,
    owns_data_dir: bool,
}

impl ServeDaemon {
    /// Start `browsr serve` with production defaults (multiprocess, sandbox, grants enforced).
    pub(super) async fn start(tag: &str, data_dir: Option<PathBuf>) -> TestResult<Self> {
        use std::os::unix::fs::DirBuilderExt as _;

        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "browsr-accept-{tag}-{}-{nonce}",
            std::process::id()
        ));
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        let socket_path = dir.join("axp.sock");
        let (resolved_data_dir, owns_data_dir) = match data_dir {
            Some(existing) => (existing, false),
            None => {
                let d = std::env::temp_dir().join(format!(
                    "browsr-accept-data-{tag}-{}-{nonce}",
                    std::process::id()
                ));
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(&d)?;
                (d, true)
            }
        };

        let child = Command::new(env!("CARGO_BIN_EXE_browsr"))
            .arg("serve")
            .arg("--socket")
            .arg(&socket_path)
            .arg("--data-dir")
            .arg(&resolved_data_dir)
            .arg("--allow-loopback")
            .arg("--enforce-agent-grants")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;

        let mut daemon = Self {
            child,
            dir,
            socket_path,
            data_dir: resolved_data_dir,
            owns_data_dir,
        };
        for _ in 0..240 {
            if let Some(status) = daemon.child.try_wait()? {
                return Err(format!("browsr serve exited early with status {status}").into());
            }
            if UnixStream::connect(&daemon.socket_path).await.is_ok() {
                return Ok(daemon);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        Err("browsr serve socket never became ready".into())
    }

    /// Terminate the daemon cleanly and remove only the per-process socket temp dir.
    pub(super) fn stop_keep_data(mut self) -> PathBuf {
        let kept = self.data_dir.clone();
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
        std::mem::forget(self);
        kept
    }
}

impl Drop for ServeDaemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
        if self.owns_data_dir {
            let _ = std::fs::remove_dir_all(&self.data_dir);
        }
    }
}

pub(super) async fn unix_rpc(socket_path: &Path, method: &str, params: Value) -> TestResult<Value> {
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
    let resp_body = unix_http_exchange(socket_path, req.as_bytes()).await?;
    Ok(serde_json::from_str(&resp_body)?)
}

async fn unix_http_get(socket_path: &Path, path: &str, bearer: Option<&str>) -> TestResult<String> {
    let auth = bearer.map_or_else(String::new, |t| format!("Authorization: Bearer {t}\r\n"));
    let req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n{auth}Connection: close\r\n\r\n");
    unix_http_exchange(socket_path, req.as_bytes()).await
}

async fn unix_http_exchange(socket_path: &Path, request: &[u8]) -> TestResult<String> {
    let mut stream = UnixStream::connect(socket_path).await?;
    stream.write_all(request).await?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    let text = String::from_utf8(raw)?;
    let (headers, body) = text
        .split_once("\r\n\r\n")
        .ok_or("missing http header separator")?;
    let is_chunked = headers.lines().any(|l| {
        l.to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
    });
    if is_chunked {
        Ok(decode_chunked_body(body))
    } else {
        Ok(body.to_owned())
    }
}

fn decode_chunked_body(mut input: &str) -> String {
    let mut out = String::new();
    while let Some((size_line, rest)) = input.split_once("\r\n") {
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        if size == 0 || rest.len() < size {
            break;
        }
        out.push_str(&rest[..size]);
        input = rest[size..].strip_prefix("\r\n").unwrap_or(&rest[size..]);
    }
    out
}

pub(super) async fn open_session(socket_path: &Path) -> TestResult<(String, String)> {
    let mut caps: Vec<String> = BROWSER_CAPABILITIES
        .iter()
        .map(|cap| format!("tool:{cap}"))
        .collect();
    caps.push("artifact.read(*)".to_owned());
    let open = unix_rpc(
        socket_path,
        "session.open",
        json!({
            "protocol_version": "1.0.0",
            "capabilities": caps,
        }),
    )
    .await?;
    if open.get("error").is_some() {
        return Err(format!("session.open failed: {open}").into());
    }
    let sid = open["result"]["session_id"]
        .as_str()
        .ok_or("missing session_id")?
        .to_owned();
    let token = open["result"]["cap_token"]
        .as_str()
        .ok_or("missing cap_token")?
        .to_owned();
    Ok((sid, token))
}

pub(super) async fn run_cap_job(
    socket_path: &Path,
    sid: &str,
    token: &str,
    name: &str,
    params: Value,
) -> TestResult<Value> {
    let start = unix_rpc(
        socket_path,
        "job.start",
        json!({
            "session_id": sid,
            "cap_token": token,
            "kind": "capability",
            "name": name,
            "params": params,
        }),
    )
    .await?;
    if start.get("error").is_some() {
        return Err(format!("job.start {name} failed: {start}").into());
    }
    let jid = start["result"]["job_id"]
        .as_str()
        .ok_or("missing job_id")?
        .to_owned();

    let mut terminal = String::new();
    for _ in 0..200 {
        let status = unix_rpc(
            socket_path,
            "job.status",
            json!({ "session_id": sid, "cap_token": token, "job_id": jid }),
        )
        .await?;
        let disc = status["result"]["status"]["status"].as_str().unwrap_or("");
        if matches!(disc, "exited" | "killed" | "failed") {
            terminal = disc.to_owned();
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    if terminal.is_empty() {
        return Err(format!("job {name} did not terminate").into());
    }
    let sse = unix_http_get(
        socket_path,
        &format!("/job/attach?session_id={sid}&job_id={jid}"),
        Some(token),
    )
    .await?;
    let mut result_val = Value::Null;
    for line in sse.lines() {
        if let Some(data) = line.strip_prefix("data:")
            && let Ok(frame) = serde_json::from_str::<Value>(data.trim())
            && frame["kind"] == "result"
        {
            result_val = frame["value"].clone();
        }
    }
    Ok(json!({ "status": terminal, "result": result_val }))
}

pub(super) async fn read_resource(
    socket_path: &Path,
    sid: &str,
    token: &str,
    uri: &str,
) -> TestResult<Value> {
    let resp = unix_rpc(
        socket_path,
        "state.read",
        json!({ "session_id": sid, "cap_token": token, "uri": uri }),
    )
    .await?;
    if resp.get("error").is_some() {
        return Err(format!("state.read {uri} failed: {resp}").into());
    }
    Ok(resp["result"].clone())
}

pub(super) async fn fetch_artifact_bytes(
    socket_path: &Path,
    sid: &str,
    token: &str,
    artifact_id: &str,
) -> TestResult<Vec<u8>> {
    let req = format!(
        "GET /artifacts/{artifact_id} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nX-AXP-Session-Id: {sid}\r\nConnection: close\r\n\r\n"
    );
    let mut stream = UnixStream::connect(socket_path).await?;
    stream.write_all(req.as_bytes()).await?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("missing http header separator in artifact response")?;
    let headers = String::from_utf8_lossy(&raw[..sep]);
    let status_line = headers.lines().next().unwrap_or("");
    let body = &raw[sep + 4..];
    let is_chunked = headers.lines().any(|l| {
        l.to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
    });
    let decoded = if is_chunked {
        let mut out = Vec::new();
        let mut cursor = body;
        while let Some(pos) = cursor.windows(2).position(|w| w == b"\r\n") {
            let size_str = String::from_utf8_lossy(&cursor[..pos]);
            let size_hex = size_str.split(';').next().unwrap_or("").trim();
            let Ok(size) = usize::from_str_radix(size_hex, 16) else {
                break;
            };
            if size == 0 {
                break;
            }
            let data = &cursor[pos + 2..];
            if data.len() < size {
                break;
            }
            out.extend_from_slice(&data[..size]);
            cursor = data[size..].strip_prefix(b"\r\n").unwrap_or(&data[size..]);
        }
        out
    } else {
        body.to_vec()
    };
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if status != 200 {
        let preview = String::from_utf8_lossy(&decoded[..decoded.len().min(200)]);
        return Err(
            format!("GET /artifacts/{artifact_id} returned {status_line}: {preview}").into(),
        );
    }
    Ok(decoded)
}

pub(super) async fn spawn_html_server(
    html: &str,
    path: &str,
) -> TestResult<(String, oneshot::Sender<()>, JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
    let body = html.as_bytes().to_vec();
    let expected_path = path.to_owned();
    let task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                accepted = listener.accept() => {
                    let Ok((mut sock, _)) = accepted else { break; };
                    let body = body.clone();
                    let expected_path = expected_path.clone();
                    tokio::spawn(async move {
                        let mut req_buf = [0u8; 4096];
                        let Ok(n) = sock.read(&mut req_buf).await else { return; };
                        let req = String::from_utf8_lossy(&req_buf[..n]);
                        let first_line = req.lines().next().unwrap_or("");
                        let (status, payload) = if first_line.contains(&expected_path) {
                            ("200 OK", body.as_slice())
                        } else {
                            ("404 Not Found", b"not found".as_slice())
                        };
                        let header = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload.len()
                        );
                        let _ = sock.write_all(header.as_bytes()).await;
                        let _ = sock.write_all(payload).await;
                        let _ = sock.flush().await;
                    });
                }
            }
        }
    });
    Ok((format!("http://{addr}{path}"), shutdown_tx, task))
}
