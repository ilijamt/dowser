//! Feature `files`: saved address lists, saved results and, with `pointers` on too, saved
//! pointer lists, in the data folder.

use axum::body::HttpBody;
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;

use tower::ServiceExt;
use tower_http::services::ServeFile;

use super::{ApiResult, App, Body, Name, TabQuery, accepted, no_content};
use crate::engine::saved::Kind;

/// Address lists, saved results, and Cheat Engine tables in and out of the address list.
pub fn routes() -> Router<App> {
    kind_routes(Kind::Watch, post(save_watch), post(load_watch))
        .route(
            "/ct/import",
            post(import_ct).layer(DefaultBodyLimit::max(crate::ct::MAX_SIZE)),
        )
        .route("/ct/export", get(export_ct))
        .route("/ct/scripts", get(ct_scripts).delete(clear_ct_scripts))
        .merge(kind_routes(Kind::Scans, post(save_scan), post(load_scan)))
}

/// Saves search tab `?tab=`'s results, as a job: `202`, then status `file`.
async fn save_scan(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(b): Body<Name>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.save_scan_file(q.tab, &b.name))
        .await
        .map(accepted)
}

/// Replaces search tab `?tab=`'s results, as a job: `202`, then status `file` with what
/// was kept and dropped.
async fn load_scan(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(b): Body<Name>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.load_scan_file(q.tab, &b.name))
        .await
        .map(accepted)
}

/// Streams a saved file to the client.
async fn download(app: App, kind: Kind, name: String) -> ApiResult<Response> {
    let n = name.clone();
    let (path, game) = app.run(move |e| e.saved_file(kind, &n)).await?;
    let req = axum::http::Request::new(axum::body::Body::empty());
    let mut res = ServeFile::new(path)
        .oneshot(req)
        .await
        .unwrap_or_else(|e| match e {})
        .map(axum::body::Body::new);
    // The name passed check_name, so it needs no quoting beyond the quotes.
    let disposition = format!("attachment; filename=\"{}\"", kind.file_name(&game, &name));
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(kind.content_type()),
    );
    if let Ok(v) = HeaderValue::from_str(&disposition) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    Ok(res)
}

/// Streams the body to the engine, which writes it as it arrives and checks it before
/// keeping it.
async fn upload(
    app: App,
    kind: Kind,
    name: String,
    mut body: axum::body::Body,
) -> ApiResult<StatusCode> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<std::io::Result<axum::body::Bytes>>(16);
    let store = app
        .run(move |e| e.upload_saved(kind, &name, std::iter::from_fn(move || rx.blocking_recv())));
    let feed = async move {
        while let Some(frame) =
            std::future::poll_fn(|cx| std::pin::Pin::new(&mut body).poll_frame(cx)).await
        {
            let item = match frame {
                Ok(f) => match f.into_data() {
                    Ok(d) => Ok(d),
                    Err(_) => continue,
                },
                Err(e) => Err(std::io::Error::other(e)),
            };
            let failed = item.is_err();
            // A closed channel: the engine refused already.
            if tx.send(item).await.is_err() || failed {
                break;
            }
        }
    };
    let (res, ()) = tokio::join!(store, feed);
    res.map(no_content)
}
#[derive(Deserialize)]
struct ImportQuery {
    #[serde(default)]
    mode: ImportMode,
}

#[derive(Deserialize, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
enum ImportMode {
    #[default]
    Replace,
    Append,
}

/// A Cheat Engine table (the raw file) into the address list: the report. Its scripts
/// are kept as text and never run.
async fn import_ct(
    State(app): State<App>,
    Query(q): Query<ImportQuery>,
    body: axum::body::Bytes,
) -> ApiResult<impl IntoResponse> {
    let append = q.mode == ImportMode::Append;
    Ok(Json(app.run(move |e| e.import_ct(&body, append)).await?))
}

/// The address list as a Cheat Engine table: `{name, content, report}`.
async fn export_ct(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| e.export_ct()).await?))
}

async fn ct_scripts(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| Ok(e.ct_scripts())).await?))
}

async fn clear_ct_scripts(State(app): State<App>) -> ApiResult<StatusCode> {
    app.run(|e| {
        e.clear_ct_scripts();
        Ok(())
    })
    .await
    .map(no_content)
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
/// one file. Content is streamed both ways, since a results file can be gigabytes;
/// `Kind::upload_limit` bounds an upload.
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
                      body: axum::body::Body| upload(app, kind, name, body),
            ),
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
