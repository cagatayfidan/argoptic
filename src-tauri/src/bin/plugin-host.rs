//! `plugin-host`: the out-of-process runtime that loads a single plugin's
//! extism Wasm module and speaks newline-delimited JSON-RPC 2.0 with the main
//! process over stdio (architecture-notes.md 4.3).
//!
//! Trust boundary: this binary is the "less trusted" side. It must never
//! decide whether a host-function call is permitted — that policy decision
//! lives in the main process (`plugin_lifecycle::invoke_host_function`).
//! Every host function registered here only forwards a `host.invoke`
//! request over stdout and relays back whatever the main process decides
//! over stdin (CODING_STANDARDS.md #6 — mechanism vs. policy).
//!
//! Single-threaded by design: stdin/stdout are read/written synchronously,
//! one JSON-RPC line at a time. A `plugin.call` is only considered finished
//! once this process has written its response, and a host function's
//! blocking `host.invoke` round-trip (write request, read reply) happens
//! entirely inside that same call — so whatever line arrives next on stdin
//! is always exactly the reply this process is waiting for, never an
//! unrelated message (the main process only ever has one request in flight
//! per plugin-host, matching architecture-notes.md 4.5's step-by-step flow).

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use argoptic_lib::manifest::{load_manifest, PluginManifest};
use extism::{CurrentPlugin, Function, Manifest as ExtismManifest, Plugin, UserData, Val, Wasm, PTR};
use serde::Deserialize;
use serde_json::{json, Value};

/// Upper bound on a single `plugin.call`'s *compute* time, enforced by
/// extism's own epoch-interruption mechanism (`Manifest::with_timeout`,
/// backed by `config.epoch_interruption(true)` that extism always sets).
///
/// This only bounds pure Wasm execution: wasmtime's epoch counter is checked
/// at points compiled into Wasm bytecode (loop back-edges / function entries)
/// and is NEVER polled while control is parked inside a native host-function
/// callback doing blocking I/O — which is exactly what happens here while a
/// forwarded host function (`make_forwarding_function` below) blocks on
/// `read_line()` waiting for the main process's `host.invoke` reply. So for a
/// call that's blocked on a host-function round-trip (the architecture's own
/// primary example, architecture-notes.md 4.5's `host_fetch`), this timeout
/// cannot fire at all — it is not a defense against a slow/stalled host call,
/// only against a compute-bound Wasm loop. (A prior version of this comment
/// incorrectly claimed epoch-interruption was a general inner defense line
/// for all calls, including this one; see the #34 security review of PR #32.)
///
/// The actual bound on a blocking host-function round-trip is that
/// operation's own timeout on the main-process side (e.g.
/// `plugin_lifecycle::HOST_FETCH_TIMEOUT`, 10s) — that one has to be the
/// line of defense, and it in turn must stay strictly *less* than the main
/// process's outer IPC watchdog (`plugin_lifecycle::CALL_TIMEOUT`, 15s), so a
/// legitimate, in-budget host-function call always gets a clean per-call
/// JSON-RPC error instead of having this whole process killed out from under
/// it. For purely compute-bound calls (no blocking host function involved),
/// this 4.5s epoch timeout is still deliberately shorter than that same
/// outer watchdog, for the same reason.
const CALL_TIMEOUT: Duration = Duration::from_millis(4_500);

/// Upper bound on the plugin's Wasm linear memory (one page = 64 KiB, so 256
/// pages = 16 MiB) — the second, OS/runtime-independent defense line
/// alongside the Job Object memory limit architecture-notes.md 4.3 describes
/// for faz 2. Matches the same order of magnitude as the other size
/// ceilings already used in this codebase (5.3's wasm/ui bundle caps,
/// `plugin_lifecycle::MAX_HOST_FETCH_RESPONSE_BYTES`).
const MAX_MEMORY_PAGES: u32 = 256;

#[derive(Debug, Deserialize)]
struct RpcRequest {
    method: String,
    #[serde(default)]
    params: Value,
    #[serde(default)]
    id: Value,
}

fn parse_plugin_dir(args: &[String]) -> Option<&str> {
    args.iter()
        .position(|a| a == "--plugin-dir")
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let plugin_dir = match parse_plugin_dir(&args[1..]) {
        Some(dir) => PathBuf::from(dir),
        None => {
            eprintln!("plugin-host: missing required --plugin-dir argument");
            std::process::exit(1);
        }
    };

    let manifest = match load_manifest(&plugin_dir.join("manifest.json")) {
        Ok(manifest) => manifest,
        Err(err) => {
            eprintln!("plugin-host: failed to load manifest: {err}");
            std::process::exit(1);
        }
    };

    let plugin = match instantiate_plugin(&plugin_dir, &manifest) {
        Ok(plugin) => plugin,
        Err(err) => {
            eprintln!("plugin-host: failed to instantiate plugin: {err}");
            std::process::exit(1);
        }
    };

    eprintln!(
        "plugin-host: started for plugin-dir={}",
        plugin_dir.display()
    );
    run_ipc_loop(plugin);
}

/// Loads `entry.wasm` and registers one forwarding host function per
/// manifest `host_functions` entry. If the Wasm module imports a name that
/// isn't in that list, extism's linker fails instantiation outright — there
/// is no code path here that can register a function the manifest didn't
/// list (secure/fail-safe default, CODING_STANDARDS.md #4).
fn instantiate_plugin(
    plugin_dir: &Path,
    manifest: &PluginManifest,
) -> Result<Plugin, extism::Error> {
    let wasm_path = plugin_dir.join(manifest.entry.wasm.as_path());
    let extism_manifest = ExtismManifest::new([Wasm::file(&wasm_path)])
        .with_timeout(CALL_TIMEOUT)
        .with_memory_max(MAX_MEMORY_PAGES);

    let functions: Vec<Function> = manifest
        .permissions
        .host_functions
        .iter()
        .map(|name| make_forwarding_function(name.clone()))
        .collect();

    Plugin::new(extism_manifest, functions, false)
}

/// Builds a single host function that forwards every call to the main
/// process as a `host.invoke` request and blocks until the correlated
/// response arrives (architecture-notes.md 4.3/4.5 steps 6-7). The single
/// `PTR` in/out signature matches extism's own byte-buffer convention used
/// by every PDK-generated host function import, regardless of the Rust type
/// on the plugin side (`String`, or a `#[encoding(Json)]` struct) — this
/// code never needs to know which.
fn make_forwarding_function(name: String) -> Function {
    Function::new(
        name.clone(),
        [PTR],
        [PTR],
        UserData::new(()),
        move |plugin: &mut CurrentPlugin,
              inputs: &[Val],
              outputs: &mut [Val],
              _user_data: UserData<()>| {
            let input_bytes: Vec<u8> = plugin.memory_get_val(&inputs[0])?;
            let args = bytes_to_json(&input_bytes);
            let result = invoke_host_sync(&name, args)?;
            let output_bytes = json_to_bytes(&result);
            let handle = plugin.memory_new(output_bytes)?;
            outputs[0] = plugin.memory_to_val(handle);
            Ok(())
        },
    )
}

/// Sends `{"method":"host.invoke",...}` to the main process over stdout and
/// reads its single reply from stdin. Never decides anything about the
/// call itself — it only relays the main process's `result`/`error` back as
/// an `Ok`/`Err` for extism to surface to the Wasm caller.
fn invoke_host_sync(fn_name: &str, args: Value) -> Result<Value, extism::Error> {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    let request = json!({ "method": "host.invoke", "params": { "fn": fn_name, "args": args }, "id": id });
    write_line(&request)
        .map_err(|err| extism::Error::msg(format!("failed to write host.invoke request: {err}")))?;

    let line = read_line()
        .ok_or_else(|| extism::Error::msg("stdin closed while waiting for a host.invoke response"))?;
    let response: Value = serde_json::from_str(&line)
        .map_err(|err| extism::Error::msg(format!("malformed host.invoke response: {err}")))?;

    if let Some(error) = response.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("host.invoke request was rejected");
        return Err(extism::Error::msg(message.to_string()));
    }
    Ok(response.get("result").cloned().unwrap_or(Value::Null))
}

fn run_ipc_loop(mut plugin: Plugin) {
    loop {
        let line = match read_line() {
            Some(line) => line,
            None => break,
        };
        if line.trim().is_empty() {
            continue;
        }

        let response = handle_line(&mut plugin, &line);
        if let Err(err) = write_line(&response) {
            eprintln!("plugin-host: stdout write error: {err}");
            break;
        }
    }

    eprintln!("plugin-host: stdin closed, shutting down");
}

fn handle_line(plugin: &mut Plugin, line: &str) -> Value {
    let request: RpcRequest = match serde_json::from_str(line) {
        Ok(request) => request,
        Err(err) => {
            eprintln!("plugin-host: malformed JSON-RPC line: {err}");
            return rpc_error(Value::Null, -32700, "parse error");
        }
    };

    match request.method.as_str() {
        "plugin.call" => handle_plugin_call(plugin, request),
        other => rpc_error(request.id, -32601, &format!("unknown method: {other}")),
    }
}

fn handle_plugin_call(plugin: &mut Plugin, request: RpcRequest) -> Value {
    let fn_name = match request.params.get("fn").and_then(Value::as_str) {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => return rpc_error(request.id, -32602, "plugin.call requires a non-empty 'fn'"),
    };
    let args = request.params.get("args").cloned().unwrap_or(Value::Null);
    let input_bytes = plugin_call_input_bytes(&args);

    match plugin.call::<Vec<u8>, Vec<u8>>(&fn_name, input_bytes) {
        Ok(output_bytes) => json!({ "result": bytes_to_json(&output_bytes), "id": request.id }),
        Err(err) => rpc_error(request.id, -32000, &err.to_string()),
    }
}

/// `params.args` is a JSON array of positional arguments (architecture-notes.md
/// 4.3's `plugin.call` example), but every extism-exported plugin function
/// takes exactly one input buffer — there is no multi-argument Wasm ABI
/// here. Only the first element is used; a caller that needs more than one
/// logical value bundles them into that single element (an object/array)
/// itself.
fn plugin_call_input_bytes(args: &Value) -> Vec<u8> {
    match args {
        Value::Array(items) => items.first().map(json_to_bytes).unwrap_or_default(),
        Value::Null => Vec::new(),
        other => json_to_bytes(other),
    }
}

/// Opaque JSON <-> extism-byte-buffer bridge shared by both directions of
/// the host-function forward and the top-level `plugin.call` dispatch: a
/// JSON string is passed as its raw UTF-8 bytes (matching extism's own
/// `String: ToBytes/FromBytes` convention, used by PDK functions typed as
/// plain `String`); anything else is JSON-encoded (matching PDK functions
/// using `#[encoding(Json)]` struct types). plugin-host never needs to know
/// which convention a given plugin function actually uses — both produce a
/// valid byte buffer, and both round-trip back through `bytes_to_json`.
fn json_to_bytes(value: &Value) -> Vec<u8> {
    match value {
        Value::String(s) => s.clone().into_bytes(),
        other => serde_json::to_vec(other).unwrap_or_default(),
    }
}

fn bytes_to_json(bytes: &[u8]) -> Value {
    if let Ok(value) = serde_json::from_slice::<Value>(bytes) {
        return value;
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => Value::String(s.to_string()),
        Err(_) => Value::Null,
    }
}

fn read_line() -> Option<String> {
    let mut buf = String::new();
    match io::stdin().lock().read_line(&mut buf) {
        Ok(0) => None,
        Ok(_) => Some(buf.trim_end_matches(['\n', '\r']).to_string()),
        Err(err) => {
            eprintln!("plugin-host: stdin read error: {err}");
            None
        }
    }
}

fn write_line(value: &Value) -> io::Result<()> {
    let encoded = serde_json::to_string(value)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{encoded}")?;
    stdout.flush()
}

fn rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({
        "error": { "code": code, "message": message },
        "id": id,
    })
}
