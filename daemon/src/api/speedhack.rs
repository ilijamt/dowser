//! Feature `speedhack`: the game's clocks at another speed.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{ApiResult, App, Body, no_content};

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(view, set_speed, remove))
}

/// The game's time functions, hooked or not, and the current speed.
///
/// `ahead` tells whether removing the hooks would turn a clock back; `unsupported` says why
/// this game cannot have a speedhack (native Linux, 32-bit).
#[utoipa::path(
    get,
    path = "/speedhack",
    responses((status = 200, body = crate::engine::SpeedView))
)]
async fn view(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| e.speedhack()).await?))
}

#[derive(serde::Deserialize, ToSchema)]
struct Speed {
    /// From 0.1 to 10.
    speed: f64,
}

/// Sets the game's speed.
///
/// Hooks the time functions on first use; later a change is a memory write, allowed while
/// paused and during jobs. The first use is `409 busy` while a job runs and `400` while
/// paused; nothing hookable is `400`.
#[utoipa::path(
    put,
    path = "/speedhack",
    request_body = Speed,
    responses((status = 200, body = crate::engine::SpeedView))
)]
async fn set_speed(State(app): State<App>, Body(b): Body<Speed>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.set_speed(b.speed)).await?))
}

/// Sets speed 1, then removes the hooks.
///
/// `409 conflict` when a clock is ahead of real time: the hooks then stay at speed 1 until
/// the game exits.
#[utoipa::path(
    delete,
    path = "/speedhack",
    responses((status = 204, description = "Removed"))
)]
async fn remove(State(app): State<App>) -> ApiResult<StatusCode> {
    app.run(|e| e.remove_speedhack()).await.map(no_content)
}
