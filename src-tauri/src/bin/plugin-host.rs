//! `plugin-host`: the out-of-process runtime that loads a single plugin's
//! extism Wasm module and speaks newline-delimited JSON-RPC 2.0 with the main
//! process over stdio (architecture-notes.md 4.3).
//!
//! Trust boundary: this binary is the "less trusted" side. It must never
//! decide whether a host-function call is permitted — that policy decision
//! lives in the main process. This skeleton (issue #7) only proves the IPC
//! framing; real Wasm instantiation and host-function forwarding land in #8.

use std::io::{self, BufRead, Write};

use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize)]
struct RpcRequest {
    method: String,
    #[serde(default)]
    #[allow(dead_code)]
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
        Some(dir) => dir,
        None => {
            eprintln!("plugin-host: missing required --plugin-dir argument");
            std::process::exit(1);
        }
    };

    eprintln!("plugin-host: started for plugin-dir={plugin_dir}");

    // Placeholder reference only, to prove `extism` is wired into this binary.
    // Issue #8 instantiates a real extism::Plugin from <plugin-dir>/module.wasm
    // here, with epoch_interruption and max_memory limits configured.
    let _plugin_slot: Option<extism::Plugin> = None;

    run_ipc_loop();
}

fn run_ipc_loop() {
    let stdin = io::stdin();
    let mut stdout = io::stdout();

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(err) => {
                eprintln!("plugin-host: stdin read error: {err}");
                break;
            }
        };

        if line.trim().is_empty() {
            continue;
        }

        let response = handle_line(&line);

        let encoded = match serde_json::to_string(&response) {
            Ok(encoded) => encoded,
            Err(err) => {
                eprintln!("plugin-host: failed to encode response: {err}");
                continue;
            }
        };

        if let Err(err) = writeln!(stdout, "{encoded}") {
            eprintln!("plugin-host: stdout write error: {err}");
            break;
        }
        if let Err(err) = stdout.flush() {
            eprintln!("plugin-host: stdout flush error: {err}");
            break;
        }
    }

    eprintln!("plugin-host: stdin closed, shutting down");
}

fn handle_line(line: &str) -> Value {
    let request: RpcRequest = match serde_json::from_str(line) {
        Ok(request) => request,
        Err(err) => {
            eprintln!("plugin-host: malformed JSON-RPC line: {err}");
            return rpc_error(Value::Null, -32700, "parse error");
        }
    };

    match request.method.as_str() {
        // Stub-level only: real dispatch into the extism Plugin is #8's scope.
        "plugin.call" => serde_json::json!({ "result": "stub", "id": request.id }),
        other => rpc_error(request.id, -32601, &format!("unknown method: {other}")),
    }
}

fn rpc_error(id: Value, code: i32, message: &str) -> Value {
    serde_json::json!({
        "error": { "code": code, "message": message },
        "id": id,
    })
}
