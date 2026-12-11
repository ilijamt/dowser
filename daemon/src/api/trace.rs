//! Feature `trace`: find what writes / accesses an address.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{ApiResult, App, Body, accepted, no_content};
use crate::trace::Kind;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(get_trace, start_trace, clear_trace))
}

#[derive(Deserialize, ToSchema)]
struct TraceStart {
    /// As the memory viewer takes it: `0x...`, `module+offset`, `$var`.
    address: String,
    /// 1, 2, 4 or 8 bytes (default 4); the address must be aligned to it.
    #[serde(default = "default_trace_size")]
    size: u64,
    /// `write` or `access`.
    kind: Kind,
    /// How long to watch: default 10, at most 60.
    seconds: Option<u64>,
}

fn default_trace_size() -> u64 {
    4
}

/// Starts watching an address with a hardware breakpoint.
///
/// Find what writes / accesses: a background job (status `job.kind` `trace`) that records
/// the instructions touching the address. `409 busy` while another job runs, `409 conflict`
/// while the game is paused.
#[utoipa::path(
    post,
    path = "/trace",
    request_body = TraceStart,
    responses((status = 202, description = "The watch started"))
)]
async fn start_trace(State(app): State<App>, Body(b): Body<TraceStart>) -> ApiResult<StatusCode> {
    app.run(move |e| e.start_trace(&b.address, b.size, b.kind, b.seconds))
        .await
        .map(accepted)
}

/// The last watch's instructions, grouped by instruction address.
///
/// Null before the first watch. Each item has the instruction, its `module+offset`, its
/// registers at the first and latest hit and its call stacks.
#[utoipa::path(
    get,
    path = "/trace",
    responses((status = 200, body = Option<crate::engine::TraceView>))
)]
async fn get_trace(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| e.trace()).await?))
}

/// Drops the last watch's results.
#[utoipa::path(
    delete,
    path = "/trace",
    responses((status = 204, description = "Done"))
)]
async fn clear_trace(State(app): State<App>) -> ApiResult<StatusCode> {
    app.run(|e| e.clear_trace()).await.map(no_content)
}
