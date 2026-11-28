# Architectural Blockers & Red Flags Log

Append-only. Her mimari blokaj veya security red flag'i (architect, security, ya da orchestrator tarafından tespit edilen) buraya eklenir — üzerine yazılmaz, sadece eklenir ve çözülünce RESOLVED olarak güncellenir.

Format:
```
## YYYY-MM-DD — <kısa başlık>
- **Issue/PR:** #N
- **Tespit eden:** <agent>
- **Durum:** OPEN | RESOLVED
- **Açıklama:** ...
- **Çözüm (RESOLVED ise):** ...
```

---

## 2026-11-28 — Shared working directory causes cross-branch contamination between parallel agents

- **Issue/PR:** #5 (issue-5-embed-axum-server) — but this is an infra/process blocker, not specific to #5's code.
- **Tespit eden:** rust-backend-engineer (dispatched for #5)
- **Durum:** RESOLVED
- **Açıklama:** Dispatched to implement #5 on `issue-5-embed-axum-server`. Checked out that branch cleanly (clean working tree, matched `master`). Began editing `src-tauri/Cargo.toml` to add `axum`/`tokio`/`uuid`. On the very next tool call the working directory had: (1) switched branches out from under me to `issue-10-design-system-distribution-decision`, and (2) accumulated uncommitted changes that are clearly from other in-flight agent work — `package.json`/`package-lock.json`/`tsconfig.json`/`vite.config.ts` changes adding Tailwind + `@/` path alias (design-system-engineer, issue-9/10), an `extism = "1"` line appended to `Cargo.toml` and an untracked `src-tauri/src/bin/` directory (plugin-runtime-engineer, issue-7). A follow-up `git status` moments later showed yet more new uncommitted changes (`src/main.tsx`, `components.json`, `src/index.css`) appearing in real time. This means multiple subagents are operating against the **same single working directory** (not separate `git worktree` checkouts per branch), so one agent's `git checkout` silently carries another's uncommitted edits onto a different branch, and concurrent edits to the same tracked files (e.g. `Cargo.toml`) can interleave/clobber.
- Given this, any `git checkout`/`stash`/`commit` I run risks destroying or mis-attributing other agents' unfinished work, and I have no reliable way to isolate "my" diff from "their" diff once they're co-mingled in one working tree. I reverted my own `Cargo.toml` edit to leave the tree exactly as I found it (minus my change) and did not proceed with `lib.rs` edits, `cargo check`, commit, or PR for #5. No code for #5 has been written to disk; this is a clean stop, not a partial/broken state.
- **Önerilen çözüm (architect/orchestrator kararı gerekir):** Each concurrently-dispatched agent needs its own isolated checkout — e.g. `git worktree add <path> <branch>` per issue branch, with each agent's cwd pinned to its own worktree directory — instead of all agents sharing one working directory and calling `git checkout` against it. Alternatively, orchestrator could serialize branch-touching agents so only one has the shared directory checked out at a time, but that defeats the stated "dispatch independent subagents in parallel" model in `CLAUDE.md`.
- **Çözüm (RESOLVED ise):** Orchestrator kararı: branch'e dokunan her agent dispatch'i artık Agent tool'un `isolation: "worktree"` parametresiyle yapılacak (her agent kendi izole git worktree'sinde çalışır, paylaşılan dizine asla `git checkout` yapmaz). Bu kural `CLAUDE.md`'nin "Branching" bölümüne zorunlu olarak eklendi. (#9 ve #10 agent'ları bu olay sırasında kendi başlarına manuel worktree/explicit-commit ile sorunu doğru şekilde atlattı — ama bu artık orchestrator'ın garanti ettiği bir altyapı, agent'ın kendi inisiyatifine bırakılmıyor.)

## 2026-11-28 — Manifest validator leaves `id`/`version`/`permissions.filesystem` as unchecked path-trust inputs (PR #20)

- **Issue/PR:** #21 (review sub-issue of #6) / PR #20
- **Tespit eden:** security-reviewer
- **Durum:** OPEN
- **Açıklama:** `src-tauri/src/manifest.rs` gives `entry.wasm`/`entry.ui` (`SafeRelativePath`) and `permissions.network.allowed_hosts` (`AllowedHost`) dedicated validated types, but leaves two equally trust-bearing fields as raw, unchecked `String`/`Vec<String>`:
  1. `PluginManifest::id` and `PluginManifest::version` (manifest.rs ~149-150) are plain `String`. architecture-notes.md section 4.1 uses both directly as filesystem path segments (`~/.argoptic/plugins/<plugin-id>/versions/<version>/`, `plugin-data/<plugin-id>/`). A manifest with `"id": "../../other-plugin"` or `"version": "..\..\Windows\System32"` parses successfully today; once install/storage code joins these onto a base directory (the exact scheme 4.1 specifies), this is a direct path-traversal into another plugin's storage namespace or outside the plugin tree entirely — breaking the cross-plugin isolation guarantee in 4.6.
  2. `permissions.filesystem` (manifest.rs ~129-131) is `Vec<String>` with zero validation, unlike the `SafeRelativePath`/`AllowedHost` treatment given to other permission fields in the same file. A manifest can declare `"filesystem": ["/", "C:\\"]` or `["../../../Users"]` and it parses without error — nothing stops a plugin from declaring the entire disk as its "own" allowed scope, contradicting section 5.3's explicit requirement that filesystem permission paths reject wildcard/`..`.
  Both gaps contradict the file's own stated design principle ("every field that carries a trust/permission decision is its own type with a custom Deserialize impl that rejects the unsafe case at parse time") since `id`/`version`/`filesystem` clearly carry such a decision per architecture-notes.md 4.1/4.3/5.3, but got no such type.
- **Önerilen çözüm:** Give `id`/`version` a strict single-path-segment type (reject any path separator, not just `..` — these must never contain `/`/`\` at all, since they are a single directory name, not a relative path). Give `permissions.filesystem` entries the same `SafeRelativePath`-style traversal/absolute-path rejection already applied to `entry.wasm`/`entry.ui`. Add tests mirroring the existing `entry_path_rejects_parent_dir_traversal`/`entry_path_rejects_absolute_path` cases for all three fields.
- **Çözüm (RESOLVED ise):** —

## 2026-11-28 — PathSegment (id/version) accepts bare Windows drive-letter component, bypassing `PathBuf::push` safely (PR #20, round 2)

- **Issue/PR:** #23 (round-2 review sub-issue of #6) / PR #20
- **Tespit eden:** security-reviewer
- **Durum:** OPEN
- **Açıklama:** Round-2 fix in `src-tauri/src/manifest.rs` correctly addresses the `..`/absolute-path/separator cases from the previous entry above (`PathSegment` for `id`/`version` rejects `/`, `\`, empty, `.`, `..`; `permissions.filesystem` is now `Vec<SafeRelativePath>` with the same traversal/absolute rejection as `entry.wasm`/`entry.ui`). However, `PathSegment::parse` (manifest.rs, `impl PathSegment`) validates via hand-rolled `raw.contains('/') || raw.contains('\')` checks instead of `Path::components()` (which `SafeRelativePath` uses and which explicitly rejects `Component::Prefix(_)`). This means a bare Windows drive-letter value — `"id": "C:"` or `"version": "D:"` (single ASCII letter + `:`, no trailing separator) — parses successfully as a valid `PathSegment` today.
  Verified empirically (rustc repro on Windows host) that this is not cosmetic: `PathBuf::push`/`.join()` has a documented special case where pushing any component that carries a Windows drive prefix — even one that is not `Path::is_absolute()` — **discards the entire existing buffer** and replaces it:
  ```rust
  let mut p = PathBuf::from(r"C:\Users\PC\.argoptic\plugins");
  p.push("legit-id"); p.push("versions"); p.push("D:"); p.push("manifest.json");
  // p == "D:manifest.json"  -- NOT inside the plugins tree, drive-relative on D:.
  ```
  Same effect for a malicious `id` instead of `version`. This is the exact "id/version used as filesystem path segments" failure mode architecture-notes.md section 4.1 and the previous BLOCKERS entry warned about, achieved without any `..` at all — once install/activation code does the `.join()`/`.push()` chain 4.1 specifies, a plugin declaring `id`/`version` as a bare drive letter silently redirects its install/storage path onto another drive instead of erroring or traversing within the known tree. None of the 6 new tests in PR #20 catch this (`version_rejects_absolute_path` uses `"C:\Windows"`, which contains a literal `\` and is caught by the separator check, masking that the bare drive-letter form without a trailing separator is untested and unblocked).
- **Önerilen çözüm:** Reimplement `PathSegment::parse` using `Path::new(raw).components()` the same way `SafeRelativePath` does — require exactly one `Component::Normal` and reject anything else (`Prefix`, `RootDir`, `CurDir`, `ParentDir`), instead of hand-rolled separator-character checks. Add a test asserting a bare `"C:"` (no backslash) is rejected for both `id` and `version`.
- **Çözüm (RESOLVED ise):** —
