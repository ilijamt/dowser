//! Feature `pointers`: pointer scans, rescans and pointer tabs.

use axum::Json;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{ApiResult, App, Body, Name, Paging, TabQuery, accepted, created, no_content};
use crate::engine;
use crate::pointers;
use crate::value::ValueType;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(pointer_paths, start_pointers, clear_pointers))
        .routes(routes!(rescan_pointers))
        .routes(routes!(pointer_targets))
        .routes(routes!(add_pointer_tab))
        .routes(routes!(delete_pointer_tab, rename_pointer_tab))
}

#[derive(Deserialize, ToSchema)]
struct PointerScan {
    address: String,
    #[serde(flatten)]
    options: pointers::Options,
}

/// Starts a pointer scan for an address.
///
/// Runs in the background (poll status; `job.kind` is `pointers`). `address` is read as
/// `/api/write` takes it. Options bound the search: `maxDepth` (default 5, at most 10),
/// `maxOffset` (default 0x1000), `maxResults` (default 100 000, at most 1 M), `module`,
/// `negative` and `aligned`.
#[utoipa::path(
    post,
    path = "/pointers",
    params(super::TabQuery),
    request_body = PointerScan,
    responses((status = 202, description = "The scan started"))
)]
async fn start_pointers(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(b): Body<PointerScan>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.start_pointer_scan(q.tab, &b.address, b.options))
        .await
        .map(accepted)
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct PathQuery {
    tab: Option<u32>,
    /// Reads each path's value as this type.
    #[serde(rename = "type")]
    ty: Option<ValueType>,
}

/// Lists a page of the tab's pointer paths, resolved now.
///
/// `limit` defaults to 100, at most 1000. `type` reads each path's value as that type.
/// `409` while the pointer scan runs.
#[utoipa::path(
    get,
    path = "/pointers",
    params(PathQuery, super::Paging),
    responses((status = 200, body = engine::Page<engine::PathItem>))
)]
async fn pointer_paths(
    State(app): State<App>,
    Query(q): Query<PathQuery>,
    Query(p): Query<Paging>,
) -> ApiResult<impl IntoResponse> {
    let limit = p.limit(100, 1000);
    Ok(Json(
        app.run(move |e| e.pointer_paths(q.tab, p.offset, limit, q.ty))
            .await?,
    ))
}

/// Keeps only the pointer paths that lead to an address or value now.
///
/// Body is `{address, seconds?}` or `{type, value}`. `address` is resolved once when the
/// rescan starts. `seconds` (1 to 300) keeps checking about once a second for that long and
/// drops every path that misses once. Runs in the background.
#[utoipa::path(
    post,
    path = "/pointers/rescan",
    params(super::TabQuery),
    request_body = engine::RescanBy,
    responses((status = 202, description = "The rescan started"))
)]
async fn rescan_pointers(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(by): Body<engine::RescanBy>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.start_pointer_rescan(q.tab, by))
        .await
        .map(accepted)
}

/// Drops the tab's pointer paths.
#[utoipa::path(
    delete,
    path = "/pointers",
    params(super::TabQuery),
    responses((status = 204, description = "Done"))
)]
async fn clear_pointers(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.clear_pointers(q.tab))
        .await
        .map(no_content)
}

/// Labels a pointer tab.
///
/// At most 32 characters; empty for the default name.
#[utoipa::path(
    patch,
    path = "/pointer-tabs/{id}",
    params(("id" = u32, Path, description = "The pointer tab's id.")),
    request_body = Name,
    responses((status = 204, description = "Done"))
)]
async fn rename_pointer_tab(
    State(app): State<App>,
    UrlPath(id): UrlPath<u32>,
    Body(b): Body<Name>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.rename_pointer_tab(id, &b.name))
        .await
        .map(no_content)
}

/// Opens a new pointer tab (at most 8).
#[utoipa::path(
    post,
    path = "/pointer-tabs",
    responses((status = 201, body = super::Created))
)]
async fn add_pointer_tab(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    app.run(|e| e.add_pointer_tab()).await.map(created)
}

/// Closes a pointer tab.
///
/// `400` for the last one.
#[utoipa::path(
    delete,
    path = "/pointer-tabs/{id}",
    params(("id" = u32, Path, description = "The pointer tab's id.")),
    responses((status = 204, description = "Done"))
)]
async fn delete_pointer_tab(
    State(app): State<App>,
    UrlPath(id): UrlPath<u32>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.delete_pointer_tab(id))
        .await
        .map(no_content)
}

/// Counts where the tab's paths lead now.
///
/// Resolves every path and counts them per final address, most paths first. `limit` defaults
/// to 20, at most 100.
#[utoipa::path(
    get,
    path = "/pointers/targets",
    params(super::TabQuery, super::Paging),
    responses((status = 200, body = engine::Targets))
)]
async fn pointer_targets(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Query(p): Query<Paging>,
) -> ApiResult<impl IntoResponse> {
    let limit = p.limit(20, 100);
    Ok(Json(
        app.run(move |e| e.pointer_targets(q.tab, p.offset, limit))
            .await?,
    ))
}
