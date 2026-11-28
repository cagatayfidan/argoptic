//! Acceptance test for issue #29: proves `plugin-host` actually runs a real
//! extism Wasm module end to end, including the host-function forward over
//! the newline-delimited JSON-RPC protocol (architecture-notes.md 4.3).
//!
//! This test plays the main process's side of the protocol by hand (plain
//! stdin/stdout, no `plugin_lifecycle` involved) — it is deliberately
//! decoupled from that module so a bug in one side can't mask a bug in the
//! other. The fixture plugin (`tests/fixtures/host-function-plugin/`, see
//! `NOTICE.md` there) exports `count_vowels(input: String) -> Output` and
//! calls an imported host function `hello_world` while doing so, so a single
//! `plugin.call` genuinely exercises Wasm instantiation, execution, and the
//! `host.invoke` round-trip.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde_json::{json, Value};

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/host-function-plugin")
}

/// Runs the whole round trip on a background thread and fails the test
/// (rather than hanging the test binary forever) if `plugin-host` doesn't
/// respond within a generous bound — a protocol regression here should
/// surface as a normal test failure, not a stuck CI job.
#[test]
fn plugin_call_round_trips_through_a_real_host_function() {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(run_round_trip());
    });

    match rx.recv_timeout(Duration::from_secs(15)) {
        Ok(Ok(())) => {}
        Ok(Err(message)) => panic!("{message}"),
        Err(_) => panic!("plugin-host did not complete the round trip within 15s (likely hung)"),
    }
}

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn run_round_trip() -> Result<(), String> {
    let child = Command::new(env!("CARGO_BIN_EXE_plugin-host"))
        .arg("--plugin-dir")
        .arg(fixture_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|err| format!("failed to spawn plugin-host: {err}"))?;
    let mut child = KillOnDrop(child);

    let mut stdin = child
        .0
        .stdin
        .take()
        .ok_or("plugin-host's stdin was not piped")?;
    let mut stdout = BufReader::new(
        child
            .0
            .stdout
            .take()
            .ok_or("plugin-host's stdout was not piped")?,
    );

    let request = json!({
        "method": "plugin.call",
        "params": { "fn": "count_vowels", "args": ["hello world"] },
        "id": 1
    });
    writeln!(stdin, "{request}").map_err(|err| format!("failed to write plugin.call: {err}"))?;

    let mut invoke_line = String::new();
    stdout
        .read_line(&mut invoke_line)
        .map_err(|err| format!("failed to read host.invoke line: {err}"))?;
    let invoke: Value = serde_json::from_str(invoke_line.trim())
        .map_err(|err| format!("malformed host.invoke line '{invoke_line}': {err}"))?;

    if invoke.get("method").and_then(Value::as_str) != Some("host.invoke") {
        return Err(format!("expected a host.invoke forward, got: {invoke}"));
    }
    if invoke["params"]["fn"].as_str() != Some("hello_world") {
        return Err(format!(
            "expected the forwarded function to be 'hello_world', got: {invoke}"
        ));
    }
    let count = invoke["params"]["args"]["count"]
        .as_i64()
        .ok_or_else(|| format!("expected a numeric 'count' arg, got: {invoke}"))?;
    if count != 3 {
        // "hello world" has 3 vowels: e, o, o.
        return Err(format!("expected 3 vowels in 'hello world', got {count}"));
    }
    let invoke_id = invoke["id"].clone();

    // Plays the main process's side of the permission-checked host function:
    // multiplies by 10, exactly like `examples/host_function_host.rs`'s
    // reference `hello_world` implementation (see NOTICE.md).
    let host_response = json!({ "result": { "count": count * 10 }, "id": invoke_id });
    writeln!(stdin, "{host_response}")
        .map_err(|err| format!("failed to write host.invoke response: {err}"))?;

    let mut final_line = String::new();
    stdout
        .read_line(&mut final_line)
        .map_err(|err| format!("failed to read plugin.call response: {err}"))?;
    let response: Value = serde_json::from_str(final_line.trim())
        .map_err(|err| format!("malformed plugin.call response '{final_line}': {err}"))?;

    if response["id"] != json!(1) {
        return Err(format!("unexpected response id, got: {response}"));
    }
    let final_count = response["result"]["count"]
        .as_i64()
        .ok_or_else(|| format!("expected a numeric 'count' in the result, got: {response}"))?;
    if final_count != 30 {
        return Err(format!("expected a final count of 30, got {final_count}"));
    }

    Ok(())
}
