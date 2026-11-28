//! Main-process plugin lifecycle: spawn/watchdog for `plugin-host` child
//! processes, and the first permission-checked host function (`host_fetch`).
//!
//! architecture-notes.md section 4.3 (spawn/IPC/watchdog model) and 4.6
//! (security boundaries): the permission decision for every host-function
//! call lives here, in the main process, never in `plugin-host`
//! (CODING_STANDARDS.md #6 — mechanism vs. policy). `plugin-host` only ever
//! forwards a `host.invoke` request and relays back whatever this module
//! decides.

use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{oneshot, Mutex};
use tokio::time::timeout;

use crate::manifest::PluginManifest;

/// How long the main process waits for a response to an outbound
/// `plugin.call` IPC request before treating the child as hung
/// (architecture-notes.md 4.3's IPC watchdog, the "dış/son hat").
///
/// Must strictly exceed every operation-specific timeout a `plugin.call` can
/// legitimately take while still inside its own budget — e.g.
/// `HOST_FETCH_TIMEOUT` below. If this were allowed to be smaller (it used to
/// be, at 5s, found in the #34 security review of PR #32), a legitimate,
/// permitted `host_fetch` that simply uses the time it's entitled to (5-10s)
/// would trip this outer watchdog first and have the entire plugin-host
/// process violently killed, instead of its own inner timeout returning a
/// clean per-call JSON-RPC error. This is a pure ordering requirement:
/// whichever inner timeout is largest must still be strictly less than this
/// one.
const CALL_TIMEOUT: Duration = Duration::from_secs(15);

/// How long a single outbound `host_fetch` HTTP request may run before it's
/// abandoned. Independent of `CALL_TIMEOUT` above — this bounds the main
/// process's own network call so a slow/stalled remote server can't block it
/// indefinitely (defense in depth, CODING_STANDARDS.md #5). Must stay
/// strictly less than `CALL_TIMEOUT` — see the ordering note on that
/// constant.
const HOST_FETCH_TIMEOUT: Duration = Duration::from_secs(10);

/// Upper bound on how many bytes of a `host_fetch` response body the main
/// (trusted) process will buffer. Without this, an allowed host returning an
/// arbitrarily large body — nothing in `allowed_hosts` implies anything about
/// response size — could OOM the main process via `.text()`, which buffers
/// the whole body unconditionally. 10 MiB matches the CI package-size
/// ceiling already used for a plugin's own `ui/` bundle
/// (architecture-notes.md 5.3), a reasonable order of magnitude for a
/// plugin-to-API response and comfortably larger than typical JSON payloads.
const MAX_HOST_FETCH_RESPONSE_BYTES: usize = 10 * 1024 * 1024;

#[derive(Debug)]
pub enum LifecycleError {
    SpawnFailed(std::io::Error),
    UnknownPlugin(String),
    Unhealthy(String),
    Timeout,
    Io(std::io::Error),
}

impl fmt::Display for LifecycleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LifecycleError::SpawnFailed(e) => write!(f, "failed to spawn plugin-host: {e}"),
            LifecycleError::UnknownPlugin(id) => write!(f, "no active plugin-host for '{id}'"),
            LifecycleError::Unhealthy(id) => write!(f, "plugin-host for '{id}' is unhealthy"),
            LifecycleError::Timeout => write!(f, "plugin-host did not respond within the timeout"),
            LifecycleError::Io(e) => write!(f, "IPC I/O error: {e}"),
        }
    }
}

impl std::error::Error for LifecycleError {}

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>;

struct PluginHostHandle {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    pending: PendingMap,
    next_id: Arc<AtomicU64>,
    healthy: Arc<AtomicBool>,
}

/// Owns every active plugin's `plugin-host` child process. Stored as Tauri
/// managed state (`Arc<PluginLifecycleManager>`) so the Tauri command layer
/// and the per-plugin stdout reader tasks can share it.
pub struct PluginLifecycleManager {
    handles: Mutex<HashMap<String, PluginHostHandle>>,
    http: reqwest::Client,
}

impl PluginLifecycleManager {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            // host_fetch must not auto-follow redirects: a redirect response
            // could point at a host outside `allowed_hosts`, and the only
            // enforcement point is this process — never re-checked mid-flight
            // inside reqwest's own redirect handling.
            .redirect(reqwest::redirect::Policy::none())
            .timeout(HOST_FETCH_TIMEOUT)
            .build()
            .expect("failed to build host_fetch HTTP client");
        PluginLifecycleManager {
            handles: Mutex::new(HashMap::new()),
            http,
        }
    }

    /// Spawns `command` as the `plugin-host` child for `plugin_id` and wires
    /// up the stdio JSON-RPC reader task. `command`'s stdio is always
    /// overridden to piped here — the caller only chooses the program/args.
    ///
    /// If `plugin_id` already has an active handle, it is killed and waited
    /// on *before* the new process is spawned — `tokio::process::Child`
    /// doesn't kill-on-drop, so simply overwriting the map entry would leak
    /// the old child as an orphan nothing can reach again, including
    /// `shutdown_all()` (architecture-notes.md 4.3's "orphan process kalmaz"
    /// guarantee).
    pub async fn activate(
        &self,
        plugin_id: String,
        mut command: Command,
        manifest: Arc<PluginManifest>,
    ) -> Result<(), LifecycleError> {
        self.kill_handle(&plugin_id).await;

        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let mut child = command.spawn().map_err(LifecycleError::SpawnFailed)?;
        let stdout = child.stdout.take().expect("stdout was piped above");
        let stderr = child.stderr.take().expect("stderr was piped above");
        let stdin = Arc::new(Mutex::new(
            child.stdin.take().expect("stdin was piped above"),
        ));
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let healthy = Arc::new(AtomicBool::new(true));

        tokio::spawn(forward_stderr_to_log(stderr, plugin_id.clone()));
        tokio::spawn(run_reader_loop(
            stdout,
            pending.clone(),
            stdin.clone(),
            manifest,
            self.http.clone(),
            plugin_id.clone(),
            healthy.clone(),
        ));

        let handle = PluginHostHandle {
            child,
            stdin,
            pending,
            next_id: Arc::new(AtomicU64::new(1)),
            healthy,
        };
        self.handles.lock().await.insert(plugin_id, handle);
        Ok(())
    }

    /// Sends a `plugin.call` (or any other inbound-to-plugin-host) IPC
    /// request and waits for its correlated response, subject to the
    /// watchdog timeout.
    pub async fn call(
        &self,
        plugin_id: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, LifecycleError> {
        self.call_with_timeout(plugin_id, method, params, CALL_TIMEOUT)
            .await
    }

    async fn call_with_timeout(
        &self,
        plugin_id: &str,
        method: &str,
        params: Value,
        call_timeout: Duration,
    ) -> Result<Value, LifecycleError> {
        let (stdin, pending, next_id) = {
            let handles = self.handles.lock().await;
            let handle = handles
                .get(plugin_id)
                .ok_or_else(|| LifecycleError::UnknownPlugin(plugin_id.to_string()))?;
            if !handle.healthy.load(Ordering::SeqCst) {
                return Err(LifecycleError::Unhealthy(plugin_id.to_string()));
            }
            (
                handle.stdin.clone(),
                handle.pending.clone(),
                handle.next_id.clone(),
            )
        };

        let id = next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        pending.lock().await.insert(id, tx);

        let request = json!({ "method": method, "params": params, "id": id });
        if let Err(err) = write_line(&stdin, &request).await {
            pending.lock().await.remove(&id);
            self.mark_unhealthy_and_kill(plugin_id).await;
            return Err(LifecycleError::Io(err));
        }

        match timeout(call_timeout, rx).await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(_)) => {
                // Sender was dropped without replying — the reader task hit
                // EOF/an error (child exited or stdout broke).
                self.mark_unhealthy_and_kill(plugin_id).await;
                Err(LifecycleError::Unhealthy(plugin_id.to_string()))
            }
            Err(_) => {
                pending.lock().await.remove(&id);
                self.mark_unhealthy_and_kill(plugin_id).await;
                Err(LifecycleError::Timeout)
            }
        }
    }

    /// Routes every IPC-failure path (write error, dropped reply channel,
    /// watchdog timeout) through `kill_handle()` — the same helper
    /// `activate()`/`shutdown_all()` use — instead of calling `start_kill()`
    /// directly. The handle is reachable from the map until the next
    /// `activate()`/`shutdown_all()` reaps it, so this isn't a real orphan
    /// either way, but a second kill path that forgets to `wait()` is still
    /// an inconsistency worth avoiding (issue #28).
    async fn mark_unhealthy_and_kill(&self, plugin_id: &str) {
        self.kill_handle(plugin_id).await;
    }

    /// Removes and terminates `plugin_id`'s handle, if one exists, waiting
    /// for the child to actually exit before returning. No-op if there is no
    /// active handle for `plugin_id`. The lock is released before the
    /// `wait()` so a slow-to-exit child for one plugin never blocks
    /// activation/lookup of other plugins.
    async fn kill_handle(&self, plugin_id: &str) {
        let removed = self.handles.lock().await.remove(plugin_id);
        if let Some(mut handle) = removed {
            let _ = handle.child.start_kill();
            let _ = handle.child.wait().await;
        }
    }

    /// Terminates every active plugin-host child. Called on app shutdown so
    /// no orphan processes survive (architecture-notes.md 4.3).
    pub async fn shutdown_all(&self) {
        let plugin_ids: Vec<String> = self.handles.lock().await.keys().cloned().collect();
        for plugin_id in plugin_ids {
            self.kill_handle(&plugin_id).await;
        }
    }
}

impl Default for PluginLifecycleManager {
    fn default() -> Self {
        Self::new()
    }
}

async fn write_line(stdin: &Arc<Mutex<ChildStdin>>, value: &Value) -> std::io::Result<()> {
    let mut encoded = serde_json::to_string(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    encoded.push('\n');
    let mut writer = stdin.lock().await;
    writer.write_all(encoded.as_bytes()).await?;
    writer.flush().await
}

async fn forward_stderr_to_log(stderr: tokio::process::ChildStderr, plugin_id: String) {
    let mut lines = BufReader::new(stderr).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        eprintln!("plugin-host[{plugin_id}] stderr: {line}");
    }
}

async fn run_reader_loop(
    stdout: tokio::process::ChildStdout,
    pending: PendingMap,
    stdin: Arc<Mutex<ChildStdin>>,
    manifest: Arc<PluginManifest>,
    http: reqwest::Client,
    plugin_id: String,
    healthy: Arc<AtomicBool>,
) {
    let mut lines = BufReader::new(stdout).lines();
    loop {
        let line = match lines.next_line().await {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(err) => {
                eprintln!("plugin-lifecycle[{plugin_id}]: stdout read error: {err}");
                break;
            }
        };
        if line.trim().is_empty() {
            continue;
        }

        let message: Value = match serde_json::from_str(&line) {
            Ok(value) => value,
            Err(err) => {
                eprintln!("plugin-lifecycle[{plugin_id}]: malformed IPC line: {err}");
                continue;
            }
        };

        match message.get("method").and_then(Value::as_str) {
            Some("host.invoke") => {
                handle_host_invoke(&message, &manifest, &http, &stdin, &plugin_id).await;
            }
            Some("plugin.log") => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                eprintln!("plugin-host[{plugin_id}] log: {params}");
            }
            Some(other) => {
                eprintln!("plugin-lifecycle[{plugin_id}]: unexpected outbound method '{other}'");
            }
            None => {
                // No `method` field: a response correlated to one of our
                // outbound `plugin.call` requests by `id`.
                if let Some(id) = message.get("id").and_then(Value::as_u64) {
                    if let Some(tx) = pending.lock().await.remove(&id) {
                        let _ = tx.send(message);
                    }
                }
            }
        }
    }

    healthy.store(false, Ordering::SeqCst);
    // Drop any still-pending callers now so they fail fast on a closed
    // reply channel instead of waiting out the full watchdog timeout.
    pending.lock().await.clear();
}

async fn handle_host_invoke(
    request: &Value,
    manifest: &PluginManifest,
    http: &reqwest::Client,
    stdin: &Arc<Mutex<ChildStdin>>,
    plugin_id: &str,
) {
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    let fn_name = params.get("fn").and_then(Value::as_str).unwrap_or("");
    let args = params.get("args").cloned().unwrap_or(Value::Null);

    let response = match invoke_host_function(manifest, http, fn_name, &args).await {
        Ok(result) => json!({ "result": result, "id": id }),
        Err(message) => json!({ "error": { "code": -32000, "message": message }, "id": id }),
    };

    if let Err(err) = write_line(stdin, &response).await {
        eprintln!("plugin-lifecycle[{plugin_id}]: failed to write host.invoke response: {err}");
    }
}

/// The single authority for "is this plugin allowed to do this" — never
/// duplicated in `plugin-host` (CODING_STANDARDS.md #6, architecture-notes.md
/// 4.6). Two independent checks gate every call: the `fn` name must be on the
/// manifest's `host_functions` allowlist, and (for `host_fetch`) the target
/// host must be on `allowed_hosts` — matching architecture-notes.md 4.2's two
/// separate permission fields.
async fn invoke_host_function(
    manifest: &PluginManifest,
    http: &reqwest::Client,
    fn_name: &str,
    args: &Value,
) -> Result<Value, String> {
    if fn_name.is_empty() {
        return Err("host.invoke request is missing 'fn'".to_string());
    }
    if !manifest
        .permissions
        .host_functions
        .iter()
        .any(|allowed| allowed == fn_name)
    {
        return Err(format!(
            "host function '{fn_name}' is not in this plugin's manifest host_functions allowlist"
        ));
    }

    match fn_name {
        "host_fetch" => host_fetch(manifest, http, args).await,
        other => Err(format!("host function '{other}' has no implementation yet")),
    }
}

async fn host_fetch(manifest: &PluginManifest, http: &reqwest::Client, args: &Value) -> Result<Value, String> {
    if !manifest.permissions.network.allow_fetch {
        return Err("network access is not permitted by this plugin's manifest".to_string());
    }
    let url_str = args
        .get("url")
        .and_then(Value::as_str)
        .ok_or("host_fetch requires a string 'url' argument")?;
    let url = reqwest::Url::parse(url_str).map_err(|e| format!("invalid url: {e}"))?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err(format!("unsupported url scheme '{}'", url.scheme()));
    }
    let host = url.host_str().ok_or("url has no host")?;
    let allowed = manifest
        .permissions
        .network
        .allowed_hosts
        .iter()
        .any(|h| h.as_str().eq_ignore_ascii_case(host));
    if !allowed {
        return Err(format!("host '{host}' is not in allowed_hosts"));
    }

    let mut response = http
        .get(url)
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    let status = response.status().as_u16();

    // Read chunk-by-chunk instead of `.text()`/`.bytes()`, which buffer the
    // entire body before this function ever sees it — that would let an
    // allowed host OOM the main process regardless of this limit. Bailing
    // out mid-stream (dropping `response`) also stops the transfer instead
    // of reading the rest of an oversized body just to discard it.
    let mut body_bytes: Vec<u8> = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| format!("failed to read response body: {e}"))?
    {
        if body_bytes.len() + chunk.len() > MAX_HOST_FETCH_RESPONSE_BYTES {
            return Err(format!(
                "response body exceeds the {MAX_HOST_FETCH_RESPONSE_BYTES}-byte host_fetch limit"
            ));
        }
        body_bytes.extend_from_slice(&chunk);
    }
    let body = String::from_utf8(body_bytes)
        .map_err(|e| format!("response body is not valid UTF-8: {e}"))?;
    Ok(json!({ "status": status, "body": body }))
}

/// Test-only entry point for activating a plugin by manifest path (no real
/// activation UI yet, per issue #8's scope). Spawns the sibling
/// `plugin-host` binary for the manifest's directory and registers it under
/// `manifest.id`.
#[tauri::command]
pub async fn activate_plugin(
    manifest_path: String,
    manager: tauri::State<'_, Arc<PluginLifecycleManager>>,
) -> Result<String, String> {
    let manifest_path = PathBuf::from(manifest_path);
    let manifest =
        crate::manifest::load_manifest(&manifest_path).map_err(|e| e.to_string())?;
    let plugin_dir = manifest_path
        .parent()
        .ok_or_else(|| "manifest path has no parent directory".to_string())?
        .to_path_buf();
    let plugin_id = manifest.id.as_str().to_string();

    let exe = plugin_host_exe_path().map_err(|e| e.to_string())?;
    let mut command = Command::new(exe);
    command.arg("--plugin-dir").arg(&plugin_dir);

    manager
        .activate(plugin_id.clone(), command, Arc::new(manifest))
        .await
        .map_err(|e| e.to_string())?;
    Ok(plugin_id)
}

/// Host-side half of the postMessage bridge (architecture-notes.md 4.4/4.5
/// step 5): the React shell calls this after receiving a
/// `{type: "call_wasm", fn, requestId, args}` message from a plugin's
/// sandboxed iframe — the iframe itself never reaches this command, or any
/// other Tauri/axum entry point, directly. Unwraps the raw `plugin.call`
/// JSON-RPC envelope (`{"result": ...}` / `{"error": {"message": ...}}`)
/// into a plain `Result` so the frontend only has one error path to handle
/// (IPC/timeout/unhealthy failures from `call()` and `plugin.call`-level
/// errors both surface as `Err(String)`), the same unwrapping
/// `invoke_host_sync` already does on the `plugin-host` side of this same
/// envelope shape.
#[tauri::command]
pub async fn call_plugin_function(
    plugin_id: String,
    function: String,
    args: Value,
    manager: tauri::State<'_, Arc<PluginLifecycleManager>>,
) -> Result<Value, String> {
    let response = manager
        .call(&plugin_id, "plugin.call", json!({ "fn": function, "args": args }))
        .await
        .map_err(|e| e.to_string())?;
    unwrap_plugin_call_response(response)
}

/// Pulled out of `call_plugin_function` so the envelope-unwrapping logic is
/// unit-testable without a `tauri::State`/running app (mirrors
/// `invoke_host_sync`'s identical unwrap on the `plugin-host` side of this
/// same `plugin.call` response shape).
fn unwrap_plugin_call_response(response: Value) -> Result<Value, String> {
    if let Some(error) = response.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("plugin call failed");
        return Err(message.to_string());
    }
    Ok(response.get("result").cloned().unwrap_or(Value::Null))
}

fn plugin_host_exe_path() -> std::io::Result<PathBuf> {
    let mut path = std::env::current_exe()?;
    path.set_file_name(if cfg!(windows) {
        "plugin-host.exe"
    } else {
        "plugin-host"
    });
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    fn manifest_with(allow_fetch: bool, allowed_hosts: &[&str], host_functions: &[&str]) -> PluginManifest {
        let hosts = allowed_hosts
            .iter()
            .map(|h| format!("\"{h}\""))
            .collect::<Vec<_>>()
            .join(",");
        let fns = host_functions
            .iter()
            .map(|f| format!("\"{f}\""))
            .collect::<Vec<_>>()
            .join(",");
        let json = format!(
            r#"{{
                "id": "com.example.test",
                "version": "1.0.0",
                "name": "Test",
                "entry": {{ "wasm": "module.wasm", "ui": "ui/index.html" }},
                "permissions": {{
                    "network": {{ "allow_fetch": {allow_fetch}, "allowed_hosts": [{hosts}] }},
                    "host_functions": [{fns}]
                }}
            }}"#
        );
        serde_json::from_str(&json).expect("test manifest should parse")
    }

    #[test]
    fn disallowed_host_fetch_is_rejected_before_network_call() {
        tauri::async_runtime::block_on(async {
            let manifest = manifest_with(true, &["allowed.example.com"], &["host_fetch"]);
            let http = reqwest::Client::new();
            // TEST-NET-1 (RFC 5737): guaranteed non-routable, so a real
            // network attempt would hang/time out, not fail instantly.
            // Wrapping in a short outer timeout proves the permission check
            // returns before any connection is attempted.
            let args = json!({ "url": "http://192.0.2.1/" });
            let outcome = timeout(
                Duration::from_millis(500),
                invoke_host_function(&manifest, &http, "host_fetch", &args),
            )
            .await
            .expect("permission check must reject before attempting the network, not hang");
            let err = outcome.expect_err("disallowed host must be rejected");
            assert!(err.contains("not in allowed_hosts"), "unexpected error: {err}");
        });
    }

    #[test]
    fn host_function_not_in_allowlist_is_rejected() {
        tauri::async_runtime::block_on(async {
            let manifest = manifest_with(true, &["allowed.example.com"], &[]);
            let http = reqwest::Client::new();
            let args = json!({ "url": "http://allowed.example.com/" });
            let err = invoke_host_function(&manifest, &http, "host_fetch", &args)
                .await
                .expect_err("host_fetch absent from host_functions allowlist must be rejected");
            assert!(err.contains("host_functions allowlist"), "unexpected error: {err}");
        });
    }

    #[test]
    fn network_not_allowed_is_rejected() {
        tauri::async_runtime::block_on(async {
            let manifest = manifest_with(false, &["allowed.example.com"], &["host_fetch"]);
            let http = reqwest::Client::new();
            let args = json!({ "url": "http://allowed.example.com/" });
            let err = invoke_host_function(&manifest, &http, "host_fetch", &args)
                .await
                .expect_err("allow_fetch=false must be rejected");
            assert!(err.contains("network access"), "unexpected error: {err}");
        });
    }

    #[test]
    fn allowed_host_fetch_succeeds() {
        tauri::async_runtime::block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind local test listener");
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                if let Ok((mut socket, _)) = listener.accept().await {
                    let mut buf = [0u8; 1024];
                    let _ = socket.read(&mut buf).await;
                    let body = "hello";
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                }
            });

            let manifest = manifest_with(true, &["127.0.0.1"], &["host_fetch"]);
            let http = reqwest::Client::new();
            let url = format!("http://{addr}/");
            let args = json!({ "url": url });
            let result = invoke_host_function(&manifest, &http, "host_fetch", &args)
                .await
                .expect("allowed host_fetch should succeed");
            assert_eq!(result["status"], 200);
            assert_eq!(result["body"], "hello");
        });
    }

    /// Shells out to a platform process-listing tool rather than pulling in
    /// a crate — this is test-only, and mirrors `hanging_command()` below
    /// already shelling out for its dummy child.
    fn pid_is_running(pid: u32) -> bool {
        if cfg!(windows) {
            let output = std::process::Command::new("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/NH"])
                .output()
                .expect("tasklist should run");
            String::from_utf8_lossy(&output.stdout).contains(&pid.to_string())
        } else {
            std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .status()
                .map(|status| status.success())
                .unwrap_or(false)
        }
    }

    #[test]
    fn activate_kills_previous_handle_for_same_plugin_id() {
        tauri::async_runtime::block_on(async {
            let manager = PluginLifecycleManager::new();
            let manifest = Arc::new(manifest_with(false, &[], &[]));

            manager
                .activate("dup-plugin".to_string(), hanging_command(), manifest.clone())
                .await
                .expect("first activation should succeed");

            let old_pid = {
                let handles = manager.handles.lock().await;
                handles
                    .get("dup-plugin")
                    .unwrap()
                    .child
                    .id()
                    .expect("child should still have a pid right after spawn")
            };
            assert!(
                pid_is_running(old_pid),
                "sanity check: first child should be alive right after spawn"
            );

            manager
                .activate("dup-plugin".to_string(), hanging_command(), manifest)
                .await
                .expect("re-activating the same plugin id should succeed");

            assert!(
                !pid_is_running(old_pid),
                "old plugin-host process (pid {old_pid}) must be killed, not orphaned, \
                 when the same plugin id is re-activated"
            );

            let handles = manager.handles.lock().await;
            assert_eq!(
                handles.len(),
                1,
                "re-activating the same plugin id must not leave two handles behind"
            );
        });
    }

    #[test]
    fn host_fetch_rejects_oversized_response_body() {
        tauri::async_runtime::block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind local test listener");
            let addr = listener.local_addr().unwrap();
            let oversized_len = MAX_HOST_FETCH_RESPONSE_BYTES + 4096;
            tokio::spawn(async move {
                if let Ok((mut socket, _)) = listener.accept().await {
                    let mut buf = [0u8; 1024];
                    let _ = socket.read(&mut buf).await;
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {oversized_len}\r\nConnection: close\r\n\r\n"
                    );
                    if socket.write_all(header.as_bytes()).await.is_err() {
                        return;
                    }
                    let chunk = vec![b'a'; 64 * 1024];
                    let mut remaining = oversized_len;
                    while remaining > 0 {
                        let n = remaining.min(chunk.len());
                        if socket.write_all(&chunk[..n]).await.is_err() {
                            // The client (correctly) hung up once it saw the
                            // body exceed the limit — not a test failure.
                            break;
                        }
                        remaining -= n;
                    }
                }
            });

            let manifest = manifest_with(true, &["127.0.0.1"], &["host_fetch"]);
            let http = reqwest::Client::new();
            let url = format!("http://{addr}/");
            let args = json!({ "url": url });
            let err = invoke_host_function(&manifest, &http, "host_fetch", &args)
                .await
                .expect_err("oversized response body must be rejected");
            assert!(
                err.contains("exceeds") && err.contains("host_fetch limit"),
                "unexpected error: {err}"
            );
        });
    }

    /// Acceptance test for issue #45: proves `activate()` really runs the
    /// `plugin-host` binary against a directory produced by
    /// `plugin_install::install_plugin_into` — not a hand-picked manifest
    /// directory, the actual `~/.argoptic/plugins/<id>/versions/<version>/`
    /// shape architecture-notes.md 4.1 specifies (rooted at a throwaway temp
    /// dir here instead of the real home directory, so this test doesn't
    /// touch the machine's real `~/.argoptic`).
    #[test]
    fn activate_runs_the_real_plugin_host_from_an_installed_package() {
        tauri::async_runtime::block_on(async {
            let fixture_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/host-function-plugin");
            let install_root = std::env::temp_dir().join(format!(
                "argoptic-activate-from-install-test-{}",
                std::process::id()
            ));

            let installed = crate::plugin_install::install_plugin_into(&fixture_dir, &install_root)
                .expect("fixture package should install cleanly");

            let exe = plugin_host_exe_path_for_unit_tests();
            let mut command = Command::new(exe);
            command.arg("--plugin-dir").arg(&installed.version_dir);

            let plugin_id = installed.manifest.id.as_str().to_string();
            let manager = PluginLifecycleManager::new();
            manager
                .activate(plugin_id.clone(), command, Arc::new(installed.manifest))
                .await
                .expect("activating the installed plugin should succeed");

            let response = manager
                .call(
                    &plugin_id,
                    "plugin.call",
                    json!({ "fn": "count_vowels", "args": ["hello world"] }),
                )
                .await
                .expect("plugin.call should round-trip through the installed plugin-host");

            // `hello_world` is allowlisted in the fixture manifest but has no
            // real implementation in `invoke_host_function` yet, so this
            // call is expected to fail — the point isn't a successful
            // business result, it's that extism's own wasm-trap error
            // message names `count_vowels` (the fixture's exported
            // function) and the compiled `.wasm` file itself. That text can
            // only appear here if the whole chain genuinely ran:
            // `plugin-host` spawned against `installed.version_dir`, extism
            // loading `module.wasm` from that exact installed directory and
            // actually executing it, and the `host.invoke` IPC round-trip
            // reaching this process's permission check.
            let message = response["error"]["message"].as_str().unwrap_or_default();
            assert!(
                message.contains("count_vowels"),
                "expected the real plugin-host's wasm execution error to name the fixture's \
                 'count_vowels' export, got: {response}"
            );

            std::fs::remove_dir_all(&install_root).ok();
        });
    }

    /// `plugin_host_exe_path()` (sibling of `current_exe()`) is right for the
    /// real app binary, but this unit-test binary's own directory varies by
    /// build setup (observed here under `target/debug/build/argoptic/<hash>/out/`,
    /// not the more typical `target/debug/deps/`) — not a fixed number of
    /// levels below `plugin-host.exe`'s `target/<profile>/`.
    /// `CARGO_BIN_EXE_<name>` (what `tests/plugin_host_integration.rs` uses)
    /// isn't an option either — Cargo only defines that env var at compile
    /// time for integration test targets, not for a lib's own `#[cfg(test)]`
    /// unit tests. So walk up from the test binary's own directory until an
    /// ancestor actually contains `plugin-host.exe` — true in exactly one
    /// shared ancestor regardless of how many levels down the test binary
    /// itself landed.
    fn plugin_host_exe_path_for_unit_tests() -> PathBuf {
        let exe_name = if cfg!(windows) {
            "plugin-host.exe"
        } else {
            "plugin-host"
        };
        let mut dir =
            std::env::current_exe().expect("current_exe() should resolve in a test binary");
        dir.pop(); // strip the test binary's own file name
        loop {
            let candidate = dir.join(exe_name);
            if candidate.exists() {
                return candidate;
            }
            if !dir.pop() {
                panic!(
                    "could not locate {exe_name} by walking up from the test binary's directory"
                );
            }
        }
    }

    #[test]
    fn unwrap_plugin_call_response_returns_result_on_success() {
        let response = json!({ "result": { "count": 30 }, "id": 1 });
        let value = unwrap_plugin_call_response(response).expect("success response must unwrap");
        assert_eq!(value, json!({ "count": 30 }));
    }

    #[test]
    fn unwrap_plugin_call_response_surfaces_error_message() {
        let response = json!({ "error": { "code": -32000, "message": "boom" }, "id": 1 });
        let err = unwrap_plugin_call_response(response)
            .expect_err("error response must become an Err, not a Value");
        assert_eq!(err, "boom");
    }

    fn hanging_command() -> Command {
        if cfg!(windows) {
            let mut cmd = Command::new("cmd");
            cmd.args(["/C", "more"]);
            cmd
        } else {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", "sleep 30"]);
            cmd
        }
    }

    #[test]
    fn non_responsive_child_times_out_and_is_killed_via_kill_handle() {
        tauri::async_runtime::block_on(async {
            let manager = PluginLifecycleManager::new();
            let manifest = Arc::new(manifest_with(false, &[], &[]));
            manager
                .activate("test-plugin".to_string(), hanging_command(), manifest)
                .await
                .expect("spawning the dummy hanging child should succeed");

            let pid = {
                let handles = manager.handles.lock().await;
                handles
                    .get("test-plugin")
                    .unwrap()
                    .child
                    .id()
                    .expect("child should still have a pid right after spawn")
            };

            let result = manager
                .call_with_timeout(
                    "test-plugin",
                    "plugin.call",
                    json!({}),
                    Duration::from_millis(300),
                )
                .await;
            assert!(
                matches!(result, Err(LifecycleError::Timeout)),
                "expected a watchdog timeout, got {result:?}"
            );

            // `mark_unhealthy_and_kill` must route through `kill_handle()`
            // (issue #28): the handle is removed from the map immediately
            // rather than being merely flagged and left for a later
            // `activate()`/`shutdown_all()` to reap...
            assert!(
                manager.handles.lock().await.get("test-plugin").is_none(),
                "watchdog timeout must remove the handle via kill_handle(), \
                 not just flag it unhealthy and leave it in the map"
            );
            // ...and the child must have actually been wait()ed on, not
            // just signaled with start_kill().
            assert!(
                !pid_is_running(pid),
                "kill_handle() must wait() for the child to exit, not just start_kill() it"
            );
        });
    }

    /// A dummy "plugin-host" that speaks just enough of the protocol for the
    /// test below: read one `plugin.call` line (ignored), forward a fixed
    /// `host.invoke` request for `host_fetch` against `url`, relay whatever
    /// line the main process sends back verbatim as the `plugin.call`
    /// response, then — like the real `plugin-host`'s own loop — keep
    /// reading (and discarding) lines until stdin closes, rather than
    /// exiting on its own. That makes a post-call liveness check on this
    /// process meaningful: it can only still be running because nothing
    /// killed it, never because it happened to finish its own script.
    /// Relaying the reply verbatim is valid here only because the main
    /// process's `host.invoke` reply (`{"result": ..., "id": 1}`, see
    /// `handle_host_invoke`) and the `plugin.call` response this needs to
    /// send (`{"id": 1, "result": ...}`) are the same JSON object — key
    /// order doesn't matter — since this is always the first call on a
    /// freshly activated handle (`next_id` starts at 1). Shells out rather
    /// than spawning a real Wasm module (mirrors `hanging_command()` above)
    /// so this test exercises the main process's own IPC/host_fetch timing
    /// without needing a wasm32 build pipeline.
    fn fake_host_fetch_plugin_command(url: &str) -> Command {
        let invoke_line = json!({
            "method": "host.invoke",
            "params": { "fn": "host_fetch", "args": { "url": url } },
            "id": 1
        })
        .to_string();

        if cfg!(windows) {
            let script = format!(
                "[Console]::In.ReadLine() | Out-Null; \
                 [Console]::Out.WriteLine('{invoke_line}'); [Console]::Out.Flush(); \
                 $reply = [Console]::In.ReadLine(); \
                 [Console]::Out.WriteLine($reply); [Console]::Out.Flush(); \
                 while ($true) {{ $line = [Console]::In.ReadLine(); if ($null -eq $line) {{ break }} }}"
            );
            let mut cmd = Command::new("powershell");
            cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
            cmd
        } else {
            let script = format!(
                "read _; echo '{invoke_line}'; read reply; echo \"$reply\"; \
                 while read -r _; do :; done"
            );
            let mut cmd = Command::new("sh");
            cmd.args(["-c", &script]);
            cmd
        }
    }

    /// Regression test for the #34 security review of PR #32: a `host_fetch`
    /// that legitimately uses time well inside its own `HOST_FETCH_TIMEOUT`
    /// (10s) budget — here, 6s, which is also well past the *old* 5s
    /// `CALL_TIMEOUT` — must complete with a clean result through the real
    /// outer watchdog (`PluginLifecycleManager::call`, not
    /// `call_with_timeout` with a test-chosen value), not have the whole
    /// plugin-host process killed out from under it.
    #[test]
    fn slow_but_in_budget_host_fetch_completes_without_killing_plugin_host() {
        tauri::async_runtime::block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind local test listener");
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                if let Ok((mut socket, _)) = listener.accept().await {
                    let mut buf = [0u8; 1024];
                    let _ = socket.read(&mut buf).await;
                    // Between the old, buggy 5s CALL_TIMEOUT and the 10s
                    // HOST_FETCH_TIMEOUT — legitimate and in-budget, but
                    // long enough to have tripped the outer watchdog before
                    // this fix.
                    tokio::time::sleep(Duration::from_secs(6)).await;
                    let body = "delayed-ok";
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                }
            });

            let manifest = Arc::new(manifest_with(true, &["127.0.0.1"], &["host_fetch"]));
            let command = fake_host_fetch_plugin_command(&format!("http://{addr}/"));

            let manager = PluginLifecycleManager::new();
            manager
                .activate("slow-host-fetch-plugin".to_string(), command, manifest)
                .await
                .expect("spawning the fake plugin-host should succeed");

            let pid = {
                let handles = manager.handles.lock().await;
                handles
                    .get("slow-host-fetch-plugin")
                    .unwrap()
                    .child
                    .id()
                    .expect("child should still have a pid right after spawn")
            };

            let result = manager
                .call("slow-host-fetch-plugin", "plugin.call", json!({}))
                .await
                .expect("an in-budget host_fetch must complete cleanly, not be killed");
            assert_eq!(result["result"]["status"], 200);
            assert_eq!(result["result"]["body"], "delayed-ok");

            assert!(
                pid_is_running(pid),
                "plugin-host must still be running after an in-budget host_fetch"
            );
            let handles = manager.handles.lock().await;
            assert!(
                handles
                    .get("slow-host-fetch-plugin")
                    .unwrap()
                    .healthy
                    .load(Ordering::SeqCst),
                "plugin-host must still be marked healthy after an in-budget host_fetch"
            );
        });
    }
}
