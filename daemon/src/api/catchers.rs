//! Feature `catchers`: installing a pointer catcher in the game's code and taking it out.
//! Defining one is a core route (`PUT /api/vars/{name}`).

use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{ApiResult, App, no_content};

pub fn routes() -> OpenApiRouter<App> {
    let r = OpenApiRouter::new()
        .routes(routes!(install))
        .routes(routes!(uninstall));
    // Without the debugger nothing can be installed, and the feature is never on.
    #[cfg(feature = "debugger")]
    let r = r.routes(routes!(hook));
    r
}

/// Installs a pointer catcher in the game's code.
///
/// Hooks the instruction the variable's `catch` names and stores the chosen register in a
/// slot, so `$name` follows it. `409 busy` while a job runs, `409 conflict` while the game
/// is paused; 64-bit games only.
#[utoipa::path(
    post,
    path = "/vars/{name}/install",
    params(("name" = String, Path, description = "The catcher variable's name.")),
    responses((status = 204, description = "Installed"))
)]
async fn install(State(app): State<App>, UrlPath(name): UrlPath<String>) -> ApiResult<StatusCode> {
    app.run(move |e| e.install_catch(&name))
        .await
        .map(no_content)
}

/// Removes an installed pointer catcher and restores the game's code.
///
/// `409 busy` while a job runs, `409 conflict` while the game is paused.
#[utoipa::path(
    post,
    path = "/vars/{name}/uninstall",
    params(("name" = String, Path, description = "The catcher variable's name.")),
    responses((status = 204, description = "Uninstalled"))
)]
async fn uninstall(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.uninstall_catch(&name))
        .await
        .map(no_content)
}

/// An installed catcher's code: the replaced instructions, the patch and the stub.
///
/// Each as disassembly rows. `404` while the catcher is not installed. Not part of the
/// polled variable list, since it never changes while installed.
#[cfg(feature = "debugger")]
#[utoipa::path(
    get,
    path = "/vars/{name}/hook",
    params(("name" = String, Path, description = "The catcher variable's name.")),
    responses((status = 200, body = crate::engine::HookCode))
)]
async fn hook(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<axum::Json<crate::engine::HookCode>> {
    app.run(move |e| e.catch_hook(&name)).await.map(axum::Json)
}
