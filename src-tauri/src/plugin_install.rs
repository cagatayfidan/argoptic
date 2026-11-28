//! Plugin install: copies a plugin package (manifest.json + module.wasm +
//! optional `ui/`/`assets/`) into the on-disk layout architecture-notes.md
//! section 4.1 specifies, under `~/.argoptic/`.
//!
//! Like `plugin_lifecycle`, this is a main-process-only policy module — it is
//! never needed by the less-trusted `plugin-host` binary, so it stays
//! private to this crate (see the `mod` visibility note in `lib.rs`).

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;
use tokio::sync::Mutex;

use crate::manifest::{self, ManifestError, PathSegment, PluginManifest};

#[derive(Debug)]
pub enum InstallError {
    /// No home directory could be resolved for the current user/OS —
    /// nothing to join `.argoptic` onto (architecture-notes.md 4.1's layout
    /// is rooted at `~`).
    HomeDirUnavailable,
    Manifest(ManifestError),
    /// `plugins/<id>/versions/<version>/` already exists. Refuses to
    /// silently overwrite an already-installed version (CODING_STANDARDS.md
    /// #4, fail-safe default) — architecture-notes.md 4.1's whole point is
    /// that an existing version stays on disk, untouched, until a rollback
    /// or explicit reinstall decides otherwise.
    VersionAlreadyInstalled { id: String, version: String },
    /// `new_id` differs from an already-installed plugin's directory name
    /// only in case. NTFS is case-insensitive but case-preserving (`mkdir
    /// Foo` then `mkdir foo` land in the same physical directory), so
    /// `PathSegment` accepting both as distinct ids would let a second
    /// plugin silently share — and once storage host-functions exist, read
    /// and write — the first plugin's `plugins/<id>/` and
    /// `plugin-data/<id>/` directories. That breaks the cross-plugin
    /// isolation guarantee in architecture-notes.md 4.6, so this is rejected
    /// outright rather than silently colliding on disk.
    CaseInsensitiveIdCollision { new_id: String, existing_id: String },
    /// The `active` pointer file's contents don't parse as a valid
    /// `PathSegment` (architecture-notes.md 4.1/4.4's axum plugin-UI route
    /// relies on this). `write_active_pointer` only ever writes an
    /// already-validated version string, so this should be unreachable in
    /// practice — but the file lives on disk under the user's own profile,
    /// so defense in depth (CODING_STANDARDS.md #5) says re-validate rather
    /// than trust it blindly before joining it onto a real path.
    InvalidActiveVersion {
        plugin_id: String,
        raw: String,
        reason: String,
    },
    Io(io::Error),
}

impl fmt::Display for InstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InstallError::HomeDirUnavailable => {
                write!(f, "could not resolve the current user's home directory")
            }
            InstallError::Manifest(e) => write!(f, "invalid plugin package: {e}"),
            InstallError::VersionAlreadyInstalled { id, version } => write!(
                f,
                "plugin '{id}' version '{version}' is already installed"
            ),
            InstallError::CaseInsensitiveIdCollision {
                new_id,
                existing_id,
            } => write!(
                f,
                "plugin id '{new_id}' case-insensitively collides with already-installed plugin '{existing_id}' \
                 (NTFS is case-insensitive but case-preserving, so these would be the same physical directory on disk)"
            ),
            InstallError::InvalidActiveVersion {
                plugin_id,
                raw,
                reason,
            } => write!(
                f,
                "plugin '{plugin_id}' has an invalid 'active' pointer value '{raw}': {reason}"
            ),
            InstallError::Io(e) => write!(f, "install failed: {e}"),
        }
    }
}

impl std::error::Error for InstallError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            InstallError::Manifest(e) => Some(e),
            InstallError::Io(e) => Some(e),
            InstallError::HomeDirUnavailable
            | InstallError::VersionAlreadyInstalled { .. }
            | InstallError::CaseInsensitiveIdCollision { .. }
            | InstallError::InvalidActiveVersion { .. } => None,
        }
    }
}

impl From<ManifestError> for InstallError {
    fn from(e: ManifestError) -> Self {
        InstallError::Manifest(e)
    }
}

impl From<io::Error> for InstallError {
    fn from(e: io::Error) -> Self {
        InstallError::Io(e)
    }
}

/// The result of a successful install: the validated manifest plus the two
/// directories architecture-notes.md 4.1 says must exist afterwards.
#[derive(Debug)]
pub struct InstalledPlugin {
    pub manifest: PluginManifest,
    /// `~/.argoptic/plugins/<id>/versions/<version>/` — this specific
    /// version's files.
    pub version_dir: PathBuf,
    /// `~/.argoptic/plugin-data/<id>/` — the plugin's own persistent storage
    /// namespace, independent of version, created but never populated here.
    pub plugin_data_dir: PathBuf,
}

/// Serializable summary of a successful install, returned to the frontend by
/// the `install_plugin` Tauri command. `InstalledPlugin` itself can't cross
/// the IPC boundary directly — `PluginManifest` only derives `Deserialize`
/// (it's parsed *from* trusted-process-authored JSON, never serialized back
/// out, CODING_STANDARDS.md #9) — so this pulls out just the fields the
/// frontend actually needs to know about the result.
#[derive(Debug, Clone, Serialize)]
pub struct InstalledPluginInfo {
    pub id: String,
    pub version: String,
    pub version_dir: PathBuf,
    pub plugin_data_dir: PathBuf,
}

impl From<InstalledPlugin> for InstalledPluginInfo {
    fn from(installed: InstalledPlugin) -> Self {
        InstalledPluginInfo {
            id: installed.manifest.id.as_str().to_string(),
            version: installed.manifest.version.as_str().to_string(),
            version_dir: installed.version_dir,
            plugin_data_dir: installed.plugin_data_dir,
        }
    }
}

/// Serializes the entire install flow across concurrent `install_plugin`
/// invocations (held as Tauri managed state, `Arc<InstallLock>`, so every
/// call to the `install_plugin` command shares the same lock).
///
/// `install_plugin_into`'s case-insensitive-collision check
/// (`find_case_insensitive_id_collision`) and the directory creation that
/// follows it are two separate steps with a window in between — without
/// something serializing whole installs, two concurrent installs racing for
/// colliding ids (identical or case-variant) could both pass the check
/// before either creates its directory, the exact TOCTOU the 2026-11-29
/// BLOCKERS.md entry on PR #49 flagged as a non-blocking follow-up once a
/// real command existed to call this from. Per-id locking would close the
/// same window with less contention, but install is a rare, user-initiated,
/// not-performance-sensitive action — a single process-wide lock is the
/// simplest correct fix (CODING_STANDARDS.md #1/#2, KISS/YAGNI) and makes
/// "only one install runs at a time" trivially true by construction rather
/// than by reasoning about per-id lock scope.
pub struct InstallLock {
    lock: Mutex<()>,
}

impl InstallLock {
    pub fn new() -> Self {
        InstallLock { lock: Mutex::new(()) }
    }

    /// The real entry point: runs `install_plugin` (which resolves
    /// `~/.argoptic`) with the lock held for the whole operation.
    pub async fn install(&self, package_dir: &Path) -> Result<InstalledPlugin, InstallError> {
        let _guard = self.lock.lock().await;
        install_plugin(package_dir)
    }

    /// Same as `install`, but takes the root explicitly — lets tests drive
    /// two concurrent installs against the same throwaway temp root without
    /// touching the real `~/.argoptic` on the machine running them, the same
    /// way `install_plugin_into` does for `install_plugin`.
    pub(crate) async fn install_into(
        &self,
        package_dir: &Path,
        root: &Path,
    ) -> Result<InstalledPlugin, InstallError> {
        let _guard = self.lock.lock().await;
        install_plugin_into(package_dir, root)
    }
}

impl Default for InstallLock {
    fn default() -> Self {
        Self::new()
    }
}

/// Installs the plugin package at `package_dir` (must contain
/// `manifest.json`, the wasm module, and optionally `ui/`) into
/// `~/.argoptic/plugins/<manifest.id>/versions/<manifest.version>/`
/// (architecture-notes.md 4.1), then points `active` at it.
pub fn install_plugin(package_dir: &Path) -> Result<InstalledPlugin, InstallError> {
    install_plugin_into(package_dir, &argoptic_root()?)
}

/// `~/.argoptic`. `pub(crate)` rather than private: the axum plugin-UI route
/// (`lib.rs`) also needs to resolve the real root to find an installed
/// plugin's active `ui/` directory, and must not grow a second,
/// drift-prone copy of this lookup (CODING_STANDARDS.md #10).
pub(crate) fn argoptic_root() -> Result<PathBuf, InstallError> {
    dirs::home_dir()
        .map(|home| home.join(".argoptic"))
        .ok_or(InstallError::HomeDirUnavailable)
}

/// Same as `install_plugin`, but takes the `~/.argoptic`-equivalent root
/// explicitly instead of resolving the real home directory. `install_plugin`
/// is the real entry point; this is what lets tests (here and in
/// `plugin_lifecycle`'s own test suite) install into a throwaway temp
/// directory instead of writing into the actual developer/CI machine's home
/// directory.
pub(crate) fn install_plugin_into(
    package_dir: &Path,
    root: &Path,
) -> Result<InstalledPlugin, InstallError> {
    // Validate the manifest *before* touching disk under `root` at all
    // (CODING_STANDARDS.md #4) — an invalid package must never leave
    // anything behind in the real plugin tree.
    let manifest = manifest::load_manifest(&package_dir.join("manifest.json"))?;
    let id = manifest.id.as_str().to_string();
    let version = manifest.version.as_str().to_string();

    let plugins_dir = root.join("plugins");
    // `PathSegment` (manifest.rs) only rejects path separators/traversal/
    // drive-prefixes/ADS-colons in `id` — it has no reason to also reject
    // case variants of an id that's already on disk, since case-folding
    // isn't a parsing concern. But NTFS *is* case-insensitive (while
    // case-preserving), so two ids differing only in case would resolve to
    // the same physical directory. Check that here, against real sibling
    // directory names, before any directory for this install is created.
    if let Some(existing_id) = find_case_insensitive_id_collision(&plugins_dir, &id)? {
        return Err(InstallError::CaseInsensitiveIdCollision {
            new_id: id,
            existing_id,
        });
    }

    let plugin_root = plugins_dir.join(&id);
    let version_dir = plugin_root.join("versions").join(&version);
    if version_dir.exists() {
        return Err(InstallError::VersionAlreadyInstalled { id, version });
    }

    fs::create_dir_all(&version_dir)?;
    copy_dir_contents(package_dir, &version_dir)?;

    // Independent of the version directory, created once so it exists
    // before the plugin ever runs — but never populated here. It's the
    // plugin's own persistent storage namespace (architecture-notes.md 4.1);
    // install only reserves it, the plugin itself writes to it later via
    // storage host-functions.
    let plugin_data_dir = root.join("plugin-data").join(&id);
    fs::create_dir_all(&plugin_data_dir)?;

    write_active_pointer(&plugin_root, &version)?;

    Ok(InstalledPlugin {
        manifest,
        version_dir,
        plugin_data_dir,
    })
}

/// Returns the real, on-disk name of an existing directory directly under
/// `plugins_dir` that matches `id` case-insensitively but not exactly (e.g.
/// `id = "foo"`, existing dir `"Foo"`), or `None` if there's no such
/// collision. An exact (case-sensitive) match is not a collision here —
/// that's the normal "this plugin is already installed, add another
/// version" case, handled separately by the `version_dir.exists()` check.
/// A missing `plugins_dir` (first-ever install) is not an error.
fn find_case_insensitive_id_collision(
    plugins_dir: &Path,
    id: &str,
) -> io::Result<Option<String>> {
    let entries = match fs::read_dir(plugins_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name != id && name.to_lowercase() == id.to_lowercase() {
            return Ok(Some(name.into_owned()));
        }
    }
    Ok(None)
}

/// `active` pointer: architecture-notes.md 4.1 calls for a symlink, or,
/// failing that, a config field recording the active version. A real
/// symlink needs an elevated privilege to create on Windows
/// (`SeCreateSymbolicLinkPrivilege`, not held by a normal desktop-app
/// process by default) just to track which version is active — so this uses
/// the simpler, platform-independent fallback the architecture notes already
/// name: a plain text pointer file holding the active version string.
fn write_active_pointer(plugin_root: &Path, version: &str) -> io::Result<()> {
    fs::write(plugin_root.join("active"), version)
}

/// Reads the `active` pointer written by `write_active_pointer`. `pub(crate)`
/// rather than fully public — nothing outside this crate needs to resolve a
/// plugin's active version yet (no real activation-by-id command exists),
/// this exists so the pointer-writing half of install can actually be
/// tested/verified rather than being write-only.
pub(crate) fn read_active_version(root: &Path, plugin_id: &str) -> Result<String, InstallError> {
    let content = fs::read_to_string(root.join("plugins").join(plugin_id).join("active"))?;
    Ok(content.trim().to_string())
}

/// Resolves the `ui/` directory of `plugin_id`'s currently active version
/// under `root` — what axum's plugin-UI static route
/// (architecture-notes.md 4.4) serves from. `plugin_id` is already a
/// validated `PathSegment` (the route handler validates the raw HTTP path
/// parameter before calling this), so only the version string read back
/// from the `active` pointer file still needs validating here before it's
/// joined onto a real path (see `InstallError::InvalidActiveVersion`).
pub(crate) fn resolve_active_ui_dir(
    root: &Path,
    plugin_id: &PathSegment,
) -> Result<PathBuf, InstallError> {
    let active_raw = read_active_version(root, plugin_id.as_str())?;
    let version = PathSegment::new(&active_raw).map_err(|reason| {
        InstallError::InvalidActiveVersion {
            plugin_id: plugin_id.as_str().to_string(),
            raw: active_raw,
            reason,
        }
    })?;

    let version_dir = root
        .join("plugins")
        .join(plugin_id.as_str())
        .join("versions")
        .join(version.as_str());
    Ok(version_dir.join("ui"))
}

/// Recursively copies every entry under `src` into `dest` (which must
/// already exist). Rejects symlinks outright rather than following or
/// literally recreating them — architecture-notes.md 5.3 already bans
/// symlinks inside a published package; refusing them here too means the
/// install step itself never has to reason about a plugin's on-disk files
/// resolving outside its own version directory (defense in depth,
/// CODING_STANDARDS.md #5).
fn copy_dir_contents(src: &Path, dest: &Path) -> io::Result<()> {
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let dest_path = dest.join(entry.file_name());
        if file_type.is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "package contains a symlink at '{}', which is not allowed",
                    entry.path().display()
                ),
            ));
        } else if file_type.is_dir() {
            fs::create_dir_all(&dest_path)?;
            copy_dir_contents(&entry.path(), &dest_path)?;
        } else {
            fs::copy(entry.path(), &dest_path)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// Creates and returns a fresh, uniquely-named directory under the OS
    /// temp dir — used both as a synthetic package source and as an
    /// `argoptic_root()` stand-in, so these tests never touch the real
    /// `~/.argoptic` on the machine running them.
    fn unique_temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "argoptic-install-test-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_fixture_package(dir: &Path, id: &str, version: &str) {
        fs::write(
            dir.join("manifest.json"),
            format!(
                r#"{{"id":"{id}","version":"{version}","name":"Test","entry":{{"wasm":"module.wasm","ui":"ui/index.html"}}}}"#
            ),
        )
        .unwrap();
        fs::write(dir.join("module.wasm"), b"fake-wasm-bytes").unwrap();
        fs::create_dir_all(dir.join("ui")).unwrap();
        fs::write(dir.join("ui").join("index.html"), b"<html></html>").unwrap();
    }

    #[test]
    fn installs_valid_package_into_version_dir() {
        let package = unique_temp_dir("pkg-valid");
        write_fixture_package(&package, "com.example.install-test", "1.0.0");
        let root = unique_temp_dir("root-valid");

        let installed =
            install_plugin_into(&package, &root).expect("valid package should install");

        assert_eq!(installed.manifest.id.as_str(), "com.example.install-test");
        assert!(installed.version_dir.join("manifest.json").exists());
        assert!(installed.version_dir.join("module.wasm").exists());
        assert!(installed.version_dir.join("ui").join("index.html").exists());
        assert!(
            installed.plugin_data_dir.exists(),
            "plugin-data/<id>/ must be created at install time"
        );
        assert_eq!(
            fs::read_dir(&installed.plugin_data_dir).unwrap().count(),
            0,
            "plugin-data/<id>/ must be created empty — install never writes the plugin's own storage"
        );

        let active = read_active_version(&root, "com.example.install-test").unwrap();
        assert_eq!(active, "1.0.0");

        fs::remove_dir_all(&package).ok();
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn two_versions_of_same_plugin_coexist_side_by_side() {
        let root = unique_temp_dir("root-coexist");

        let package_v1 = unique_temp_dir("pkg-v1");
        write_fixture_package(&package_v1, "com.example.coexist", "1.0.0");
        let installed_v1 =
            install_plugin_into(&package_v1, &root).expect("v1 install should succeed");

        let package_v2 = unique_temp_dir("pkg-v2");
        write_fixture_package(&package_v2, "com.example.coexist", "2.0.0");
        let installed_v2 =
            install_plugin_into(&package_v2, &root).expect("v2 install should succeed");

        assert!(
            installed_v1.version_dir.exists(),
            "installing v2 must not remove v1 — side-by-side versions enable rollback"
        );
        assert!(installed_v2.version_dir.exists());
        assert_ne!(installed_v1.version_dir, installed_v2.version_dir);

        let active = read_active_version(&root, "com.example.coexist").unwrap();
        assert_eq!(
            active, "2.0.0",
            "the most recently installed version becomes active"
        );

        fs::remove_dir_all(&package_v1).ok();
        fs::remove_dir_all(&package_v2).ok();
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn invalid_manifest_is_rejected_and_nothing_is_installed() {
        let package = unique_temp_dir("pkg-invalid");
        // Missing the required `id` field.
        fs::write(
            package.join("manifest.json"),
            r#"{"version":"1.0.0","name":"Bad","entry":{"wasm":"module.wasm","ui":"ui/index.html"}}"#,
        )
        .unwrap();
        fs::write(package.join("module.wasm"), b"fake").unwrap();
        let root = unique_temp_dir("root-invalid");

        let result = install_plugin_into(&package, &root);
        assert!(
            matches!(result, Err(InstallError::Manifest(_))),
            "expected a Manifest error, got {result:?}"
        );
        assert!(
            !root.join("plugins").exists(),
            "an invalid manifest must not create any plugin directory"
        );

        fs::remove_dir_all(&package).ok();
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn case_insensitive_id_collision_is_rejected() {
        let root = unique_temp_dir("root-case-collision");

        let package_foo = unique_temp_dir("pkg-case-foo");
        write_fixture_package(&package_foo, "Foo", "1.0.0");
        install_plugin_into(&package_foo, &root).expect("'Foo' install should succeed");

        let package_lower_foo = unique_temp_dir("pkg-case-lower-foo");
        write_fixture_package(&package_lower_foo, "foo", "2.0.0");
        let result = install_plugin_into(&package_lower_foo, &root);
        assert!(
            matches!(
                result,
                Err(InstallError::CaseInsensitiveIdCollision { ref new_id, ref existing_id })
                    if new_id == "foo" && existing_id == "Foo"
            ),
            "expected CaseInsensitiveIdCollision('foo' vs 'Foo'), got {result:?}"
        );
        // NOTE: `root.join("plugins").join("foo").exists()` is NOT a useful
        // assertion here — on NTFS it would be `true` regardless, because
        // `foo` and the already-installed `Foo` are the same physical
        // directory. That's exactly the collision this check exists to
        // prevent, so instead assert on the thing that must NOT have
        // happened: the rejected install's own version never got written.
        assert!(
            !root
                .join("plugins")
                .join("Foo")
                .join("versions")
                .join("2.0.0")
                .exists(),
            "rejected 'foo'@2.0.0 install must not write a version directory, \
             case-insensitively colliding with 'Foo' or not"
        );

        fs::remove_dir_all(&package_foo).ok();
        fs::remove_dir_all(&package_lower_foo).ok();
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn reinstalling_the_same_version_is_rejected() {
        let package = unique_temp_dir("pkg-dup");
        write_fixture_package(&package, "com.example.dup", "1.0.0");
        let root = unique_temp_dir("root-dup");

        install_plugin_into(&package, &root).expect("first install should succeed");
        let result = install_plugin_into(&package, &root);
        assert!(
            matches!(result, Err(InstallError::VersionAlreadyInstalled { .. })),
            "expected VersionAlreadyInstalled, got {result:?}"
        );

        fs::remove_dir_all(&package).ok();
        fs::remove_dir_all(&root).ok();
    }

    /// Reproduces the exact concurrent scenario the 2026-11-29 BLOCKERS.md
    /// entry on PR #49 described as the still-open follow-up: two installs
    /// for case-colliding ids ("Foo" vs "foo", different versions so the
    /// pre-existing `version_dir.exists()` check can't catch it either),
    /// dispatched genuinely concurrently via `tokio::spawn` + a `Barrier` so
    /// both reach `InstallLock::install_into` at essentially the same
    /// instant. Without `InstallLock` serializing the whole install (check +
    /// directory creation) as a single critical section, both tasks could
    /// pass `find_case_insensitive_id_collision` before either had created
    /// its directory. With it, the outcome must be identical to running them
    /// one after the other: exactly one install wins, the other is rejected
    /// as a collision, and only one version directory ever lands on disk —
    /// never a race, never both "succeeding" into a merged directory.
    #[test]
    fn concurrent_installs_with_case_colliding_ids_do_not_race() {
        tauri::async_runtime::block_on(async {
            let lock = Arc::new(InstallLock::new());
            let root = unique_temp_dir("root-concurrent-race");

            let package_foo = unique_temp_dir("pkg-concurrent-foo");
            write_fixture_package(&package_foo, "Foo", "1.0.0");
            let package_lower_foo = unique_temp_dir("pkg-concurrent-lower-foo");
            write_fixture_package(&package_lower_foo, "foo", "2.0.0");

            let barrier = Arc::new(tokio::sync::Barrier::new(2));

            let task_a = tokio::spawn({
                let lock = lock.clone();
                let root = root.clone();
                let package = package_foo.clone();
                let barrier = barrier.clone();
                async move {
                    barrier.wait().await;
                    lock.install_into(&package, &root).await
                }
            });
            let task_b = tokio::spawn({
                let lock = lock.clone();
                let root = root.clone();
                let package = package_lower_foo.clone();
                let barrier = barrier.clone();
                async move {
                    barrier.wait().await;
                    lock.install_into(&package, &root).await
                }
            });

            let (result_a, result_b) = tokio::join!(task_a, task_b);
            let results = [
                result_a.expect("task A should not panic"),
                result_b.expect("task B should not panic"),
            ];

            let ok_count = results.iter().filter(|r| r.is_ok()).count();
            let collision_count = results
                .iter()
                .filter(|r| matches!(r, Err(InstallError::CaseInsensitiveIdCollision { .. })))
                .count();
            assert_eq!(
                ok_count, 1,
                "exactly one of the two case-colliding concurrent installs must succeed, got {results:?}"
            );
            assert_eq!(
                collision_count, 1,
                "the other must be deterministically rejected as a case-insensitive \
                 collision rather than racing, got {results:?}"
            );

            let plugins_dir = root.join("plugins");
            let top_level_dirs: Vec<_> = fs::read_dir(&plugins_dir)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            assert_eq!(
                top_level_dirs.len(),
                1,
                "exactly one top-level plugin directory must exist after the race \
                 settles, got {top_level_dirs:?}"
            );

            let version_dirs: Vec<_> = fs::read_dir(plugins_dir.join(&top_level_dirs[0]).join("versions"))
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            assert_eq!(
                version_dirs.len(),
                1,
                "only the winning install's version directory must exist — a \
                 non-serialized race would let both installs' create_dir_all \
                 calls land under the same physical (case-folded) directory, got \
                 {version_dirs:?}"
            );

            fs::remove_dir_all(&package_foo).ok();
            fs::remove_dir_all(&package_lower_foo).ok();
            fs::remove_dir_all(&root).ok();
        });
    }
}
