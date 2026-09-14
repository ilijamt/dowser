//! Feature `catchers`: installing a pointer catcher in the game's code and taking it out.
//! Defining one is a core route (`PUT /api/vars/{name}`).

use axum::Router;
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::routing::post;

use super::{ApiResult, App, no_content};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/vars/{name}/install", post(install))
        .route("/vars/{name}/uninstall", post(uninstall))
}

async fn install(State(app): State<App>, UrlPath(name): UrlPath<String>) -> ApiResult<StatusCode> {
    app.run(move |e| e.install_catch(&name))
        .await
        .map(no_content)
}

async fn uninstall(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.uninstall_catch(&name))
        .await
        .map(no_content)
}
