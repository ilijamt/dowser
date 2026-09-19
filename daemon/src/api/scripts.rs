//! Feature `scripts`: Auto Assembler scripts. The same list as `/api/ct/scripts` (a
//! table's scripts are scripts); checked, enabled and disabled here.

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};

use super::{ApiResult, App, no_content};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/scripts", get(list))
        // A static segment wins over `{name}` in axum's router.
        .route("/scripts/template", get(template))
        .route(
            "/scripts/{name}",
            get(get_script).put(put_script).delete(delete_script),
        )
        .route("/scripts/{name}/check", post(check))
        .route("/scripts/{name}/enable", post(enable))
        .route("/scripts/{name}/disable", post(disable))
        .route("/scripts/{name}/code", get(code))
}

async fn list(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| Ok(e.scripts())).await?))
}

#[derive(serde::Deserialize)]
struct At {
    address: String,
}

/// `{name, script}`: a code-cave script at an instruction, not saved.
async fn template(State(app): State<App>, Query(q): Query<At>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.script_template(&q.address)).await?))
}

/// The script's text, as plain text.
async fn get_script(State(app): State<App>, UrlPath(name): UrlPath<String>) -> ApiResult<String> {
    app.run(move |e| e.script(&name)).await
}

/// The script's text is the body.
async fn put_script(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
    body: String,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.put_script(&name, body))
        .await
        .map(no_content)
}

async fn delete_script(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.delete_script(&name))
        .await
        .map(no_content)
}

/// What enabling would do, without writing anything.
async fn check(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.check_script(&name)).await?))
}

/// Runs `[ENABLE]` in the game.
async fn enable(State(app): State<App>, UrlPath(name): UrlPath<String>) -> ApiResult<StatusCode> {
    app.run(move |e| e.enable_script(&name))
        .await
        .map(no_content)
}

/// An enabled script's writes, disassembled (Show code); not in the polled list.
async fn code(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.script_code(&name)).await?))
}

/// Runs `[DISABLE]`, or puts the original bytes back.
async fn disable(State(app): State<App>, UrlPath(name): UrlPath<String>) -> ApiResult<StatusCode> {
    app.run(move |e| e.disable_script(&name))
        .await
        .map(no_content)
}
