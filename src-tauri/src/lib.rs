// `pub` so the `plugin-host` bin target (a separate, less-trusted process,
// architecture-notes.md 4.3) can load manifests with the exact same
// validated `PluginManifest` type the main process uses — no second,
// drifting copy of the permission-bearing parse logic (CODING_STANDARDS.md
// #9/#10). `plugin_lifecycle` stays private: its contents are the main
// process's own policy decisions, which `plugin-host` must never reach into.
pub mod manifest;
mod plugin_install;
mod plugin_lifecycle;
mod plugin_ui;

// Learn more about Tauri commands at https://tauri.app/develop/calling-rust/
use std::path::Path;
use std::sync::Arc;

use axum::{
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde::Serialize;
use tauri::Manager;

const AUTH_HEADER: &str = "x-argoptic-token";

struct ServerState {
    token: String,
}

/// Exposed to the frontend via `get_server_info` so it can reach the
/// embedded axum server without the token ever being embedded in a URL.
#[derive(Clone, Serialize)]
struct ServerInfo {
    port: u16,
    token: String,
}

async fn health_handler() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "status": "ok" }))
}

async fn require_token(
    State(state): State<Arc<ServerState>>,
    headers: HeaderMap,
    request: Request,
    next: Next,
) -> Response {
    let provided = headers.get(AUTH_HEADER).and_then(|v| v.to_str().ok());
    match provided {
        Some(token) if token == state.token => next.run(request).await,
        _ => StatusCode::UNAUTHORIZED.into_response(),
    }
}

#[tauri::command]
fn get_server_info(state: tauri::State<ServerInfo>) -> ServerInfo {
    state.inner().clone()
}

#[tauri::command]
fn greet(name: &str) -> String {
    format!("Hello, {}! You've been greeted from Rust!", name)
}

/// Installs the plugin package at `package_dir` into `~/.argoptic/plugins/`
/// (architecture-notes.md 4.1), via `plugin_install::install_plugin`. Every
/// call shares the same `Arc<plugin_install::InstallLock>` managed state, so
/// concurrent `install_plugin` invocations are serialized into a single
/// critical section rather than racing on the same case-insensitive id check
/// (see `InstallLock`'s own doc comment, and the 2026-11-29 BLOCKERS.md entry
/// on PR #49 this closes).
#[tauri::command]
async fn install_plugin(
    package_dir: String,
    lock: tauri::State<'_, Arc<plugin_install::InstallLock>>,
) -> Result<plugin_install::InstalledPluginInfo, String> {
    lock.install(Path::new(&package_dir))
        .await
        .map(Into::into)
        .map_err(|e| e.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![
            greet,
            get_server_info,
            install_plugin,
            plugin_lifecycle::activate_plugin,
            plugin_lifecycle::call_plugin_function
        ])
        .manage(Arc::new(plugin_lifecycle::PluginLifecycleManager::new()))
        .manage(Arc::new(plugin_install::InstallLock::new()))
        .setup(|app| {
            // Bind synchronously (std socket) so the OS-assigned port is
            // known before `setup` returns; the async server loop is then
            // handed off to Tauri's existing tokio runtime.
            let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
            listener.set_nonblocking(true)?;
            let port = listener.local_addr()?.port();

            let token = uuid::Uuid::new_v4().to_string();
            app.manage(ServerInfo {
                port,
                token: token.clone(),
            });

            let server_state = Arc::new(ServerState { token });
            let router = Router::new()
                .route("/api/health", get(health_handler))
                .route_layer(middleware::from_fn_with_state(
                    server_state.clone(),
                    require_token,
                ))
                .with_state(server_state)
                // architecture-notes.md 4.4/4.6: plugin UI static files are
                // read-only and take no per-launch token, unlike `/api/*`
                // above — merged in as its own sub-router (with its own CSP
                // layer) so that distinction stays structural, not just a
                // comment.
                .merge(plugin_ui::router());

            tauri::async_runtime::spawn(async move {
                let listener = tokio::net::TcpListener::from_std(listener)
                    .expect("failed to convert std listener to tokio listener");
                if let Err(err) = axum::serve(listener, router).await {
                    eprintln!("embedded server exited: {err}");
                }
            });

            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(|app_handle, event| {
        // architecture-notes.md 4.3: no orphan plugin-host processes may
        // survive app shutdown.
        if let tauri::RunEvent::Exit = event {
            let manager = app_handle
                .state::<Arc<plugin_lifecycle::PluginLifecycleManager>>()
                .inner()
                .clone();
            tauri::async_runtime::block_on(async move {
                manager.shutdown_all().await;
            });
        }
    });
}
