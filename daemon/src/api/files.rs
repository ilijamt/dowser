//! Feature `files`: saved address lists and, with `pointers` on too, saved pointer lists,
//! in the data folder.

use axum::extract::{DefaultBodyLimit, Path as UrlPath, Query, State};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{MethodRouter, delete, get, post};
use axum::{Json, Router};

use super::{ApiResult, App, Body, Name, TabQuery, no_content};
use crate::engine::saved::Kind;

/// Largest upload: a full pointer list (1 M paths of about 50 bytes).
const UPLOAD_LIMIT: usize = 96 << 20;

/// Address lists.
pub fn routes() -> Router<App> {
    kind_routes(Kind::Watch, post(save_watch), post(load_watch))
}

/// Pointer lists.
pub fn pointer_routes() -> Router<App> {
    kind_routes(Kind::Pointers, post(save_pointers), post(load_pointers))
        .route("/pointers/compare", post(compare_pointers))
}

/// Keeps a pointer tab's paths that are also in a saved pointer list.
async fn compare_pointers(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(b): Body<Name>,
) -> ApiResult<impl IntoResponse> {
    let kept = app.run(move |e| e.compare_pointers(q.tab, &b.name)).await?;
    Ok(Json(serde_json::json!({ "kept": kept })))
}

/// `/files/<kind>`: list (GET) and `save`, `/load`, then delete, download and upload of
/// one list.
fn kind_routes(kind: Kind, save: MethodRouter<App>, load: MethodRouter<App>) -> Router<App> {
    let base = format!("/files/{}", kind.folder());
    Router::new()
        .route(
            &base,
            save.get(move |State(app): State<App>| list_files(app, kind)),
        )
        .route(&format!("{base}/load"), load)
        .route(
            &format!("{base}/{{name}}"),
            delete(
                move |State(app): State<App>, UrlPath(name): UrlPath<String>| {
                    delete_file(app, kind, name)
                },
            ),
        )
        .route(
            &format!("{base}/{{name}}/content"),
            get(
                move |State(app): State<App>, UrlPath(name): UrlPath<String>| {
                    download(app, kind, name)
                },
            )
            .put(
                move |State(app): State<App>,
                      UrlPath(name): UrlPath<String>,
                      body: axum::body::Bytes| upload(app, kind, name, body),
            )
            .layer(DefaultBodyLimit::max(UPLOAD_LIMIT)),
        )
}

async fn list_files(app: App, kind: Kind) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.list_saved(kind)).await?))
}

async fn save_watch(State(app): State<App>, Body(b): Body<Name>) -> ApiResult<StatusCode> {
    app.run(move |e| e.save_watch(&b.name))
        .await
        .map(no_content)
}

/// Saves pointer tab `?tab=`'s paths.
async fn save_pointers(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(b): Body<Name>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.save_pointers(q.tab, &b.name))
        .await
        .map(no_content)
}

/// Replaces the address list: `{loaded}`.
async fn load_watch(State(app): State<App>, Body(b): Body<Name>) -> ApiResult<impl IntoResponse> {
    let n = app.run(move |e| e.load_watch(&b.name)).await?;
    Ok(Json(serde_json::json!({ "loaded": n })))
}

/// Replaces pointer tab `?tab=`'s paths.
async fn load_pointers(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(b): Body<Name>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.load_pointers(q.tab, &b.name))
        .await
        .map(no_content)
}

async fn delete_file(app: App, kind: Kind, name: String) -> ApiResult<StatusCode> {
    app.run(move |e| e.delete_saved_file(kind, &name))
        .await
        .map(no_content)
}

async fn download(app: App, kind: Kind, name: String) -> ApiResult<impl IntoResponse> {
    let n = name.clone();
    let (bytes, game) = app.run(move |e| e.read_saved(kind, &n)).await?;
    // The name passed check_name, so it needs no quoting beyond the quotes.
    let disposition = format!("attachment; filename=\"{}\"", kind.file_name(&game, &name));
    Ok((
        [
            (header::CONTENT_TYPE, kind.content_type().to_string()),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        bytes,
    ))
}

async fn upload(
    app: App,
    kind: Kind,
    name: String,
    body: axum::body::Bytes,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.upload_saved(kind, &name, &body))
        .await
        .map(no_content)
}
