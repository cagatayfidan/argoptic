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
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a single outbound `host_fetch` HTTP request may run before it's
/// abandoned. Independent of `CALL_TIMEOUT` above — this bounds the main
/// process's own network call so a slow/stalled remote server can't block it
/// indefinitely (defense in depth, CODING_STANDARDS.md #5).
const HOST_FETCH_TIMEOUT: Duration = Duration::from_secs(10);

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
    pub async fn activate(
        &self,
        plugin_id: String,
        mut command: Command,
        manifest: Arc<PluginManifest>,
    ) -> Result<(), LifecycleError> {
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

    async fn mark_unhealthy_and_kill(&self, plugin_id: &str) {
        let mut handles = self.handles.lock().await;
        if let Some(handle) = handles.get_mut(plugin_id) {
            handle.healthy.store(false, Ordering::SeqCst);
            let _ = handle.child.start_kill();
        }
    }

    /// Terminates every active plugin-host child. Called on app shutdown so
    /// no orphan processes survive (architecture-notes.md 4.3).
    pub async fn shutdown_all(&self) {
        let mut handles = self.handles.lock().await;
        for handle in handles.values_mut() {
            let _ = handle.child.start_kill();
        }
        handles.clear();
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

    let response = http
        .get(url)
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    let status = response.status().as_u16();
    let body = response
        .text()
        .await
        .map_err(|e| format!("failed to read response body: {e}"))?;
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
    fn non_responsive_child_times_out_and_is_marked_unhealthy() {
        tauri::async_runtime::block_on(async {
            let manager = PluginLifecycleManager::new();
            let manifest = Arc::new(manifest_with(false, &[], &[]));
            manager
                .activate("test-plugin".to_string(), hanging_command(), manifest)
                .await
                .expect("spawning the dummy hanging child should succeed");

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

            let handles = manager.handles.lock().await;
            let handle = handles.get("test-plugin").unwrap();
            assert!(
                !handle.healthy.load(Ordering::SeqCst),
                "plugin should be marked unhealthy after a watchdog timeout"
            );
        });
    }
}
