//! axum route that statically serves an installed plugin's active `ui/`
//! directory (architecture-notes.md 4.4/4.5 step 4). Read-only file
//! serving — unlike `/api/*`, this route takes **no** per-launch auth token
//! (architecture-notes.md 4.6 says so explicitly), but it does get its own,
//! narrowly-scoped CSP header (`PLUGIN_UI_CSP`) so the sandboxed plugin
//! iframe model in 4.4 holds: the plugin UI can load its own same-origin
//! script/style, but nothing else.
//!
//! This module owns no permission *decision* beyond "does this plugin id
//! resolve to a real, installed, active version" — it is mechanism, not
//! policy (CODING_STANDARDS.md #6). The actual trust boundary (what a
//! plugin's Wasm module is allowed to call/reach) lives in
//! `plugin_lifecycle`.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::header::CONTENT_SECURITY_POLICY;
use axum::http::{HeaderValue, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use tower::ServiceExt;
use tower_http::services::ServeDir;

use crate::manifest::PathSegment;
use crate::plugin_install;

/// architecture-notes.md 4.4's plugin-UI CSP header, verbatim. Applied only
/// to this route's own sub-router (see `router()`'s `.layer()`) — never to
/// `/api/*` or any other route sharing the same axum server.
const PLUGIN_UI_CSP: &str = "default-src 'none'; script-src 'self'; connect-src 'self'";

/// `root_override` is `None` in production — `serve_plugin_ui` then
/// resolves the real `~/.argoptic` via `plugin_install::argoptic_root()`.
/// Tests set it to a throwaway temp directory instead (mirrors
/// `plugin_install`'s own `install_plugin` vs. `install_plugin_into` split),
/// so this module never has to touch the real machine's `~/.argoptic` to be
/// exercised end-to-end.
#[derive(Clone, Default)]
struct PluginUiState {
    root_override: Option<Arc<PathBuf>>,
}

/// Builds the `/plugins/{plugin_id}/{*path}` sub-router, CSP layer already
/// applied. Callers merge this directly into the main app router
/// (`Router::merge`) rather than adding the route inline, so the CSP layer
/// can never accidentally end up wrapping any other route.
pub(crate) fn router() -> Router {
    router_with_state(PluginUiState::default())
}

#[cfg(test)]
pub(crate) fn router_rooted_at(root: PathBuf) -> Router {
    router_with_state(PluginUiState {
        root_override: Some(Arc::new(root)),
    })
}

fn router_with_state(state: PluginUiState) -> Router {
    Router::new()
        .route("/plugins/{plugin_id}/{*path}", get(serve_plugin_ui))
        .layer(middleware::from_fn(add_plugin_ui_csp))
        .with_state(state)
}

async fn add_plugin_ui_csp(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(PLUGIN_UI_CSP),
    );
    response
}

async fn serve_plugin_ui(
    State(state): State<PluginUiState>,
    Path((plugin_id, path)): Path<(String, String)>,
    mut request: Request,
) -> Response {
    // `plugin_id` arrives as a raw HTTP path segment — re-validate it with
    // the exact same whitelist/traversal rules a manifest's own `id` field
    // gets (CODING_STANDARDS.md #9/#10), rather than trusting axum's
    // routing alone to have made it safe to join onto a real path.
    let plugin_id = match PathSegment::new(&plugin_id) {
        Ok(id) => id,
        // An id that fails validation (e.g. `..`, a reserved character)
        // can never be a real installed plugin either way, so this gives
        // the same "not found" signal as a genuinely missing plugin rather
        // than leaking *why* it failed.
        Err(_) => return StatusCode::NOT_FOUND.into_response(),
    };

    let root = match &state.root_override {
        Some(root) => (**root).clone(),
        None => match plugin_install::argoptic_root() {
            Ok(root) => root,
            Err(err) => {
                eprintln!("plugin UI route: could not resolve argoptic root: {err}");
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        },
    };

    let ui_dir = match plugin_install::resolve_active_ui_dir(&root, &plugin_id) {
        Ok(dir) => dir,
        // No `active` pointer, or it names a version that was never
        // installed/no longer exists — either way, nothing to serve.
        Err(_) => return StatusCode::NOT_FOUND.into_response(),
    };
    if !ui_dir.is_dir() {
        return StatusCode::NOT_FOUND.into_response();
    }

    // Second, independent check beyond `tower_http::services::ServeDir`'s
    // own traversal defenses (defense in depth, CODING_STANDARDS.md #5):
    // the directory actually being served must canonicalize to somewhere
    // still under `root` — i.e. genuinely
    // `<root>/plugins/<id>/versions/<version>/ui`, not somewhere a bug
    // upstream of this point could have redirected it to.
    let (canonical_ui_dir, canonical_root) = match (ui_dir.canonicalize(), root.canonicalize()) {
        (Ok(ui_dir), Ok(root)) => (ui_dir, root),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    if !canonical_ui_dir.starts_with(&canonical_root) {
        return StatusCode::NOT_FOUND.into_response();
    }

    // `path` is the wildcard remainder captured after `/plugins/<id>/`.
    // `ServeDir` has no notion of that prefix — it must see a root-relative
    // request (`/<path>`), exactly as if it had been mounted directly on
    // `canonical_ui_dir`.
    let rewritten_uri = format!("/{path}")
        .parse::<Uri>()
        .unwrap_or_else(|_| Uri::from_static("/"));
    *request.uri_mut() = rewritten_uri;

    let response = ServeDir::new(&canonical_ui_dir)
        .oneshot(request)
        .await
        .expect("tower_http::services::ServeDir::call is infallible");
    response.map(Body::new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tower::ServiceExt;

    fn unique_temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "argoptic-plugin-ui-test-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Installs a fixture plugin (manifest + fake wasm + `ui/index.html`)
    /// into a fresh temp `~/.argoptic`-equivalent root, mirroring
    /// `plugin_install`'s own test fixtures, and returns `(root, plugin_id)`.
    fn install_fixture_plugin(id: &str, ui_body: &str) -> (PathBuf, String) {
        let package = unique_temp_dir(&format!("pkg-{id}"));
        fs::write(
            package.join("manifest.json"),
            format!(
                r#"{{"id":"{id}","version":"1.0.0","name":"Test","entry":{{"wasm":"module.wasm","ui":"ui/index.html"}}}}"#
            ),
        )
        .unwrap();
        fs::write(package.join("module.wasm"), b"fake-wasm-bytes").unwrap();
        fs::create_dir_all(package.join("ui")).unwrap();
        fs::write(package.join("ui").join("index.html"), ui_body).unwrap();

        let root = unique_temp_dir(&format!("root-{id}"));
        plugin_install::install_plugin_into(&package, &root)
            .expect("fixture package should install cleanly");

        fs::remove_dir_all(&package).ok();
        (root, id.to_string())
    }

    #[test]
    fn serves_active_versions_ui_index_html_with_plugin_ui_csp() {
        tauri::async_runtime::block_on(async {
            let (root, id) = install_fixture_plugin(
                "com.example.plugin-ui-test",
                "<html><body>hello-plugin-ui</body></html>",
            );

            let router = router_rooted_at(root.clone());
            let request = Request::builder()
                .uri(format!("/plugins/{id}/index.html"))
                .body(Body::empty())
                .unwrap();
            let response = router.oneshot(request).await.unwrap();

            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response
                    .headers()
                    .get(CONTENT_SECURITY_POLICY)
                    .and_then(|v| v.to_str().ok()),
                Some(PLUGIN_UI_CSP),
                "plugin UI route must carry architecture-notes.md 4.4's CSP header"
            );

            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            assert_eq!(body, "<html><body>hello-plugin-ui</body></html>".as_bytes());

            fs::remove_dir_all(&root).ok();
        });
    }

    #[test]
    fn no_auth_token_header_is_required() {
        tauri::async_runtime::block_on(async {
            let (root, id) = install_fixture_plugin("com.example.plugin-ui-no-token", "ok");

            let router = router_rooted_at(root.clone());
            // Deliberately no `x-argoptic-token` header at all — architecture-
            // notes.md 4.6: this route must not require one.
            let request = Request::builder()
                .uri(format!("/plugins/{id}/index.html"))
                .body(Body::empty())
                .unwrap();
            let response = router.oneshot(request).await.unwrap();

            assert_eq!(response.status(), StatusCode::OK);
            fs::remove_dir_all(&root).ok();
        });
    }

    #[test]
    fn path_traversal_in_wildcard_segment_cannot_escape_the_ui_dir() {
        tauri::async_runtime::block_on(async {
            let (root, id) = install_fixture_plugin("com.example.plugin-ui-traversal", "ok");

            // Plant a "secret" file one level above `ui/` — inside the
            // plugin's own version directory but outside what this route is
            // supposed to expose — so a successful escape would be
            // observable.
            let version_dir = root
                .join("plugins")
                .join(&id)
                .join("versions")
                .join("1.0.0");
            let secret_path = version_dir.join("secret.txt");
            fs::write(&secret_path, "should-never-be-served").unwrap();
            assert!(secret_path.exists());

            let router = router_rooted_at(root.clone());
            let request = Request::builder()
                .uri(format!("/plugins/{id}/../secret.txt"))
                .body(Body::empty())
                .unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(
                response.status(),
                StatusCode::NOT_FOUND,
                "'..' in the wildcard path segment must not escape ui/"
            );

            // Also try the raw encoded form, in case a client/proxy sends
            // the traversal pre-decoded differently.
            let request = Request::builder()
                .uri(format!("/plugins/{id}/%2e%2e/secret.txt"))
                .body(Body::empty())
                .unwrap();
            let response = router.oneshot(request).await.unwrap();
            assert_eq!(
                response.status(),
                StatusCode::NOT_FOUND,
                "percent-encoded '..' in the wildcard path segment must not escape ui/ either"
            );

            fs::remove_dir_all(&root).ok();
        });
    }

    #[test]
    fn path_traversal_via_plugin_id_segment_is_rejected() {
        tauri::async_runtime::block_on(async {
            let (root, _id) = install_fixture_plugin("com.example.plugin-ui-id-traversal", "ok");

            let router = router_rooted_at(root.clone());
            // No literal `/` survives into the `{plugin_id}` segment by
            // axum's own routing, but a malicious/odd id value still must
            // not resolve to anything real.
            let request = Request::builder()
                .uri("/plugins/..%2f..%2fsome-other-dir/index.html")
                .body(Body::empty())
                .unwrap();
            let response = router.oneshot(request).await.unwrap();
            assert!(
                response.status() == StatusCode::NOT_FOUND
                    || response.status() == StatusCode::BAD_REQUEST,
                "a malformed plugin id must never resolve to a real file, got {}",
                response.status()
            );

            fs::remove_dir_all(&root).ok();
        });
    }

    #[test]
    fn unknown_plugin_id_is_not_found() {
        tauri::async_runtime::block_on(async {
            let root = unique_temp_dir("root-unknown-plugin");
            let router = router_rooted_at(root.clone());
            let request = Request::builder()
                .uri("/plugins/com.example.never-installed/index.html")
                .body(Body::empty())
                .unwrap();
            let response = router.oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND);

            fs::remove_dir_all(&root).ok();
        });
    }
}
