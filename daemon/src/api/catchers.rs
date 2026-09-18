//! Feature `catchers`: installing a pointer catcher in the game's code and taking it out.
//! Defining one is a core route (`PUT /api/vars/{name}`).

use axum::Router;
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::routing::post;

use super::{ApiResult, App, no_content};

pub fn routes() -> Router<App> {
    let r = Router::new()
        .route("/vars/{name}/install", post(install))
        .route("/vars/{name}/uninstall", post(uninstall));
    // Without the debugger nothing can be installed, and the feature is never on.
    #[cfg(feature = "debugger")]
    let r = r.route("/vars/{name}/hook", axum::routing::get(hook));
    r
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

#[cfg(feature = "debugger")]
async fn hook(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<axum::Json<crate::engine::HookCode>> {
    app.run(move |e| e.catch_hook(&name)).await.map(axum::Json)
}
