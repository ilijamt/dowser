//! Feature `unrandomizer`: a game's random number functions made to return a chosen value.

use axum::Json;
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{ApiResult, App, Body, no_content};
use crate::unrandom::Setting;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(view, set))
        .routes(routes!(install))
        .routes(routes!(uninstall))
}

/// The game's random number functions and the value they return when hooked.
///
/// `calls` counts the calls an installed hook saw; `unityError` says why no Unity or Quantum
/// target is listed (not IL2CPP, `unity` off).
#[utoipa::path(
    get,
    path = "/unrandomizer",
    responses((status = 200, body = crate::engine::unrandom::UnrandomView))
)]
async fn view(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| e.unrandomizer()).await?))
}

/// Sets the value every hook returns, from its next call.
///
/// A memory write into each hook's page: allowed while paused and during jobs. Kept across
/// attaches.
#[utoipa::path(
    put,
    path = "/unrandomizer",
    request_body = Setting,
    responses((status = 204, description = "Done"))
)]
async fn set(State(app): State<App>, Body(s): Body<Setting>) -> ApiResult<StatusCode> {
    app.run(move |e| e.set_unrandom(s)).await.map(no_content)
}

/// Hooks one random number function.
///
/// `id` is the target's id, URL-encoded (for example `UnityEngine.Random::Range(int,int)`).
/// `409 busy` while a job runs, `409 conflict` while the game is paused, `404` for an unknown
/// id; at most 16 hooks.
#[utoipa::path(
    post,
    path = "/unrandomizer/{id}/install",
    params(("id" = String, Path, description = "The target's id, URL-encoded.")),
    responses((status = 204, description = "Installed"))
)]
async fn install(State(app): State<App>, UrlPath(id): UrlPath<String>) -> ApiResult<StatusCode> {
    app.run(move |e| e.install_unrandom(&id))
        .await
        .map(no_content)
}

/// Removes the hook of one random number function.
///
/// `409 busy` while a job runs, `409 conflict` while the game is paused.
#[utoipa::path(
    post,
    path = "/unrandomizer/{id}/uninstall",
    params(("id" = String, Path, description = "The target's id, URL-encoded.")),
    responses((status = 204, description = "Uninstalled"))
)]
async fn uninstall(State(app): State<App>, UrlPath(id): UrlPath<String>) -> ApiResult<StatusCode> {
    app.run(move |e| e.uninstall_unrandom(&id))
        .await
        .map(no_content)
}
