//! Plugin manifest schema + loader (architecture-notes.md section 4.2).
//!
//! "Parse, don't validate" (CODING_STANDARDS.md #9): every field that carries a
//! trust/permission decision is its own type with a custom `Deserialize` impl that
//! rejects the unsafe case at parse time. Once a `PluginManifest` exists, the rest
//! of the codebase can treat it as already-validated — there is no separate
//! `is_valid(manifest)` check to forget to call.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use serde::de::{self, Deserializer};
use serde::Deserialize;

/// Character whitelist shared by `PathSegment` and `SafeRelativePath` (issue #24):
/// only `[A-Za-z0-9._-]` is accepted for any individual path component. This
/// closes Windows-reserved characters (`<>:"|?*`) and any lookalike/Unicode
/// homoglyph of them in one place, instead of blacklisting characters as they're
/// discovered — a plain ASCII byte check also means no non-ASCII byte (which is
/// exactly what a homoglyph encodes as) can ever pass.
fn is_whitelisted_path_component(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// A path from the manifest that is guaranteed relative and cannot escape the
/// plugin's own version directory (no `..`, no absolute/drive/root paths).
/// Closes the path-traversal gap called out in architecture-notes.md section 5.3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeRelativePath(PathBuf);

impl SafeRelativePath {
    pub fn as_path(&self) -> &Path {
        &self.0
    }

    fn parse(raw: &str) -> Result<Self, String> {
        if raw.is_empty() {
            return Err("path must not be empty".to_string());
        }
        let path = Path::new(raw);
        for component in path.components() {
            match component {
                Component::CurDir => {}
                Component::Normal(part) => {
                    // `part` is always a substring of `raw` (which is itself a
                    // valid UTF-8 `&str`), so this can never fail in practice.
                    let part = part.to_str().unwrap_or_default();
                    if !is_whitelisted_path_component(part) {
                        return Err(format!(
                            "path '{raw}' segments must only contain [A-Za-z0-9._-] characters"
                        ));
                    }
                }
                Component::ParentDir => {
                    return Err(format!("path '{raw}' must not contain '..'"))
                }
                Component::RootDir | Component::Prefix(_) => {
                    return Err(format!("path '{raw}' must be relative"))
                }
            }
        }
        Ok(SafeRelativePath(path.to_path_buf()))
    }
}

impl<'de> Deserialize<'de> for SafeRelativePath {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        SafeRelativePath::parse(&raw).map_err(de::Error::custom)
    }
}

/// A single path *segment* — used for `id`/`version`, which are not relative
/// paths (they can be multiple components) but single directory names that
/// get interpolated directly into `plugins/<id>/versions/<version>/`
/// (architecture-notes.md section 4.1). Unlike `SafeRelativePath`, no path
/// separator is tolerated at all: `"../../other-plugin"` or `"a/b"` must be
/// rejected outright, not merely traversal-checked, since a legitimate
/// multi-segment value has no meaning here. `"."`/`".."` are rejected too —
/// with zero separators they'd otherwise slip through as "no separator
/// present" while still resolving to the current/parent directory once
/// joined onto a real path.
///
/// Validated via `Path::components()` (same mechanism as `SafeRelativePath`),
/// not literal `contains('/')`/`contains('\\')` checks: a bare Windows
/// drive-letter prefix like `"C:"`/`"D:"` contains neither character but is
/// still a `Component::Prefix`, and `PathBuf::push`/`.join()` discards the
/// entire existing buffer when such a component is pushed — a single
/// `Component::Normal` is the only shape that is safe to join onto a real
/// path without that or any other special-casing. On top of that, the single
/// `Component::Normal`'s text must pass the `[A-Za-z0-9._-]` whitelist
/// (`is_whitelisted_path_component`, issue #24) — this rejects any `:` not in
/// drive-prefix position (e.g. `"other-plugin:hidden"`, invisible to
/// `Component`-based parsing per `SafeRelativePath::parse`) along with every
/// other Windows-reserved character and non-ASCII lookalike in one check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathSegment(String);

impl PathSegment {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Validates `raw` with the same single-segment/whitelist rules as
    /// manifest deserialization. `pub(crate)` (not `pub`) so other
    /// main-process-only code — e.g. the axum plugin-UI route, which
    /// receives a plugin id straight from an HTTP path parameter — can
    /// re-validate it exactly like a manifest's own `id`/`version` field,
    /// without a second copy of the traversal/whitelist logic
    /// (CODING_STANDARDS.md #9/#10). The less-trusted `plugin-host` binary
    /// (a separate crate) has no reason to construct one directly, so this
    /// stays crate-private rather than fully public.
    pub(crate) fn new(raw: &str) -> Result<Self, String> {
        Self::parse(raw)
    }

    fn parse(raw: &str) -> Result<Self, String> {
        if raw.is_empty() {
            return Err("must not be empty".to_string());
        }
        let mut components = Path::new(raw).components();
        match (components.next(), components.next()) {
            (Some(Component::Normal(_)), None) if is_whitelisted_path_component(raw) => {
                Ok(PathSegment(raw.to_string()))
            }
            _ => Err(format!(
                "'{raw}' must be a single path segment containing only [A-Za-z0-9._-] characters"
            )),
        }
    }
}

impl<'de> Deserialize<'de> for PathSegment {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        PathSegment::parse(&raw).map_err(de::Error::custom)
    }
}

/// A single `permissions.network.allowed_hosts` entry. Wildcards (or anything
/// that would grant broader-than-explicit access) can never be deserialized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedHost(String);

impl AllowedHost {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn parse(raw: &str) -> Result<Self, String> {
        if raw.is_empty() {
            return Err("allowed host must not be empty".to_string());
        }
        if raw.contains('*') {
            return Err(format!("allowed host '{raw}' must not contain wildcards"));
        }
        Ok(AllowedHost(raw.to_string()))
    }
}

impl<'de> Deserialize<'de> for AllowedHost {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        AllowedHost::parse(&raw).map_err(de::Error::custom)
    }
}

/// `permissions.storage_scope`. `"own"` is the only value the architecture defines
/// (architecture-notes.md section 4.2) — an enum instead of a bare `String` makes
/// any other value a parse failure rather than a runtime surprise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
pub enum StorageScope {
    #[default]
    #[serde(rename = "own")]
    Own,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkPermissions {
    #[serde(default)]
    pub allow_fetch: bool,
    #[serde(default)]
    pub allowed_hosts: Vec<AllowedHost>,
}

/// Default-deny: every field defaults to "no access" so an omitted permission
/// block (or sub-field) is never silently treated as "allowed" (CODING_STANDARDS.md #4).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permissions {
    #[serde(default)]
    pub filesystem: Vec<SafeRelativePath>,
    #[serde(default)]
    pub network: NetworkPermissions,
    #[serde(default)]
    pub host_functions: Vec<String>,
    #[serde(default)]
    pub storage_scope: StorageScope,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub wasm: SafeRelativePath,
    pub ui: SafeRelativePath,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginManifest {
    pub id: PathSegment,
    pub version: PathSegment,
    pub name: String,
    pub entry: Entry,
    #[serde(default)]
    pub permissions: Permissions,
}

#[derive(Debug)]
pub enum ManifestError {
    IoError(io::Error),
    ParseError(serde_json::Error),
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ManifestError::IoError(e) => write!(f, "failed to read manifest: {e}"),
            ManifestError::ParseError(e) => write!(f, "failed to parse manifest: {e}"),
        }
    }
}

impl std::error::Error for ManifestError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ManifestError::IoError(e) => Some(e),
            ManifestError::ParseError(e) => Some(e),
        }
    }
}

impl From<io::Error> for ManifestError {
    fn from(e: io::Error) -> Self {
        ManifestError::IoError(e)
    }
}

impl From<serde_json::Error> for ManifestError {
    fn from(e: serde_json::Error) -> Self {
        ManifestError::ParseError(e)
    }
}

pub fn load_manifest(path: &Path) -> Result<PluginManifest, ManifestError> {
    let raw = fs::read_to_string(path)?;
    let manifest: PluginManifest = serde_json::from_str(&raw)?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_MANIFEST: &str = r#"
    {
      "id": "com.example.pod-metrics",
      "version": "1.2.0",
      "name": "Pod Metrics",
      "entry": {
        "wasm": "module.wasm",
        "ui": "ui/index.html"
      },
      "permissions": {
        "filesystem": [],
        "network": {
          "allow_fetch": true,
          "allowed_hosts": ["api.example.com"]
        },
        "host_functions": ["host_log", "host_fetch", "host_kube_watch"],
        "storage_scope": "own"
      }
    }
    "#;

    #[test]
    fn valid_manifest_parses() {
        let manifest: PluginManifest = serde_json::from_str(VALID_MANIFEST).unwrap();
        assert_eq!(manifest.id.as_str(), "com.example.pod-metrics");
        assert_eq!(manifest.entry.wasm.as_path(), Path::new("module.wasm"));
        assert_eq!(manifest.entry.ui.as_path(), Path::new("ui/index.html"));
        assert!(manifest.permissions.network.allow_fetch);
        assert_eq!(
            manifest.permissions.network.allowed_hosts[0].as_str(),
            "api.example.com"
        );
        assert_eq!(manifest.permissions.storage_scope, StorageScope::Own);
    }

    #[test]
    fn missing_permissions_block_defaults_to_fully_denied() {
        let json = r#"
        {
          "id": "com.example.minimal",
          "version": "0.1.0",
          "name": "Minimal",
          "entry": { "wasm": "module.wasm", "ui": "ui/index.html" }
        }
        "#;
        let manifest: PluginManifest = serde_json::from_str(json).unwrap();
        assert!(manifest.permissions.filesystem.is_empty());
        assert!(!manifest.permissions.network.allow_fetch);
        assert!(manifest.permissions.network.allowed_hosts.is_empty());
        assert!(manifest.permissions.host_functions.is_empty());
        assert_eq!(manifest.permissions.storage_scope, StorageScope::Own);
    }

    #[test]
    fn missing_required_field_is_rejected() {
        let json = r#"
        {
          "version": "1.0.0",
          "name": "No Id",
          "entry": { "wasm": "module.wasm", "ui": "ui/index.html" }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn storage_scope_rejects_unknown_value() {
        let json = r#"
        {
          "id": "com.example.bad-scope",
          "version": "1.0.0",
          "name": "Bad Scope",
          "entry": { "wasm": "module.wasm", "ui": "ui/index.html" },
          "permissions": { "storage_scope": "shared" }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn entry_path_rejects_parent_dir_traversal() {
        let json = r#"
        {
          "id": "com.example.traversal",
          "version": "1.0.0",
          "name": "Traversal",
          "entry": { "wasm": "../../etc/passwd", "ui": "ui/index.html" }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn entry_path_rejects_absolute_path() {
        let json = r#"
        {
          "id": "com.example.absolute",
          "version": "1.0.0",
          "name": "Absolute",
          "entry": { "wasm": "/etc/passwd", "ui": "ui/index.html" }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn allowed_hosts_rejects_wildcard() {
        let json = r#"
        {
          "id": "com.example.wildcard",
          "version": "1.0.0",
          "name": "Wildcard",
          "entry": { "wasm": "module.wasm", "ui": "ui/index.html" },
          "permissions": {
            "network": { "allow_fetch": true, "allowed_hosts": ["*.example.com"] }
          }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn id_rejects_parent_dir_traversal() {
        let json = r#"
        {
          "id": "../../other-plugin",
          "version": "1.0.0",
          "name": "Traversal",
          "entry": { "wasm": "module.wasm", "ui": "ui/index.html" }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn id_rejects_path_separator() {
        let json = r#"
        {
          "id": "com.example/pod-metrics",
          "version": "1.0.0",
          "name": "Separator",
          "entry": { "wasm": "module.wasm", "ui": "ui/index.html" }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn version_rejects_parent_dir_traversal() {
        let json = r#"
        {
          "id": "com.example.pod-metrics",
          "version": "../../1.0.0",
          "name": "Traversal",
          "entry": { "wasm": "module.wasm", "ui": "ui/index.html" }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn version_rejects_absolute_path() {
        let json = r#"
        {
          "id": "com.example.pod-metrics",
          "version": "C:\\Windows",
          "name": "Absolute",
          "entry": { "wasm": "module.wasm", "ui": "ui/index.html" }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn id_rejects_bare_drive_letter() {
        let json = r#"
        {
          "id": "C:",
          "version": "1.0.0",
          "name": "Bare Drive",
          "entry": { "wasm": "module.wasm", "ui": "ui/index.html" }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn version_rejects_bare_drive_letter() {
        let json = r#"
        {
          "id": "com.example.pod-metrics",
          "version": "D:",
          "name": "Bare Drive",
          "entry": { "wasm": "module.wasm", "ui": "ui/index.html" }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn id_rejects_embedded_colon_ads_separator() {
        let json = r#"
        {
          "id": "real-plugin-id:evilstream",
          "version": "1.0.0",
          "name": "ADS",
          "entry": { "wasm": "module.wasm", "ui": "ui/index.html" }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn version_rejects_embedded_colon_ads_separator() {
        let json = r#"
        {
          "id": "com.example.pod-metrics",
          "version": "1.0.0:evilstream",
          "name": "ADS",
          "entry": { "wasm": "module.wasm", "ui": "ui/index.html" }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn entry_path_rejects_embedded_colon_ads_separator() {
        let json = r#"
        {
          "id": "com.example.pod-metrics",
          "version": "1.0.0",
          "name": "ADS",
          "entry": { "wasm": "module:evil.wasm", "ui": "ui/index.html:evil" }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn filesystem_permission_rejects_embedded_colon_ads_separator() {
        let json = r#"
        {
          "id": "com.example.pod-metrics",
          "version": "1.0.0",
          "name": "ADS",
          "entry": { "wasm": "module.wasm", "ui": "ui/index.html" },
          "permissions": { "filesystem": ["real-plugin-id:evilstream"] }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn id_rejects_windows_reserved_character() {
        let json = r#"
        {
          "id": "com.example|pod-metrics",
          "version": "1.0.0",
          "name": "Reserved Char",
          "entry": { "wasm": "module.wasm", "ui": "ui/index.html" }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn id_rejects_whitespace() {
        let json = r#"
        {
          "id": "com example pod-metrics",
          "version": "1.0.0",
          "name": "Whitespace",
          "entry": { "wasm": "module.wasm", "ui": "ui/index.html" }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn id_rejects_unicode_homoglyph() {
        // Cyrillic 'а' (U+0430) visually mimics ASCII 'a' but is a different
        // byte sequence; the whitelist rejects it as a non-ASCII byte.
        let json = r#"
        {
          "id": "com.exаmple.pod-metrics",
          "version": "1.0.0",
          "name": "Homoglyph",
          "entry": { "wasm": "module.wasm", "ui": "ui/index.html" }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn entry_path_rejects_windows_reserved_character() {
        let json = r#"
        {
          "id": "com.example.pod-metrics",
          "version": "1.0.0",
          "name": "Reserved Char",
          "entry": { "wasm": "mod<ule>.wasm", "ui": "ui/index.html" }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn filesystem_permission_rejects_windows_reserved_character() {
        let json = r#"
        {
          "id": "com.example.pod-metrics",
          "version": "1.0.0",
          "name": "Reserved Char",
          "entry": { "wasm": "module.wasm", "ui": "ui/index.html" },
          "permissions": { "filesystem": ["data?store"] }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn filesystem_permission_rejects_parent_dir_traversal() {
        let json = r#"
        {
          "id": "com.example.pod-metrics",
          "version": "1.0.0",
          "name": "Traversal",
          "entry": { "wasm": "module.wasm", "ui": "ui/index.html" },
          "permissions": { "filesystem": ["../../../Users"] }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn filesystem_permission_rejects_absolute_path() {
        let json = r#"
        {
          "id": "com.example.pod-metrics",
          "version": "1.0.0",
          "name": "Absolute",
          "entry": { "wasm": "module.wasm", "ui": "ui/index.html" },
          "permissions": { "filesystem": ["/", "C:\\"] }
        }
        "#;
        assert!(serde_json::from_str::<PluginManifest>(json).is_err());
    }

    #[test]
    fn load_manifest_reads_and_parses_file() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!(
            "argoptic-manifest-test-{}.json",
            std::process::id()
        ));
        fs::write(&path, VALID_MANIFEST).unwrap();

        let result = load_manifest(&path);
        fs::remove_file(&path).ok();

        let manifest = result.unwrap();
        assert_eq!(manifest.id.as_str(), "com.example.pod-metrics");
    }

    #[test]
    fn load_manifest_reports_io_error_for_missing_file() {
        let path = PathBuf::from("this/path/does/not/exist/manifest.json");
        match load_manifest(&path) {
            Err(ManifestError::IoError(_)) => {}
            other => panic!("expected IoError, got {other:?}"),
        }
    }
}
