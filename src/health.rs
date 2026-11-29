use axum::{Json, Router, routing::get};
use serde_json::json;

/// The only HTTP surface left: Railway's healthcheck.
pub async fn serve(port: u16) {
    let app = Router::new().route(
        "/health",
        get(|| async { Json(json!({ "status": "healthy" })) }),
    );
    let addr = std::net::SocketAddr::from(([0, 0, 0, 0], port));
    match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => {
            tracing::info!("health server listening on {addr}");
            if let Err(e) = axum::serve(listener, app).await {
                tracing::error!("health server stopped: {e}");
            }
        }
        Err(e) => tracing::error!("could not bind health server on {addr}: {e}"),
    }
}
