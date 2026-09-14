//! Feature `trace`: find what writes / accesses an address.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;

use super::{ApiResult, App, Body, accepted, no_content};
use crate::trace::Kind;

pub fn routes() -> Router<App> {
    Router::new().route(
        "/trace",
        get(get_trace).post(start_trace).delete(clear_trace),
    )
}

#[derive(Deserialize)]
struct TraceStart {
    address: String,
    #[serde(default = "default_trace_size")]
    size: u64,
    kind: Kind,
    seconds: Option<u64>,
}

fn default_trace_size() -> u64 {
    4
}

async fn start_trace(State(app): State<App>, Body(b): Body<TraceStart>) -> ApiResult<StatusCode> {
    app.run(move |e| e.start_trace(&b.address, b.size, b.kind, b.seconds))
        .await
        .map(accepted)
}

async fn get_trace(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| e.trace()).await?))
}

async fn clear_trace(State(app): State<App>) -> ApiResult<StatusCode> {
    app.run(|e| e.clear_trace()).await.map(no_content)
}
