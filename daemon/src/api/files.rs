//! Feature `files`: saved address lists, saved results and, with `pointers` on too, saved
//! pointer lists, in the data folder.

use axum::Json;
use axum::body::HttpBody;
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use tower::ServiceExt;
use tower_http::services::ServeFile;

use super::{ApiResult, App, Body, Name, TabQuery, accepted, no_content};
use crate::engine::saved::Kind;

/// Address lists, saved results, and Cheat Engine tables in and out of the address list.
pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list_watch, save_watch))
        .routes(routes!(load_watch))
        .routes(routes!(delete_watch))
        .routes(routes!(download_watch, upload_watch))
        .merge(
            OpenApiRouter::new()
                .routes(routes!(import_ct))
                .layer(DefaultBodyLimit::max(crate::ct::MAX_SIZE)),
        )
        .routes(routes!(export_ct))
        .routes(routes!(ct_scripts, clear_ct_scripts))
        .routes(routes!(list_scans, save_scan))
        .routes(routes!(load_scan))
        .routes(routes!(delete_scan))
        .routes(routes!(download_scan, upload_scan))
}

/// Pointer lists.
pub fn pointer_routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list_pointers, save_pointers))
        .routes(routes!(load_pointers))
        .routes(routes!(delete_pointers))
        .routes(routes!(download_pointers, upload_pointers))
        .routes(routes!(compare_pointers))
}

/// What loading a saved address list did.
#[derive(Serialize, ToSchema)]
struct Loaded {
    /// How many entries the address list now has.
    loaded: usize,
}

#[derive(Serialize, ToSchema)]
struct Kept {
    /// How many paths were kept.
    kept: u64,
}

/// Lists, deletes, downloads and uploads the saved files of one kind, each its own
/// documented handler since the paths are fixed strings.
macro_rules! file_handlers {
    ($kind:expr, $list:ident, $delete:ident, $download:ident, $upload:ident,
     $base:literal, $list_doc:literal, $delete_doc:literal, $download_doc:literal,
     $upload_doc:literal) => {
        #[doc = $list_doc]
        #[utoipa::path(get, path = $base, responses((status = 200, body = Vec<crate::files::FileInfo>)))]
        async fn $list(State(app): State<App>) -> ApiResult<impl IntoResponse> {
            list_files(app, $kind).await
        }

        #[doc = $delete_doc]
        #[utoipa::path(
            delete,
            path = concat!($base, "/{name}"),
            params(("name" = String, Path, description = "The saved list's name.")),
            responses((status = 204, description = "Deleted"))
        )]
        async fn $delete(
            State(app): State<App>,
            axum::extract::Path(name): axum::extract::Path<String>,
        ) -> ApiResult<StatusCode> {
            delete_file(app, $kind, name).await
        }

        #[doc = $download_doc]
        #[utoipa::path(
            get,
            path = concat!($base, "/{name}/content"),
            params(("name" = String, Path, description = "The saved list's name.")),
            responses((status = 200, content_type = "application/octet-stream", body = Vec<u8>))
        )]
        async fn $download(
            State(app): State<App>,
            axum::extract::Path(name): axum::extract::Path<String>,
        ) -> ApiResult<Response> {
            download(app, $kind, name).await
        }

        #[doc = $upload_doc]
        #[utoipa::path(
            put,
            path = concat!($base, "/{name}/content"),
            params(("name" = String, Path, description = "The saved list's name.")),
            request_body(content = Vec<u8>, content_type = "application/octet-stream"),
            responses((status = 204, description = "Stored"))
        )]
        async fn $upload(
            State(app): State<App>,
            axum::extract::Path(name): axum::extract::Path<String>,
            body: axum::body::Body,
        ) -> ApiResult<StatusCode> {
            upload(app, $kind, name, body).await
        }
    };
}

file_handlers!(
    Kind::Watch,
    list_watch,
    delete_watch,
    download_watch,
    upload_watch,
    "/files/watch",
    "Lists the saved address lists of the attached game.\n\nNeeds `--data`; each item is `{name, size, modified}`, `modified` in seconds since 1970. `409` (`not_attached`) with nothing attached.",
    "Deletes a saved address list.",
    "Downloads a saved address list (`.json`).\n\nThe raw file, streamed, named `<game> <name>.<ext>`.",
    "Uploads a saved address list (`.json`).\n\nThe raw file, streamed; it is checked like a load before it is kept, and replaces one with the same name."
);
file_handlers!(
    Kind::Scans,
    list_scans,
    delete_scan,
    download_scan,
    upload_scan,
    "/files/scans",
    "Lists the saved search results of the attached game.\n\nNeeds `--data`; each item is `{name, size, modified}`, `modified` in seconds since 1970. `409` (`not_attached`) with nothing attached.",
    "Deletes a saved search result file.",
    "Downloads a saved search result file (`.scan`).\n\nThe raw file, streamed, named `<game> <name>.<ext>`.",
    "Uploads a saved search result file (`.scan`).\n\nThe raw file, streamed; it is checked like a load before it is kept, and replaces one with the same name."
);
file_handlers!(
    Kind::Pointers,
    list_pointers,
    delete_pointers,
    download_pointers,
    upload_pointers,
    "/files/pointers",
    "Lists the saved pointer lists of the attached game.\n\nNeeds `--data`; each item is `{name, size, modified}`, `modified` in seconds since 1970. `409` (`not_attached`) with nothing attached.",
    "Deletes a saved pointer list.",
    "Downloads a saved pointer list (`.txt`).\n\nThe raw file, streamed, named `<game> <name>.<ext>`.",
    "Uploads a saved pointer list (`.txt`).\n\nThe raw file, streamed; it is checked like a load before it is kept, and replaces one with the same name."
);

/// Saves the address list.
///
/// Keeps the entries, variables, presets, structures and scripts under the name. Needs
/// `--data`.
#[utoipa::path(
    post,
    path = "/files/watch",
    request_body = Name,
    responses((status = 204, description = "Saved"))
)]
async fn save_watch(State(app): State<App>, Body(b): Body<Name>) -> ApiResult<StatusCode> {
    app.run(move |e| e.save_watch(&b.name))
        .await
        .map(no_content)
}

/// Replaces the address list with a saved one.
///
/// Loading never freezes or installs anything. `409` while a script is enabled.
#[utoipa::path(
    post,
    path = "/files/watch/load",
    request_body = Name,
    responses((status = 200, body = Loaded))
)]
async fn load_watch(State(app): State<App>, Body(b): Body<Name>) -> ApiResult<impl IntoResponse> {
    let n = app.run(move |e| e.load_watch(&b.name)).await?;
    Ok(Json(Loaded { loaded: n }))
}

/// Saves search tab `?tab=`'s results, as a job.
///
/// Answers `202`; status `file` then tells how it ended. `409` while a job runs.
#[utoipa::path(
    post,
    path = "/files/scans",
    params(TabQuery),
    request_body = Name,
    responses((status = 202, description = "The save runs in the background"))
)]
async fn save_scan(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(b): Body<Name>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.save_scan_file(q.tab, &b.name))
        .await
        .map(accepted)
}

/// Replaces search tab `?tab=`'s results with a saved file, as a job.
///
/// Answers `202`; status `file` then gives what was kept and dropped. `404` for a missing
/// file, `409` while a job runs.
#[utoipa::path(
    post,
    path = "/files/scans/load",
    params(TabQuery),
    request_body = Name,
    responses((status = 202, description = "The load runs in the background"))
)]
async fn load_scan(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(b): Body<Name>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.load_scan_file(q.tab, &b.name))
        .await
        .map(accepted)
}

/// Saves pointer tab `?tab=`'s paths.
#[utoipa::path(
    post,
    path = "/files/pointers",
    params(TabQuery),
    request_body = Name,
    responses((status = 204, description = "Saved"))
)]
async fn save_pointers(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(b): Body<Name>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.save_pointers(q.tab, &b.name))
        .await
        .map(no_content)
}

/// Replaces pointer tab `?tab=`'s paths with a saved list.
#[utoipa::path(
    post,
    path = "/files/pointers/load",
    params(TabQuery),
    request_body = Name,
    responses((status = 204, description = "Loaded"))
)]
async fn load_pointers(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(b): Body<Name>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.load_pointers(q.tab, &b.name))
        .await
        .map(no_content)
}

/// Keeps a pointer tab's paths that are also in a saved pointer list.
///
/// Same base and offsets; counts as a rescan and reads no memory.
#[utoipa::path(
    post,
    path = "/pointers/compare",
    params(TabQuery),
    request_body = Name,
    responses((status = 200, body = Kept))
)]
async fn compare_pointers(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(b): Body<Name>,
) -> ApiResult<impl IntoResponse> {
    let kept = app.run(move |e| e.compare_pointers(q.tab, &b.name)).await?;
    Ok(Json(Kept { kept }))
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

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct ImportQuery {
    /// `replace` (default) swaps the address list's entries and scripts; `append` adds.
    #[serde(default)]
    #[param(inline)]
    mode: ImportMode,
}

#[derive(Deserialize, Default, PartialEq, ToSchema)]
#[serde(rename_all = "lowercase")]
enum ImportMode {
    #[default]
    Replace,
    Append,
}

/// Imports a Cheat Engine table into the address list.
///
/// The body is the raw .CT file (XML, up to 16 MB). Its Auto Assembler scripts are kept as
/// text and never enabled; nothing freezes. `replace` is `409` while a script is enabled.
#[utoipa::path(
    post,
    path = "/ct/import",
    params(ImportQuery),
    request_body(content = String, content_type = "application/xml"),
    responses((status = 200, body = crate::ct::Report))
)]
async fn import_ct(
    State(app): State<App>,
    Query(q): Query<ImportQuery>,
    body: axum::body::Bytes,
) -> ApiResult<impl IntoResponse> {
    let append = q.mode == ImportMode::Append;
    Ok(Json(app.run(move |e| e.import_ct(&body, append)).await?))
}

/// The address list as a Cheat Engine table.
///
/// `content` is the table's XML, `name` its file name (`<game>.CT`).
#[utoipa::path(
    get,
    path = "/ct/export",
    responses((status = 200, body = crate::engine::CtExport))
)]
async fn export_ct(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| e.export_ct()).await?))
}

/// The kept Auto Assembler scripts, also those of imported tables.
///
/// The same list as `/scripts`.
#[utoipa::path(
    get,
    path = "/ct/scripts",
    responses((status = 200, body = Vec<crate::ct::Script>))
)]
async fn ct_scripts(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| Ok(e.ct_scripts())).await?))
}

/// Deletes every kept script.
///
/// `409` while one is enabled.
#[utoipa::path(
    delete,
    path = "/ct/scripts",
    responses((status = 204, description = "Deleted"))
)]
async fn clear_ct_scripts(State(app): State<App>) -> ApiResult<StatusCode> {
    app.run(|e| e.clear_ct_scripts()).await.map(no_content)
}

async fn list_files(app: App, kind: Kind) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.list_saved(kind)).await?))
}

async fn delete_file(app: App, kind: Kind, name: String) -> ApiResult<StatusCode> {
    app.run(move |e| e.delete_saved_file(kind, &name))
        .await
        .map(no_content)
}
