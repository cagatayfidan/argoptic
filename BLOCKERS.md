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
- **Durum:** RESOLVED
- **Açıklama:** `src-tauri/src/manifest.rs` gives `entry.wasm`/`entry.ui` (`SafeRelativePath`) and `permissions.network.allowed_hosts` (`AllowedHost`) dedicated validated types, but leaves two equally trust-bearing fields as raw, unchecked `String`/`Vec<String>`:
  1. `PluginManifest::id` and `PluginManifest::version` (manifest.rs ~149-150) are plain `String`. architecture-notes.md section 4.1 uses both directly as filesystem path segments (`~/.argoptic/plugins/<plugin-id>/versions/<version>/`, `plugin-data/<plugin-id>/`). A manifest with `"id": "../../other-plugin"` or `"version": "..\..\Windows\System32"` parses successfully today; once install/storage code joins these onto a base directory (the exact scheme 4.1 specifies), this is a direct path-traversal into another plugin's storage namespace or outside the plugin tree entirely — breaking the cross-plugin isolation guarantee in 4.6.
  2. `permissions.filesystem` (manifest.rs ~129-131) is `Vec<String>` with zero validation, unlike the `SafeRelativePath`/`AllowedHost` treatment given to other permission fields in the same file. A manifest can declare `"filesystem": ["/", "C:\\"]` or `["../../../Users"]` and it parses without error — nothing stops a plugin from declaring the entire disk as its "own" allowed scope, contradicting section 5.3's explicit requirement that filesystem permission paths reject wildcard/`..`.
  Both gaps contradict the file's own stated design principle ("every field that carries a trust/permission decision is its own type with a custom Deserialize impl that rejects the unsafe case at parse time") since `id`/`version`/`filesystem` clearly carry such a decision per architecture-notes.md 4.1/4.3/5.3, but got no such type.
- **Önerilen çözüm:** Give `id`/`version` a strict single-path-segment type (reject any path separator, not just `..` — these must never contain `/`/`\` at all, since they are a single directory name, not a relative path). Give `permissions.filesystem` entries the same `SafeRelativePath`-style traversal/absolute-path rejection already applied to `entry.wasm`/`entry.ui`. Add tests mirroring the existing `entry_path_rejects_parent_dir_traversal`/`entry_path_rejects_absolute_path` cases for all three fields.
- **Çözüm (RESOLVED ise):** PR #20, round 4 (manifest.rs) güncellendi: `id`/`version` artık `PathSegment` tipi (ayrı parser, sadece tek bir `Component::Normal`), `permissions.filesystem` artık `Vec<SafeRelativePath>` (aynı traversal/absolute-path reddi `entry.wasm`/`entry.ui` ile aynı). security-reviewer round-4'te `gh pr diff 20`'nin güncel halini okuyup doğruladı: her iki tip de `..`, mutlak path, drive-prefix ve NTFS ADS (`:`) senaryolarını reddediyor; 18 yeni test (3 round boyunca eklenen) bunu kapsıyor. Issue #23 round-4 yorumunda APPROVED olarak işaretlendi.

## 2026-11-28 — PathSegment (id/version) accepts bare Windows drive-letter component, bypassing `PathBuf::push` safely (PR #20, round 2)

- **Issue/PR:** #23 (round-2 review sub-issue of #6) / PR #20
- **Tespit eden:** security-reviewer
- **Durum:** RESOLVED
- **Açıklama:** Round-2 fix in `src-tauri/src/manifest.rs` correctly addresses the `..`/absolute-path/separator cases from the previous entry above (`PathSegment` for `id`/`version` rejects `/`, `\`, empty, `.`, `..`; `permissions.filesystem` is now `Vec<SafeRelativePath>` with the same traversal/absolute rejection as `entry.wasm`/`entry.ui`). However, `PathSegment::parse` (manifest.rs, `impl PathSegment`) validates via hand-rolled `raw.contains('/') || raw.contains('\')` checks instead of `Path::components()` (which `SafeRelativePath` uses and which explicitly rejects `Component::Prefix(_)`). This means a bare Windows drive-letter value — `"id": "C:"` or `"version": "D:"` (single ASCII letter + `:`, no trailing separator) — parses successfully as a valid `PathSegment` today.
  Verified empirically (rustc repro on Windows host) that this is not cosmetic: `PathBuf::push`/`.join()` has a documented special case where pushing any component that carries a Windows drive prefix — even one that is not `Path::is_absolute()` — **discards the entire existing buffer** and replaces it:
  ```rust
  let mut p = PathBuf::from(r"C:\Users\PC\.argoptic\plugins");
  p.push("legit-id"); p.push("versions"); p.push("D:"); p.push("manifest.json");
  // p == "D:manifest.json"  -- NOT inside the plugins tree, drive-relative on D:.
  ```
  Same effect for a malicious `id` instead of `version`. This is the exact "id/version used as filesystem path segments" failure mode architecture-notes.md section 4.1 and the previous BLOCKERS entry warned about, achieved without any `..` at all — once install/activation code does the `.join()`/`.push()` chain 4.1 specifies, a plugin declaring `id`/`version` as a bare drive letter silently redirects its install/storage path onto another drive instead of erroring or traversing within the known tree. None of the 6 new tests in PR #20 catch this (`version_rejects_absolute_path` uses `"C:\Windows"`, which contains a literal `\` and is caught by the separator check, masking that the bare drive-letter form without a trailing separator is untested and unblocked).
- **Önerilen çözüm:** Reimplement `PathSegment::parse` using `Path::new(raw).components()` the same way `SafeRelativePath` does — require exactly one `Component::Normal` and reject anything else (`Prefix`, `RootDir`, `CurDir`, `ParentDir`), instead of hand-rolled separator-character checks. Add a test asserting a bare `"C:"` (no backslash) is rejected for both `id` and `version`.
- **Çözüm (RESOLVED ise):** Round-3'te `PathSegment::parse` `Path::new(raw).components()` üzerinden yeniden yazıldı (tek `Component::Normal` dışında her şeyi reddediyor — `Prefix`/`RootDir`/`CurDir`/`ParentDir` hepsi reddedilir). security-reviewer bunu round-3 ve round-4'te `C:`, `D:`, `z:`, `C:\`, `C:foo`, UNC `\server\share` gibi geniş bir sweep ile tekrar doğruladı — hepsi reddediliyor. `id_rejects_bare_drive_letter`/`version_rejects_bare_drive_letter` testleri bunu kapsıyor.

## 2026-11-28 — `Path::components()` validation (PathSegment and SafeRelativePath) blind to NTFS Alternate-Data-Stream colons, letting one plugin attach invisible data to another plugin's directory entry (PR #20, round 3)

- **Issue/PR:** #23 (round-3 review sub-issue of #6) / PR #20
- **Tespit eden:** security-reviewer
- **Durum:** RESOLVED
- **Açıklama:** Round-2 fix in `src-tauri/src/manifest.rs` correctly closes the bare-drive-letter `PathSegment` gap from the previous entry (verified empirically again this round: `"C:"`, `"D:"`, `"z:"`, `"C:\"`, `"C:foo"`, `"C:.."`, UNC `"\server\share"`, `"\?\C:\"` are all now rejected via the `Path::components()` single-`Normal` check, and the two new `*_rejects_bare_drive_letter` tests pass).
  However, the `Component`-based strategy itself — used by both `PathSegment` (`id`/`version`) and `SafeRelativePath` (`entry.wasm`, `entry.ui`, `permissions.filesystem`) — has a second blind spot unrelated to drive letters: Rust's `Path::components()` only special-cases a colon when it is the second character of a recognized drive prefix (`Component::Prefix`); any other colon inside a component (e.g. `"other-plugin:hidden"`, `"module:evil.wasm"`, `"ui/index.html:evil"`) is **not** split out at all and comes back as an ordinary `Component::Normal`, so it sails through both validators unchanged.
  Verified empirically against real NTFS on this host (not just logically) that this matters once the exact join-then-write step architecture-notes.md section 4.1/4.6 specifies is performed:
  ```rust
  // parent dir "real-plugin-id" already exists (e.g. an already-installed plugin)
  fs::write(base.join("real-plugin-id:evilstream"), b"hello") // -> Ok(())
  fs::read_dir(base.join("real-plugin-id"))                    // -> [] (stream invisible to listing)
  fs::metadata(base.join("real-plugin-id")).map(|m| m.len())   // -> Ok(0)

  // parent doesn't exist yet at all
  fs::write(base.join("brandnew-nonexistent:evilstream"), b"hi") // -> Ok(())
  // creates a 0-byte *visible* file "brandnew-nonexistent" and stores the real
  // payload entirely inside the hidden ":evilstream" stream.
  ```
  A manifest with `id`/`version`/`entry.wasm`/`entry.ui`/a `permissions.filesystem` entry containing an embedded colon (anywhere other than drive-prefix position) therefore parses successfully today and, once install/storage code writes a file at a path built from it, can attach invisible data to **another plugin's existing directory entry** (undetectable by `read_dir`/`metadata().len()`-based storage audits or quota checks — breaking the cross-plugin isolation guarantee in 4.6) or create a file that looks empty while hiding its real payload in a stream no normal listing shows. `fs::create_dir` (not `write`) with an embedded colon does fail outright in both the pre-existing- and non-existing-base cases, so this specifically threatens any file-level write built from these types, not directory creation itself.
- **Önerilen çözüm:** This cannot be fixed by enumerating more `Component` variants — Rust's parser never exposes ADS colons as a component at all. Add an explicit, additional check in both `PathSegment::parse` and `SafeRelativePath::parse` rejecting any raw value containing a literal `:` outright (none of `id`/`version`/`entry.wasm`/`entry.ui`/`permissions.filesystem` entries have a legitimate reason to contain one). Add tests covering an embedded colon (not drive-prefix position) for all affected fields, e.g. `"other-plugin:hidden"` for `id`/`version`, `"module:evil.wasm"` for `entry.wasm`, `"ui/index.html:evil"` for `entry.ui`, `"shared:payload"` for a `permissions.filesystem` entry.
- **Çözüm (RESOLVED ise):** Round-4'te hem `PathSegment::parse` hem `SafeRelativePath::parse`'a `Path::components()` kontrolünden ÖNCE çalışan bir literal `raw.contains(':')` reddi eklendi (Rust'ın `Component` enum'ı NTFS ADS ayracını hiç modellemediği için bu kaçınılmaz bir ek kontrol). security-reviewer round-4'te bunu hem diff okuyarak hem de gerçek NTFS üzerinde ampirik olarak tekrar doğruladı: ASCII `:` ile ADS yazımı hâlâ mümkün olduğu gösterildi (reddedilmeden önce), ardından `contains(':')` kontrolünün bunu engellediği doğrulandı. Ayrıca bir sonraki olası bypass adayı (Unicode fullwidth colon U+FF1A) test edildi ve Win32/NTFS'in bunu stream ayracı olarak TANIMADIĞI (sıradan, görünür bir dosya adı oluşturduğu) ampirik olarak doğrulandı — yani `contains(':')` kapsamı saldırı yüzeyiyle eşleşiyor, fazladan bypass yok. 4 yeni test (`id_rejects_embedded_colon_ads_separator`, `version_rejects_embedded_colon_ads_separator`, `entry_path_rejects_embedded_colon_ads_separator`, `filesystem_permission_rejects_embedded_colon_ads_separator`) bunu kapsıyor. Issue #23 round-4 yorumunda APPROVED olarak işaretlendi; karakter whitelist'e geçiş (CON/NUL/COM1 gibi reserved device adları, `<>"|?*`) non-blocking bir öneri olarak not edildi, ayrı bir follow-up konusu — mevcut somut saldırı vektörleri tamamen kapatıldığı için PR bloklanmadı (YAGNI).
