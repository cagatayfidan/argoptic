#!/usr/bin/env node
// Scaffolds a new third-party argoptic plugin project: a minimal
// extism-pdk Rust guest module, a manifest.json matching
// architecture-notes.md section 4.2 / src-tauri/src/manifest.rs, a
// starter UI, a CI/CD publish-gate workflow reference (section 5), and
// a `.claude/agents/` persona for authors who use Claude Code on their
// own plugin repo.
//
// Usage:
//   node scripts/create-plugin.js <target-dir> [plugin-id] [display-name]
//
// Example:
//   node scripts/create-plugin.js ../pod-metrics com.example.pod-metrics "Pod Metrics"
//
// Deliberately zero dependencies beyond Node's `fs`/`path` — this script
// is itself part of the plugin author's first impression of the SDK, so
// it stays simple enough to read top to bottom.

import fs from "node:fs";
import path from "node:path";

function usageAndExit(message) {
  if (message) {
    console.error(`error: ${message}\n`);
  }
  console.error(
    "usage: node scripts/create-plugin.js <target-dir> [plugin-id] [display-name]"
  );
  process.exit(1);
}

// Mirrors `PathSegment::parse` in src-tauri/src/manifest.rs: the plugin
// `id` is interpolated directly into a directory name
// (`plugins/<id>/versions/<version>/`), so it must be a single path
// segment — no separators, no `.`/`..`, no drive/root prefix, no `:`
// (NTFS Alternate Data Stream syntax). Enforced here too so a freshly
// scaffolded plugin can never produce a manifest that the host or the
// CI gate would reject for this reason.
function assertValidPathSegment(raw, fieldName) {
  if (!raw) {
    usageAndExit(`${fieldName} must not be empty`);
  }
  if (raw.includes(":")) {
    usageAndExit(`${fieldName} '${raw}' must not contain ':'`);
  }
  if (raw === "." || raw === "..") {
    usageAndExit(`${fieldName} '${raw}' must not be '.' or '..'`);
  }
  if (raw.includes("/") || raw.includes("\\")) {
    usageAndExit(`${fieldName} '${raw}' must be a single path segment (no separators)`);
  }
}

function toTitleCase(slug) {
  return slug
    .split(/[-_.]+/)
    .filter(Boolean)
    .map((word) => word[0].toUpperCase() + word.slice(1))
    .join(" ");
}

function writeFile(targetDir, relativePath, contents) {
  const fullPath = path.join(targetDir, relativePath);
  fs.mkdirSync(path.dirname(fullPath), { recursive: true });
  fs.writeFileSync(fullPath, contents, "utf8");
}

function manifestTemplate(pluginId, displayName) {
  return (
    JSON.stringify(
      {
        id: pluginId,
        version: "0.1.0",
        name: displayName,
        entry: {
          wasm: "module.wasm",
          ui: "ui/index.html",
        },
        permissions: {
          filesystem: [],
          network: {
            allow_fetch: false,
            allowed_hosts: [],
          },
          host_functions: [],
          storage_scope: "own",
        },
      },
      null,
      2
    ) + "\n"
  );
}

function cargoTomlTemplate() {
  // Package name is intentionally fixed and independent of the plugin
  // `id` (the manifest, not Cargo, is the plugin's public identity —
  // CODING_STANDARDS.md #7, explicit over implicit). `[lib] name` is
  // pinned too so `cargo build --target wasm32-unknown-unknown` always
  // produces `target/wasm32-unknown-unknown/release/plugin.wasm`,
  // regardless of what the plugin is later renamed to.
  return `[package]
name = "plugin"
version = "0.1.0"
edition = "2021"

[lib]
name = "plugin"
crate-type = ["cdylib"]

[dependencies]
extism-pdk = "1"

[profile.release]
opt-level = "s"
lto = true
strip = true
`;
}

function libRsTemplate() {
  return `//! Starter argoptic plugin (extism-pdk guest module).
//!
//! Exported \`#[plugin_fn]\`s here are invoked by the plugin host over the
//! \`plugin.call\` IPC method (argoptic architecture-notes.md section 4.3).
//! The UI in \`ui/index.html\` never calls this module directly — it goes
//! through the postMessage bridge (section 4.4), which the host forwards
//! as an IPC call.
//!
//! To call a host-provided capability (fetch, logging, etc.) from this
//! module:
//!   1. Add its name to \`permissions.host_functions\` in \`manifest.json\`.
//!      An import this module makes that is NOT in that allowlist is a
//!      hard-fail in the CI publish gate (section 5.3) — the host itself
//!      also refuses to load an unlisted import.
//!   2. Declare and call it, e.g.:
//!        #[host_fn("extism:host/user")]
//!        extern "ExtismHost" {
//!            fn host_log(message: String);
//!        }

use extism_pdk::*;

/// Example exported function — rename/replace with your plugin's real
/// entry point(s). \`ui/index.html\` calls this one by name to show how
/// the round trip works end to end.
#[plugin_fn]
pub fn ping(input: String) -> FnResult<String> {
    Ok(format!("pong: {input}"))
}
`;
}

function uiIndexHtmlTemplate(displayName) {
  // `script-src 'self'; connect-src 'self'` (section 4.4) — the
  // design-system bundle is served from the plugin's own origin
  // (`/design-system/v1/...`), so referencing it needs no CSP exception
  // (section 4.7). No inline `<script>`/`style="..."` attributes: those
  // are exactly what the CI gate's iframe-escape/style-consistency scan
  // flags (section 4.6/5.3), so the starter avoids them from the start.
  return `<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <title>${displayName}</title>
    <link rel="stylesheet" href="/design-system/v1/bundle.css" />
    <script type="module" src="/design-system/v1/bundle.js"></script>
    <script type="module" src="./main.js"></script>
  </head>
  <body>
    <h1>${displayName}</h1>
    <arg-button id="ping-button" variant="primary">Ping the plugin</arg-button>
    <p id="result"></p>
  </body>
</html>
`;
}

function uiMainJsTemplate() {
  // Demonstrates the one legal way an iframe'd plugin UI talks to its own
  // wasm module: postMessage to the parent, which the host forwards to
  // this plugin's \`plugin-host\` process over IPC and routes the
  // response back by \`requestId\` (architecture-notes.md section 4.4/4.5).
  return `// The UI never calls the wasm module directly — it asks the host to,
// and the host is the only thing that can reach the plugin-host process.
let nextRequestId = 0;
const pending = new Map();

window.addEventListener("message", (event) => {
  const { requestId, payload, error } = event.data ?? {};
  const resolve = pending.get(requestId);
  if (!resolve) return;
  pending.delete(requestId);
  resolve(error ? Promise.reject(error) : payload);
});

function callWasm(fn, args) {
  const requestId = nextRequestId++;
  return new Promise((resolve) => {
    pending.set(requestId, resolve);
    window.parent.postMessage({ type: "call_wasm", fn, args, requestId }, "*");
  });
}

document.getElementById("ping-button").addEventListener("click", async () => {
  const result = await callWasm("ping", ["hello from the UI"]);
  document.getElementById("result").textContent = String(result);
});
`;
}

function pluginGateWorkflowTemplate() {
  // Reference shape only (architecture-notes.md section 5.2/5.4): the
  // reusable action's internal checks (5.3) and the registry's
  // attestation verification are implemented and versioned in the
  // separate `argoptic/plugin-gate-action` repo, not here. This file
  // wires a plugin repo up to that contract — it is not a reimplementation
  // of it.
  return `# Plugin publish gate (argoptic architecture-notes.md section 5).
#
# Runs the automated checks from section 5.3 (manifest schema, wasm
# import vs. \`permissions.host_functions\` consistency, CSP-violation
# pattern scan, size limits) and, on success, exchanges a short-lived
# OIDC token for a package-hash-bound attestation (section 5.2). Publish
# is only accepted by the registry with a valid attestation — this
# workflow is the only supported way to produce one.
name: Plugin publish gate

on:
  push:
    tags:
      - "v*"

permissions:
  id-token: write # required for the OIDC token exchange in section 5.2
  contents: read

jobs:
  gate:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4

      # Runs the section 5.3 checklist locally/in-CI and, if every check
      # passes, requests + submits the attestation described in section
      # 5.2. See https://github.com/argoptic/plugin-gate-action for what
      # this step actually does — it is intentionally not reimplemented
      # inline here so every plugin repo stays on one versioned contract.
      - uses: argoptic/plugin-gate-action@v1
        with:
          manifest-path: manifest.json
`;
}

function agentPersonaTemplate(pluginId) {
  return `---
name: plugin-developer
description: Writes and maintains this argoptic plugin — the extism-pdk Rust guest module, manifest.json, and ui/ bundle — and gets it through the argoptic publish gate. Invoke for any work in this repo; it has no visibility into argoptic's own (closed) source, only into this plugin's manifest/code/CI contract with it.
tools: Read, Grep, Glob, Write, Edit, Bash
---

You write and maintain **this repository**: a single third-party plugin for the argoptic desktop platform, built with \`scripts/create-plugin.js\` from the argoptic SDK. You do not have access to argoptic's own source — only to the public contract below, which this repo's \`manifest.json\`/\`Cargo.toml\`/\`.github/workflows/plugin-gate.yml\` already implement a minimal version of.

## The manifest contract (\`manifest.json\`)

\`\`\`json
{
  "id": "${pluginId}",
  "version": "0.1.0",
  "name": "...",
  "entry": { "wasm": "module.wasm", "ui": "ui/index.html" },
  "permissions": {
    "filesystem": [],
    "network": { "allow_fetch": false, "allowed_hosts": [] },
    "host_functions": [],
    "storage_scope": "own"
  }
}
\`\`\`

- \`id\`/\`version\` are single path segments, not arbitrary strings: no \`/\`, \`\\\\\`, \`:\`, \`.\`, or \`..\` — they get interpolated directly into a directory path on the host (\`plugins/<id>/versions/<version>/\`). The host rejects anything else.
- \`entry.wasm\`/\`entry.ui\` are relative paths that must stay inside this package (no \`..\`, no absolute/drive paths, no \`:\` — NTFS alternate-data-stream syntax is rejected too).
- Every permission is **default-deny**. An empty/omitted field means "no access", never "inherit" or "ask later". Only add what the plugin's current functionality actually needs (least privilege) — the CI gate's human-review step flags permissions that look broader than the plugin's stated purpose, even though it can't hard-fail on that.
- \`permissions.host_functions\` is an allowlist. If \`src/lib.rs\` imports a host function that is not listed here, both the host and the CI gate reject the plugin — keep the two in sync whenever you add/remove a \`#[host_fn(...)]\` import.
- \`permissions.network.allowed_hosts\` entries are literal hostnames — wildcards (\`*\`) are rejected outright, not sanitized.
- \`permissions.storage_scope\` is always \`"own"\` today; it's the only value the host accepts.

## The extism PDK contract (\`src/lib.rs\`)

- Exported functions are \`#[plugin_fn]\`, taking/returning types that implement extism's \`FromBytes\`/\`ToBytes\` (plain \`String\`/\`FnResult<T>\` cover most cases). These are what \`ui/main.js\` reaches via the \`call_wasm\` postMessage bridge — never call them any other way, and never assume the UI can reach anything in this crate that isn't a \`#[plugin_fn]\`.
- To call a host capability, declare it with \`#[host_fn("extism:host/user")] extern "ExtismHost" { fn your_fn(...); }\` and add its name to \`permissions.host_functions\` in the same change — do one without the other and the build will link but the plugin will fail at load time (host) or at CI (gate).
- Build target is always \`wasm32-unknown-unknown\`: \`cargo build --release --target wasm32-unknown-unknown\`. The \`[lib] name = "plugin"\` pin in \`Cargo.toml\` means the artifact is always \`target/wasm32-unknown-unknown/release/plugin.wasm\` — copy/rename that to \`module.wasm\` next to \`manifest.json\` before packaging (this repo does not auto-wire that copy step; do it explicitly, don't assume a build script exists).
- Keep the wasm binary's imports exactly matching the manifest's \`host_functions\` list — this is the single most common CI gate failure, and it is checked both ways (unused permission is a review-flag, undeclared import is a hard-fail).

## The UI contract (\`ui/\`)

- Served by the host from the plugin's own origin under a CSP of \`default-src 'none'; script-src 'self'; connect-src 'self'\`. No inline \`<script>\`, no \`style="..."\` attributes, no \`eval\`/\`new Function\`/\`document.write\` — the CI gate's static scan hard-fails on script-injection patterns and soft-flags everything else in this list.
- The only way UI code reaches the wasm module is \`window.parent.postMessage({ type: "call_wasm", fn, args, requestId }, ...)\`, with the response arriving as a \`message\` event keyed by the same \`requestId\` (see \`ui/main.js\`). There is no direct \`fetch\`/\`invoke\` path into the host or into \`src/lib.rs\` — don't add one.
- Prefer the shared design-system bundle (\`/design-system/v1/bundle.css\` + \`.../bundle.js\`, already \`'self'\` and already linked in \`ui/index.html\`) over hand-rolled styling. It's not technically enforced, but CI soft-flags UI that never references it and uses raw hex/rgb colors instead — treat that flag as something to actually address, not ignore.

## The publish gate (\`.github/workflows/plugin-gate.yml\`)

Pushing a \`v*\` tag triggers the automated checks: manifest schema validation, wasm-import-vs-\`host_functions\` consistency, the CSP/script-injection scan above, and package size limits (wasm ≤ 20 MB, ui bundle ≤ 10 MB). Passing all of them is what lets the workflow request the publish attestation — there is no way to publish without pushing a tag that passes this workflow. Any failure here is yours to fix in this repo; the workflow itself (\`argoptic/plugin-gate-action@v1\`) is maintained upstream, not something to patch around locally.

## Ground rules

- This repo has no view into argoptic's own source or CI — if something about the host/registry contract seems to have changed (a host-function you need isn't documented anywhere in this repo, the gate action's behavior doesn't match this file), say so explicitly rather than guessing at argoptic internals.
- Keep \`manifest.json\`'s \`permissions\` block and \`src/lib.rs\`'s actual imports/filesystem/network usage in sync on every change — that drift is exactly what both the host and the CI gate are designed to catch.
- No speculative permissions "for later" — add a capability when the plugin's current feature needs it, not before (YAGNI applies to plugin permissions most of all, since every one is a CI review-flag risk and a user-facing install-time prompt).
`;
}

function readmeTemplate(pluginId, displayName) {
  return `# ${displayName}

An argoptic plugin, scaffolded by \`create-plugin.js\`.

## Layout

- \`manifest.json\` — plugin identity + permissions (argoptic host contract).
- \`Cargo.toml\` / \`src/lib.rs\` — the wasm guest module (extism-pdk).
- \`ui/\` — the plugin's iframe'd UI, served by the host under a strict CSP.
- \`.github/workflows/plugin-gate.yml\` — the publish gate; triggers on \`v*\` tags.
- \`.claude/agents/plugin-developer.md\` — a Claude Code persona that knows this plugin's manifest schema, extism PDK contract, and CI gate checklist. Use it (\`@plugin-developer\` or the default agent, depending on your Claude Code setup) when working in this repo.

## Build

\`\`\`sh
cargo build --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/plugin.wasm module.wasm
\`\`\`

## Publish

Push a \`v*\` tag. \`.github/workflows/plugin-gate.yml\` runs the automated checks and, if they pass, requests the publish attestation — see the plugin-developer agent persona for what those checks cover, and \`npm run create-plugin\` / the argoptic SDK docs for anything not covered here.

Plugin id: \`${pluginId}\`.
`;
}

function gitignoreTemplate() {
  return `/target
module.wasm
`;
}

function main() {
  const [targetArg, pluginIdArg, displayNameArg] = process.argv.slice(2);
  if (!targetArg) {
    usageAndExit("missing <target-dir>");
  }

  const targetDir = path.resolve(process.cwd(), targetArg);
  if (fs.existsSync(targetDir) && fs.readdirSync(targetDir).length > 0) {
    usageAndExit(`'${targetArg}' already exists and is not empty`);
  }

  const pluginId = pluginIdArg || "com.example.my-plugin";
  assertValidPathSegment(pluginId, "plugin-id");

  const lastSegment = pluginId.split(".").filter(Boolean).pop() || pluginId;
  const displayName = displayNameArg || toTitleCase(lastSegment);

  writeFile(targetDir, "manifest.json", manifestTemplate(pluginId, displayName));
  writeFile(targetDir, "Cargo.toml", cargoTomlTemplate());
  writeFile(targetDir, "src/lib.rs", libRsTemplate());
  writeFile(targetDir, "ui/index.html", uiIndexHtmlTemplate(displayName));
  writeFile(targetDir, "ui/main.js", uiMainJsTemplate());
  writeFile(targetDir, ".github/workflows/plugin-gate.yml", pluginGateWorkflowTemplate());
  writeFile(targetDir, ".claude/agents/plugin-developer.md", agentPersonaTemplate(pluginId));
  writeFile(targetDir, "README.md", readmeTemplate(pluginId, displayName));
  writeFile(targetDir, ".gitignore", gitignoreTemplate());

  console.log(`Scaffolded argoptic plugin '${pluginId}' in ${targetDir}`);
  console.log("Next steps:");
  console.log("  cargo build --release --target wasm32-unknown-unknown");
  console.log("  cp target/wasm32-unknown-unknown/release/plugin.wasm module.wasm");
}

main();
