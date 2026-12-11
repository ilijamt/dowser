//! The knowledge base: a game's notes (`files`) and the shared repository (`repo`).

use axum::Json;
#[cfg(feature = "repo")]
use axum::extract::Query;
use axum::extract::State;
use axum::response::IntoResponse;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{ApiResult, App, Body};
use crate::engine::knowledge::Notes;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(notes, set_notes))
}

/// The attached game's notes.
///
/// `fingerprint` is the running game's version and `written` the one the notes were saved
/// with; `stale` when they differ. `platform` lists the tags that apply here, `writtenOn`
/// those the notes were saved on.
#[utoipa::path(get, path = "/notes", responses((status = 200, body = Notes)))]
async fn notes(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| e.notes()).await?))
}

#[derive(serde::Deserialize, ToSchema)]
struct Text {
    /// The notes, at most 48 KB; empty removes them.
    text: String,
}

/// Replaces the attached game's notes.
///
/// Answers the notes as `GET /api/notes` does.
#[utoipa::path(put, path = "/notes", request_body = Text, responses((status = 200, body = Notes)))]
async fn set_notes(State(app): State<App>, Body(b): Body<Text>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.set_notes(&b.text)).await?))
}

#[cfg(feature = "repo")]
pub fn repo_routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(repos))
        .routes(routes!(repo_status))
        .routes(routes!(repo_games))
        .routes(routes!(download))
        .routes(routes!(upload))
}

/// `?repo=owner/name`: which shared repository; the first one without it.
#[cfg(feature = "repo")]
#[derive(serde::Deserialize, Default, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(default)]
struct Which {
    /// The repository as `owner/name`, case ignored; the default one without it.
    repo: Option<String>,
}

/// The shared repositories, the default first.
#[cfg(feature = "repo")]
#[utoipa::path(get, path = "/repos",
    responses((status = 200, body = Vec<crate::engine::knowledge::RepoInfo>)))]
async fn repos(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| Ok(e.repos())).await?))
}

/// The attached game's pack here and in the shared repository.
///
/// Each file is `same`, `differs`, `local` (only here) or `remote` (only in the
/// repository).
#[cfg(feature = "repo")]
#[utoipa::path(get, path = "/repo", params(Which),
    responses((status = 200, body = crate::engine::knowledge::RepoStatus)))]
async fn repo_status(
    State(app): State<App>,
    Query(q): Query<Which>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(
        app.run(move |e| e.repo_status(q.repo.as_deref())).await?,
    ))
}

/// Every game the repository has a pack for.
#[cfg(feature = "repo")]
#[utoipa::path(get, path = "/repo/games", params(Which),
    responses((status = 200, body = Vec<crate::engine::knowledge::RepoGame>)))]
async fn repo_games(
    State(app): State<App>,
    Query(q): Query<Which>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(
        app.run(move |e| e.repo_games(q.repo.as_deref())).await?,
    ))
}

#[cfg(feature = "repo")]
#[derive(serde::Deserialize, Default, ToSchema)]
#[serde(default)]
struct Download {
    /// The files to fetch; every file of this game without it.
    files: Option<Vec<String>>,
    /// Replace a file that differs here; without it such a file is `kept`.
    overwrite: bool,
}

/// Downloads the repository's files of this game.
///
/// Each is checked as a load; one that differs here is `kept` unless `overwrite`.
#[cfg(feature = "repo")]
#[utoipa::path(post, path = "/repo/download", params(Which), request_body = Download,
    responses((status = 200, body = crate::engine::knowledge::Downloaded)))]
async fn download(
    State(app): State<App>,
    Query(q): Query<Which>,
    Body(b): Body<Download>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(
        app.run(move |e| e.repo_download(q.repo.as_deref(), b.files.as_deref(), b.overwrite))
            .await?,
    ))
}

#[cfg(feature = "repo")]
#[derive(serde::Deserialize, Default, ToSchema)]
#[serde(default)]
struct Upload {
    /// The files to upload; every one that differs from the repository's without it.
    files: Option<Vec<String>>,
    /// The pull request's message.
    message: Option<String>,
}

/// Opens a pull request with this game's files.
///
/// With the notes goes this game's `pack.json`: the version they were written for.
///
/// `400` without a repository token or with nothing to upload.
#[cfg(feature = "repo")]
#[utoipa::path(post, path = "/repo/upload", params(Which), request_body = Upload,
    responses((status = 200, body = crate::engine::knowledge::Uploaded)))]
async fn upload(
    State(app): State<App>,
    Query(q): Query<Which>,
    Body(b): Body<Upload>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(
        app.run(move |e| {
            e.repo_upload(q.repo.as_deref(), b.files.as_deref(), b.message.as_deref())
        })
        .await?,
    ))
}
