//! Feature `unrandomizer`: a game's random number functions made to return a chosen value.

use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};

use super::{ApiResult, App, Body, no_content};
use crate::unrandom::Setting;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/unrandomizer", get(view).put(set))
        .route("/unrandomizer/{id}/install", post(install))
        .route("/unrandomizer/{id}/uninstall", post(uninstall))
}

/// `{mode, fraction, targets, unityError}`.
async fn view(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| e.unrandomizer()).await?))
}

/// `{mode, fraction}`: the value every hook returns, from its next call.
async fn set(State(app): State<App>, Body(s): Body<Setting>) -> ApiResult<StatusCode> {
    app.run(move |e| e.set_unrandom(s)).await.map(no_content)
}

async fn install(State(app): State<App>, UrlPath(id): UrlPath<String>) -> ApiResult<StatusCode> {
    app.run(move |e| e.install_unrandom(&id))
        .await
        .map(no_content)
}

async fn uninstall(State(app): State<App>, UrlPath(id): UrlPath<String>) -> ApiResult<StatusCode> {
    app.run(move |e| e.uninstall_unrandom(&id))
        .await
        .map(no_content)
}
