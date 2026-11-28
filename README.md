# Argoptic

Argoptic is a cross-platform desktop application platform built on Tauri v2 and React, designed from the ground up to support a third-party plugin ecosystem without giving plugins direct access to the host app's process, filesystem, or UI.

## Why

Desktop apps that want to be extensible usually pick one of two bad defaults: trust plugin code to run in-process (one bad plugin can crash or compromise the whole app), or skip extensibility altogether. Argoptic is an attempt to build the host app with a real sandboxing boundary from day one — plugins run as WebAssembly modules in their own OS process, separate from the main application, and every capability a plugin wants (network access, host functions, etc.) is explicit and checked by the trusted main process rather than assumed.

This is an early-stage project. Large parts of the sandboxing architecture are designed and partially implemented; see "Current status" below for what actually works today versus what's still planned.

## Current status

What's merged and working on `master` today:

- **Tauri v2 + React shell** with an embedded [axum](https://github.com/tokio-rs/axum) HTTP server, started in Tauri's setup hook and bound to a per-launch random auth token (sent via a custom header, never embedded in a URL).
- **Plugin manifest schema and validator** — plugin `manifest.json` files are parsed and validated in the main process before anything runs.
- **Plugin lifecycle management** — the main process can spawn a `plugin-host` child process per plugin, and enforces the `host_fetch` permission check (`allowed_hosts`) itself, not inside the less-trusted child.
- **`plugin-host` binary** — a separate process that speaks newline-delimited JSON-RPC over stdio with the main process. The IPC framing and lifecycle/watchdog plumbing are in place.
- **Real Wasm execution.** `plugin-host` instantiates an actual [extism](https://extism.org/) `Plugin` from the manifest-declared `.wasm` module, with an epoch-based compute timeout and a memory cap read from the manifest. Every `host_functions` entry the manifest declares is wired up as a forwarding function that blocks on a host-invoke round-trip to the main process and relays back its decision — `plugin-host` itself still never makes a permission call. `plugin.call` requests now actually run the loaded plugin and return its real result, with the IPC watchdog budget ordered so in-budget host-function calls can't trip the outer watchdog.
- **shadcn/ui + Tailwind design system** for the main application shell (Base UI primitives, Tailwind v4).

What's explicitly **not** done yet, even though the scaffolding exists:

- Windows Job Object resource limits for `plugin-host` are deferred (not yet applied).
- The main window's CSP is currently unset; this is a known open item.

For the full design — manifest format, out-of-process isolation model, IPC protocol, iframe/CSP sandboxing for plugin UIs, and the plugin publish/attestation pipeline — see [`architecture-notes.md`](./architecture-notes.md). This README intentionally stays at the "what is this and how do I run it" level; the architecture doc is the source of truth for technical rationale.

## Getting started

Requirements: Node.js, Rust (stable), and the platform prerequisites for [Tauri v2](https://v2.tauri.app/start/prerequisites/).

```bash
npm install
npm run tauri dev
```

This installs JS dependencies and launches the app in development mode (Vite dev server + the Tauri/Rust shell, with hot reload on the frontend).

Other useful scripts:

```bash
npm run build      # type-check and build the frontend bundle
npm run tauri build # produce a release desktop binary/installer
```

### Building on Windows

Building the Rust side on Windows has a specific trap worth knowing about up front:

- **Don't run the Tauri/Rust build from Git Bash.** Git Bash ships its own `/usr/bin/link.exe`, which shadows the MSVC linker (`link.exe`) that `cargo`/`rustc` need on the `*-pc-windows-msvc` target. If Git Bash's `link.exe` wins on `PATH`, the Rust build fails or links against the wrong tool.
- You need the **Visual Studio Build Tools** (the "Desktop development with C++" workload) installed, and the MSVC environment set up via `vcvars64.bat` (or by launching from a "Developer PowerShell for VS" shortcut) before `cargo build`/`npm run tauri dev` can find `link.exe`, `cl.exe`, etc.
- **Run the build from PowerShell**, with `cargo` and the vcvars-configured MSVC toolchain on `PATH`, rather than from Bash. `npm install` and the frontend-only scripts are fine from either shell; it's specifically the Rust/Tauri compile step that's sensitive to this.

### Building on macOS / Linux

Neither platform has an equivalent "run from the right shell" trap — `cargo build`/`npm run tauri dev` work from any standard POSIX shell. You do need the native toolchain/webview dependencies Tauri itself requires, both already covered by the [Tauri v2 prerequisites](https://v2.tauri.app/start/prerequisites/) page linked above:

- **macOS:** Xcode Command Line Tools (`xcode-select --install`).
- **Linux:** the distro's WebKitGTK/libsoup/libayatana-appindicator development packages (exact package names vary by distro; see the prerequisites page).

Cross-platform status, including what's still Windows-only (e.g. the OS-level plugin-host resource limiter), is tracked in [`architecture-notes.md`](./architecture-notes.md) section 4.8.

## Contributing

See [`CONTRIBUTING.md`](./CONTRIBUTING.md) for the branch-per-issue workflow, issue labels, and how this project uses Claude Code agents during development.

## License

License: TBD — license terms are being finalized.
