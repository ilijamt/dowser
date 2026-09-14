//! Feature `pointers`: pointer scans, rescans and pointer tabs.

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;

use super::{ApiResult, App, Body, Name, TabQuery, accepted, created, default_limit, no_content};
use crate::engine;
use crate::pointers;
use crate::value::ValueType;

pub fn routes() -> Router<App> {
    Router::new()
        .route(
            "/pointers",
            get(pointer_paths)
                .post(start_pointers)
                .delete(clear_pointers),
        )
        .route("/pointers/rescan", post(rescan_pointers))
        .route("/pointers/targets", get(pointer_targets))
        .route("/pointer-tabs", post(add_pointer_tab))
        .route(
            "/pointer-tabs/{id}",
            delete(delete_pointer_tab).patch(rename_pointer_tab),
        )
}

#[derive(Deserialize)]
struct PointerScan {
    address: String,
    #[serde(flatten)]
    options: pointers::Options,
}

async fn start_pointers(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(b): Body<PointerScan>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.start_pointer_scan(q.tab, &b.address, b.options))
        .await
        .map(accepted)
}

/// `PageQuery` plus `type`. Not `#[serde(flatten)]`: query strings are untyped, and
/// flattened numbers do not parse from them.
#[derive(Deserialize)]
struct PathQuery {
    tab: Option<u32>,
    #[serde(default)]
    offset: u64,
    #[serde(default = "default_limit")]
    limit: usize,
    /// Reads each path's value as this type.
    #[serde(rename = "type")]
    ty: Option<ValueType>,
}

async fn pointer_paths(
    State(app): State<App>,
    Query(q): Query<PathQuery>,
) -> ApiResult<impl IntoResponse> {
    let limit = q.limit.min(1000);
    Ok(Json(
        app.run(move |e| e.pointer_paths(q.tab, q.offset, limit, q.ty))
            .await?,
    ))
}

async fn rescan_pointers(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(by): Body<engine::RescanBy>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.start_pointer_rescan(q.tab, by))
        .await
        .map(accepted)
}

async fn clear_pointers(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.clear_pointers(q.tab))
        .await
        .map(no_content)
}

async fn rename_pointer_tab(
    State(app): State<App>,
    UrlPath(id): UrlPath<u32>,
    Body(b): Body<Name>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.rename_pointer_tab(id, &b.name))
        .await
        .map(no_content)
}

async fn add_pointer_tab(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    app.run(|e| e.add_pointer_tab()).await.map(created)
}

async fn delete_pointer_tab(
    State(app): State<App>,
    UrlPath(id): UrlPath<u32>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.delete_pointer_tab(id))
        .await
        .map(no_content)
}

#[derive(Deserialize)]
struct TargetQuery {
    tab: Option<u32>,
    #[serde(default = "default_targets")]
    limit: usize,
}

fn default_targets() -> usize {
    20
}

async fn pointer_targets(
    State(app): State<App>,
    Query(q): Query<TargetQuery>,
) -> ApiResult<impl IntoResponse> {
    let limit = q.limit.min(100);
    Ok(Json(
        app.run(move |e| e.pointer_targets(q.tab, limit)).await?,
    ))
}
