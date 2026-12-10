//! The Tauri shell. Deliberately thin: it owns the window, the tray and the
//! updater, and exposes `hub-core` to the WebView as IPC commands. No domain
//! logic lives here (`.agents/ARCHITECTURE.md` §2.2).

#![forbid(unsafe_code)]

/// Minimal command so the frontend has something real to call in M0 and the
/// IPC round trip is proven before anything depends on it.
#[tauri::command]
fn hub_runtime_info() -> serde_json::Value {
    serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "milestone": "M0",
        // Honest about what is not here yet: no registry, no servers, no
        // endpoints. The UI shows this rather than implying a working hub.
        "ready": false,
    })
}

pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,rmcp=warn".into()),
        )
        .init();

    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![hub_runtime_info])
        .run(tauri::generate_context!())
        .expect("error while running mcp-hub");
}
