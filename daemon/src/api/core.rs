//! Routes every daemon has: processes, attach, value scans and search tabs, writes, the
//! watch list and variables.

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use serde::Deserialize;

use super::{ApiResult, App, Body, Name, Paging, TabQuery, accepted, created, no_content};
use crate::engine::{self, WatchPatch};
use crate::scan;
use crate::value::ValueType;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/status", get(status))
        .route("/processes", get(processes))
        .route("/modules", get(modules))
        .route("/attach", post(attach))
        .route("/scan", post(start_scan))
        .route("/stop", post(stop))
        .route("/reset", post(reset))
        .route("/undo", post(undo))
        .route("/pause", post(pause))
        .route("/kill", post(kill))
        .route("/tabs", post(add_tab))
        .route("/tabs/{id}", delete(delete_tab).patch(rename_tab))
        .route("/saved", post(save_scan))
        .route("/saved/{name}", delete(delete_saved))
        .route("/detach", post(detach))
        .route("/results", get(results))
        .route("/write", post(write))
        .route("/write-all", post(write_all))
        .route("/watch", get(watch_list).post(watch_add))
        .route("/watch/order", post(watch_order))
        .route("/watch/{id}", patch(watch_patch).delete(watch_delete))
        .route("/vars", get(vars_list))
        .route("/vars/{name}", put(var_set).delete(var_delete))
}

async fn status(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| Ok(e.status())).await?))
}

async fn add_tab(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    app.run(|e| e.add_tab()).await.map(created)
}

async fn delete_tab(State(app): State<App>, UrlPath(id): UrlPath<u32>) -> ApiResult<StatusCode> {
    app.run(move |e| e.delete_tab(id)).await.map(no_content)
}

async fn rename_tab(
    State(app): State<App>,
    UrlPath(id): UrlPath<u32>,
    Body(b): Body<Name>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.rename_tab(id, &b.name))
        .await
        .map(no_content)
}

async fn processes(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| e.processes()).await?))
}

async fn modules(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| e.modules()).await?))
}

#[derive(Deserialize)]
struct Attach {
    pid: i32,
}

async fn attach(State(app): State<App>, Body(b): Body<Attach>) -> ApiResult<impl IntoResponse> {
    let (pid, name) = app.run(move |e| e.attach(b.pid)).await?;
    Ok(Json(serde_json::json!({ "pid": pid, "name": name })))
}

async fn start_scan(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(req): Body<scan::Request>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.start_scan(q.tab, req))
        .await
        .map(accepted)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stop {
    /// The job meant (status `job.id`); without it, whatever runs.
    id: Option<u64>,
}

/// The body is optional.
async fn stop(State(app): State<App>, body: axum::body::Bytes) -> ApiResult<StatusCode> {
    let id = if body.iter().all(u8::is_ascii_whitespace) {
        None
    } else {
        serde_json::from_slice::<Stop>(&body)
            .map_err(|e| super::ApiError::bad_request(e.to_string()))?
            .id
    };
    app.run(move |e| {
        e.stop(id);
        Ok(())
    })
    .await
    .map(no_content)
}

async fn undo(State(app): State<App>, Query(q): Query<TabQuery>) -> ApiResult<StatusCode> {
    app.run(move |e| e.undo(q.tab)).await.map(no_content)
}

async fn detach(State(app): State<App>) -> ApiResult<StatusCode> {
    app.run(|e| e.detach()).await.map(no_content)
}

#[derive(Deserialize)]
struct Pause {
    paused: bool,
}

async fn pause(State(app): State<App>, Body(b): Body<Pause>) -> ApiResult<StatusCode> {
    app.run(move |e| e.set_paused(b.paused))
        .await
        .map(no_content)
}

async fn kill(State(app): State<App>) -> ApiResult<StatusCode> {
    app.run(|e| e.kill()).await.map(no_content)
}

async fn save_scan(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(b): Body<Name>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.save_scan(q.tab, &b.name))
        .await
        .map(no_content)
}

async fn delete_saved(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.delete_saved(q.tab, &name))
        .await
        .map(no_content)
}

async fn reset(State(app): State<App>, Query(q): Query<TabQuery>) -> ApiResult<StatusCode> {
    app.run(move |e| e.reset(q.tab)).await.map(no_content)
}

async fn results(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Query(p): Query<Paging>,
) -> ApiResult<impl IntoResponse> {
    let limit = p.limit(100, 1000);
    Ok(Json(
        app.run(move |e| e.results(q.tab, p.offset, limit)).await?,
    ))
}

#[derive(Deserialize)]
struct Write {
    address: String,
    #[serde(rename = "type")]
    ty: ValueType,
    value: String,
}

async fn write(State(app): State<App>, Body(b): Body<Write>) -> ApiResult<StatusCode> {
    app.run(move |e| e.write(&b.address, b.ty, &b.value))
        .await
        .map(no_content)
}

#[derive(Deserialize)]
struct WriteAll {
    value: String,
}

async fn write_all(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(b): Body<WriteAll>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.write_all(q.tab, &b.value)).await?))
}

async fn watch_list(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| Ok(e.watch_list())).await?))
}

#[derive(Deserialize)]
struct WatchAdd {
    /// `0x7f12...` or `Game.dll+0x1a2b`; `address` is the older name for an absolute one.
    #[serde(alias = "address")]
    base: String,
    #[serde(default)]
    offsets: Vec<String>,
    #[serde(rename = "type")]
    ty: ValueType,
    /// Byte arrays and strings: bytes to show and freeze.
    #[serde(default)]
    length: Option<usize>,
    #[serde(default)]
    label: String,
    #[serde(default)]
    group: String,
}

#[derive(Deserialize)]
struct WatchOrder {
    ids: Vec<u64>,
}

async fn watch_order(State(app): State<App>, Body(b): Body<WatchOrder>) -> ApiResult<StatusCode> {
    app.run(move |e| e.watch_order(&b.ids))
        .await
        .map(no_content)
}

async fn watch_add(
    State(app): State<App>,
    Body(b): Body<WatchAdd>,
) -> ApiResult<impl IntoResponse> {
    app.run(move |e| e.watch_add(&b.base, &b.offsets, b.ty, b.length, b.label, &b.group))
        .await
        .map(created)
}

async fn watch_patch(
    State(app): State<App>,
    UrlPath(id): UrlPath<u64>,
    Body(b): Body<WatchPatch>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.watch_patch(id, b)).await.map(no_content)
}

async fn watch_delete(State(app): State<App>, UrlPath(id): UrlPath<u64>) -> ApiResult<StatusCode> {
    app.run(move |e| e.watch_delete(id)).await.map(no_content)
}

/// A variable: a location, or a pointer catcher. A catcher's definition is plain data
/// and always stored; installing it is the `catchers` feature.
#[derive(Deserialize)]
#[serde(untagged, expecting = "give either a base (and offsets) or a catch")]
enum VarSet {
    Location(VarLocation),
    Catch(VarCatch),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VarLocation {
    base: String,
    #[serde(default)]
    offsets: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VarCatch {
    catch: engine::CatchDef,
}

async fn vars_list(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| Ok(e.vars())).await?))
}

async fn var_set(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
    Body(b): Body<VarSet>,
) -> ApiResult<StatusCode> {
    app.run(move |e| match b {
        VarSet::Location(l) => e.set_var(&name, &l.base, &l.offsets),
        VarSet::Catch(c) => e.set_catch(&name, c.catch),
    })
    .await
    .map(no_content)
}

async fn var_delete(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.delete_var(&name)).await.map(no_content)
}
