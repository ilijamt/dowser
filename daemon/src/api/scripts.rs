//! Feature `scripts`: Auto Assembler scripts. The same list as `/api/ct/scripts` (a
//! table's scripts are scripts); checked, enabled and disabled here.

use axum::Json;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{ApiResult, App, no_content};

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list))
        // A static segment wins over `{name}` in axum's router.
        .routes(routes!(template))
        .routes(routes!(get_script, put_script, delete_script))
        .routes(routes!(check))
        .routes(routes!(enable))
        .routes(routes!(disable))
        .routes(routes!(code))
}

/// The kept Auto Assembler scripts and whether each is enabled.
///
/// `error` is the last failed check, enable or disable while the text is unchanged;
/// `writes` and `symbols` are those of an enabled script. The same list as `/api/ct/scripts`.
#[utoipa::path(
    get,
    path = "/scripts",
    responses((status = 200, body = Vec<crate::engine::ScriptView>))
)]
async fn list(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| Ok(e.scripts())).await?))
}

#[derive(serde::Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct At {
    /// As the memory viewer takes it: `0x...`, `module+offset`, `$var`.
    address: String,
}

/// A code-cave script at an instruction ("New script here"), not saved.
///
/// Returns a free script name and the text. `400` where a catcher could not hook (a branch
/// into the replaced bytes, a system call, unreadable code), where a catcher or an enabled
/// script patched the code, or in a 32-bit game.
#[utoipa::path(
    get,
    path = "/scripts/template",
    params(At),
    responses((status = 200, body = crate::engine::Template))
)]
async fn template(State(app): State<App>, Query(q): Query<At>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.script_template(&q.address)).await?))
}

/// A script's text, as plain text.
#[utoipa::path(
    get,
    path = "/scripts/{name}",
    params(("name" = String, Path, description = "The script's name.")),
    responses((status = 200, body = String, content_type = "text/plain"))
)]
async fn get_script(State(app): State<App>, UrlPath(name): UrlPath<String>) -> ApiResult<String> {
    app.run(move |e| e.script(&name)).await
}

/// Stores a script; the text is the body.
///
/// At most 32 KB, at most 64 scripts. `409` while the script is enabled.
#[utoipa::path(
    put,
    path = "/scripts/{name}",
    params(("name" = String, Path, description = "The script's name.")),
    request_body(content = String, content_type = "text/plain"),
    responses((status = 204, description = "Stored"))
)]
async fn put_script(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
    body: String,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.put_script(&name, body))
        .await
        .map(no_content)
}

/// Deletes a script.
///
/// `409` while it is enabled.
#[utoipa::path(
    delete,
    path = "/scripts/{name}",
    params(("name" = String, Path, description = "The script's name.")),
    responses((status = 204, description = "Deleted"))
)]
async fn delete_script(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.delete_script(&name))
        .await
        .map(no_content)
}

/// What enabling would do, without writing anything.
///
/// Returns the planned allocations, the writes with their disassembly before and after, and
/// the symbols. `400` with `line N: ...` on a mistake in the script.
#[utoipa::path(
    post,
    path = "/scripts/{name}/check",
    params(("name" = String, Path, description = "The script's name.")),
    responses((status = 200, body = crate::engine::CheckResult))
)]
async fn check(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.check_script(&name)).await?))
}

/// Runs `[ENABLE]` in the game.
///
/// `400` with `line N: ...` and nothing written on a failure. Enabling an enabled script does
/// nothing. `409 busy` while a job runs, `409 conflict` while the game is paused; at most 16
/// enabled; 64-bit games only.
#[utoipa::path(
    post,
    path = "/scripts/{name}/enable",
    params(("name" = String, Path, description = "The script's name.")),
    responses((status = 204, description = "Enabled"))
)]
async fn enable(State(app): State<App>, UrlPath(name): UrlPath<String>) -> ApiResult<StatusCode> {
    app.run(move |e| e.enable_script(&name))
        .await
        .map(no_content)
}

/// An enabled script's writes, disassembled (Show code).
///
/// `404` while the script is not enabled. Not part of the polled list.
#[utoipa::path(
    get,
    path = "/scripts/{name}/code",
    params(("name" = String, Path, description = "The script's name.")),
    responses((status = 200, body = Vec<crate::engine::CodeView>))
)]
async fn code(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.script_code(&name)).await?))
}

/// Runs `[DISABLE]`, or puts the original bytes back.
///
/// Disabling a disabled script does nothing. `409 busy` while a job runs, `409 conflict`
/// while the game is paused.
#[utoipa::path(
    post,
    path = "/scripts/{name}/disable",
    params(("name" = String, Path, description = "The script's name.")),
    responses((status = 204, description = "Disabled"))
)]
async fn disable(State(app): State<App>, UrlPath(name): UrlPath<String>) -> ApiResult<StatusCode> {
    app.run(move |e| e.disable_script(&name))
        .await
        .map(no_content)
}
