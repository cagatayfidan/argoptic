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
  // Mirror the host's own check (src/hooks/usePluginBridge.ts): only trust
  // messages that actually came from our parent frame, not any other
  // window that might get a reference to this iframe.
  if (event.source !== window.parent) return;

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
  // STATUS: NOT YET LIVE. architecture-notes.md section 5.4 lists the
  // reusable `argoptic/plugin-gate-action` as a scope note, not something
  // implemented today. Verified against GitHub directly: as of this
  // writing the `argoptic` org/user namespace is UNREGISTERED (404 on
  // both `orgs/argoptic` and `users/argoptic`), so `argoptic/plugin-gate-action`
  // cannot exist yet either. Shipping a live `uses: argoptic/plugin-gate-action@v1`
  // + `permissions: id-token: write` into every scaffolded plugin's CI
  // would be namesquattable: anyone could register that namespace today
  // and publish a malicious `@v1` that steals the OIDC token this job
  // would request, or runs arbitrary code with this repo's `GITHUB_TOKEN`.
  // So the action step and its permission are commented out below, not
  // wired up live. Do not uncomment them until the real argoptic org has
  // published `plugin-gate-action` AND you have pinned it to a specific,
  // reviewed commit SHA (not a mutable tag like `@v1`).
  return `# Plugin publish gate (argoptic architecture-notes.md section 5) — PLACEHOLDER, NOT YET LIVE.
#
# architecture-notes.md section 5 DESIGNS an automated gate: manifest
# schema validation, wasm-import vs. \`permissions.host_functions\`
# consistency, a CSP-violation pattern scan, size limits (section 5.3),
# and on success a package-hash-bound OIDC attestation (section 5.2).
# None of that is implemented or enforced yet.
#
# The reusable action this would call, \`argoptic/plugin-gate-action\`,
# does not exist. Verified directly against GitHub: the \`argoptic\`
# org/user namespace is currently UNREGISTERED. That means the \`uses:\`
# reference below is commented out on purpose — until the real argoptic
# org claims that namespace and publishes the action, pointing CI at it
# (especially with \`permissions: id-token: write\`) would let anyone who
# registers \`github.com/argoptic\` first steal this job's OIDC token or
# run arbitrary code with this repo's GITHUB_TOKEN.
#
# TODO(plugin author): this action does not exist yet — DO NOT uncomment
# the step below (or add \`id-token: write\` to \`permissions:\`) until
# argoptic/plugin-gate-action is real and you have pinned it to a
# specific, reviewed commit SHA. Until then, publish review for this
# plugin is a MANUAL step — see README.md and
# .claude/agents/plugin-developer.md for the current (human) process.
name: Plugin publish gate (placeholder — not yet live)

on:
  push:
    tags:
      - "v*"

jobs:
  gate:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4

      - name: Publish gate is not implemented yet
        run: |
          echo "::warning::argoptic/plugin-gate-action does not exist yet (argoptic GitHub namespace is unregistered as of this scaffold's authoring)."
          echo "::warning::This workflow is a placeholder and does not run the section 5.3 checks. Publish review is currently manual."

      # --- Not yet live. Do not uncomment until plugin-gate-action is real ---
      # Add this to the workflow-level \`permissions:\` block above (there is
      # none today, on purpose, since nothing below needs it yet):
      #   permissions:
      #     id-token: write # only meaningful once the action below is real
      #     contents: read
      #
      # - uses: argoptic/plugin-gate-action@<pin-to-a-reviewed-commit-sha>
      #   with:
      #     manifest-path: manifest.json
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

## The publish gate (\`.github/workflows/plugin-gate.yml\`) — DESIGNED, NOT YET LIVE

argoptic's architecture notes (section 5) *design* an automated publish gate that would run on a \`v*\` tag push: manifest schema validation, wasm-import-vs-\`host_functions\` consistency, the CSP/script-injection scan above, package size limits (wasm ≤ 20 MB, ui bundle ≤ 10 MB), and — if all of that passes — an OIDC-backed, package-hash-bound attestation the registry would require before accepting a publish.

**None of that is implemented or enforced today.** The reusable action it depends on, \`argoptic/plugin-gate-action\`, does not exist yet — the \`argoptic\` GitHub namespace itself is currently unregistered. Because of that, the generated \`.github/workflows/plugin-gate.yml\` ships with the actual gate step commented out (see the \`TODO\` in that file) instead of a live \`uses: argoptic/plugin-gate-action@v1\` — pointing CI at an action that doesn't exist yet, especially with \`permissions: id-token: write\`, would let anyone who registers that namespace first steal this job's OIDC token or run arbitrary code with this repo's \`GITHUB_TOKEN\`. Do not uncomment that step until the real argoptic org has published the action and you've pinned it to a reviewed commit SHA, not a mutable tag.

Until that gate actually ships, treat publish review for this plugin as a **manual** step: run the section 5.3 checklist above yourself before anyone installs this plugin, and don't describe this workflow to anyone — including future-you — as an enforced security boundary. It isn't one yet.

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
- \`.github/workflows/plugin-gate.yml\` — publish gate, **designed but not yet live** (see the \`TODO\` inside it); triggers on \`v*\` tags but its actual check/attestation step is commented out until \`argoptic/plugin-gate-action\` exists.
- \`.claude/agents/plugin-developer.md\` — a Claude Code persona that knows this plugin's manifest schema, extism PDK contract, and CI gate checklist. Use it (\`@plugin-developer\` or the default agent, depending on your Claude Code setup) when working in this repo.

## Build

\`\`\`sh
cargo build --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/plugin.wasm module.wasm
\`\`\`

## Publish — gate designed, not yet live

\`.github/workflows/plugin-gate.yml\` documents the automated checks argoptic's publish gate is *designed* to run (architecture-notes.md section 5), but the reusable action it depends on (\`argoptic/plugin-gate-action\`) doesn't exist yet, so that step ships commented out rather than live. Do not uncomment it until that action is published by the real \`argoptic\` org and pinned to a reviewed commit SHA — see the comments in the workflow file for why. Until then, publish review for this plugin is a manual step; see the plugin-developer agent persona for the checklist to run yourself.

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
