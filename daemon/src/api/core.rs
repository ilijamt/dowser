//! Routes every daemon has: processes, attach, value scans and search tabs, writes, the
//! watch list and variables.

use axum::Json;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{ApiResult, App, Body, Name, Paging, TabQuery, accepted, created, no_content};
use crate::engine::{self, WatchPatch};
use crate::scan;
use crate::value::ValueType;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(status))
        .routes(routes!(processes))
        .routes(routes!(modules))
        .routes(routes!(attach))
        .routes(routes!(start_scan))
        .routes(routes!(stop))
        .routes(routes!(reset))
        .routes(routes!(undo))
        .routes(routes!(pause))
        .routes(routes!(kill))
        .routes(routes!(add_tab))
        .routes(routes!(delete_tab, rename_tab))
        .routes(routes!(save_scan))
        .routes(routes!(delete_saved))
        .routes(routes!(detach))
        .routes(routes!(results))
        .routes(routes!(write))
        .routes(routes!(write_all))
        .routes(routes!(watch_list, watch_add))
        .routes(routes!(watch_order))
        .routes(routes!(watch_patch, watch_delete))
        .routes(routes!(vars_list))
        .routes(routes!(var_set, var_delete))
        .merge(super::settings::routes())
}

/// The attached process, the running job, every search tab and pointer tab, and the enabled features.
#[utoipa::path(
    get,
    path = "/status",
    responses((status = 200, body = engine::Status))
)]
async fn status(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| Ok(e.status())).await?))
}

/// Opens a new empty search tab (at most 8).
#[utoipa::path(
    post,
    path = "/tabs",
    responses((status = 201, body = super::Created))
)]
async fn add_tab(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    app.run(|e| e.add_tab()).await.map(created)
}

/// Closes a search tab.
///
/// `400` for the last one.
#[utoipa::path(
    delete,
    path = "/tabs/{id}",
    params(("id" = u32, Path, description = "The tab's id.")),
    responses((status = 204, description = "Done"))
)]
async fn delete_tab(State(app): State<App>, UrlPath(id): UrlPath<u32>) -> ApiResult<StatusCode> {
    app.run(move |e| e.delete_tab(id)).await.map(no_content)
}

/// Labels a search tab.
///
/// At most 32 characters; empty for the default "Scan N".
#[utoipa::path(
    patch,
    path = "/tabs/{id}",
    params(("id" = u32, Path, description = "The tab's id.")),
    request_body = Name,
    responses((status = 204, description = "Done"))
)]
async fn rename_tab(
    State(app): State<App>,
    UrlPath(id): UrlPath<u32>,
    Body(b): Body<Name>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.rename_tab(id, &b.name))
        .await
        .map(no_content)
}

/// Processes that can be attached to, newest first.
#[utoipa::path(
    get,
    path = "/processes",
    responses((status = 200, body = Vec<crate::process::ProcInfo>))
)]
async fn processes(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| e.processes()).await?))
}

/// The attached process's modules: mapped files by start address.
///
/// .exe and .dll ranges come from the PE header's `SizeOfImage`, an ELF image's from
/// its last `PT_LOAD` segment.
#[utoipa::path(
    get,
    path = "/modules",
    responses((status = 200, body = Vec<engine::ModuleItem>))
)]
async fn modules(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| e.modules()).await?))
}

#[derive(Deserialize, ToSchema)]
struct Attach {
    pid: i32,
}

#[derive(Serialize, ToSchema)]
struct Attached {
    pid: i32,
    name: String,
}

/// Attaches to a process.
///
/// Resets the results, the address list and its variables. `409` while a job runs.
#[utoipa::path(
    post,
    path = "/attach",
    request_body = Attach,
    responses((status = 200, body = Attached))
)]
async fn attach(State(app): State<App>, Body(b): Body<Attach>) -> ApiResult<impl IntoResponse> {
    let (pid, name) = app.run(move |e| e.attach(b.pid)).await?;
    Ok(Json(Attached { pid, name }))
}

/// Starts a first scan, or a next scan that narrows the tab's results.
///
/// Runs in the background: poll status `job`. The request is checked before it starts
/// (`400`). `409` while a job runs.
#[utoipa::path(
    post,
    path = "/scan",
    params(TabQuery),
    request_body = scan::Request,
    responses((status = 202, description = "Started"))
)]
async fn start_scan(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(req): Body<scan::Request>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.start_scan(q.tab, req))
        .await
        .map(accepted)
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct Stop {
    /// The job meant (status `job.id`); without it, whatever runs.
    id: Option<u64>,
}

/// Cancels the running job (scan, pointer job, trace or preset).
///
/// With `id` (status `job.id`) only if that job still runs, so a Stop never ends a job
/// another client started since. The body is optional.
#[utoipa::path(
    post,
    path = "/stop",
    request_body(content = Option<Stop>),
    responses((status = 204, description = "Done"))
)]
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

/// Restores the results from before the last next scan.
///
/// One level; `400` when there is nothing to undo.
#[utoipa::path(
    post,
    path = "/undo",
    params(TabQuery),
    responses((status = 204, description = "Done"))
)]
async fn undo(State(app): State<App>, Query(q): Query<TabQuery>) -> ApiResult<StatusCode> {
    app.run(move |e| e.undo(q.tab)).await.map(no_content)
}

/// Releases the process.
///
/// Closes its memory, drops results, undo and the address list (so freezes stop),
/// resumes a paused game and takes hooks out of its code.
#[utoipa::path(
    post,
    path = "/detach",
    responses((status = 204, description = "Done"))
)]
async fn detach(State(app): State<App>) -> ApiResult<StatusCode> {
    app.run(|e| e.detach()).await.map(no_content)
}

#[derive(Deserialize, ToSchema)]
struct Pause {
    paused: bool,
}

/// Stops (SIGSTOP) or resumes (SIGCONT) the attached process.
///
/// Detach or attaching another resumes it.
#[utoipa::path(
    post,
    path = "/pause",
    request_body = Pause,
    responses((status = 204, description = "Done"))
)]
async fn pause(State(app): State<App>, Body(b): Body<Pause>) -> ApiResult<StatusCode> {
    app.run(move |e| e.set_paused(b.paused))
        .await
        .map(no_content)
}

/// Ends the attached process at once (SIGKILL).
///
/// After checking the PID still names it; it then shows as exited. `409` while a job
/// runs.
#[utoipa::path(
    post,
    path = "/kill",
    responses((status = 204, description = "Done"))
)]
async fn kill(State(app): State<App>) -> ApiResult<StatusCode> {
    app.run(|e| e.kill()).await.map(no_content)
}

/// Keeps a copy of the tab's current results under a name.
///
/// 1 to 32 characters, replacing one with the same name; `400` without results or when
/// the copy does not fit in free memory. A next scan compares with it through
/// `compareTo`.
#[utoipa::path(
    post,
    path = "/saved",
    params(TabQuery),
    request_body = Name,
    responses((status = 204, description = "Done"))
)]
async fn save_scan(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(b): Body<Name>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.save_scan(q.tab, &b.name))
        .await
        .map(no_content)
}

/// Drops a saved scan.
#[utoipa::path(
    delete,
    path = "/saved/{name}",
    params(TabQuery, ("name" = String, Path, description = "The saved scan.")),
    responses((status = 204, description = "Done"))
)]
async fn delete_saved(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.delete_saved(q.tab, &name))
        .await
        .map(no_content)
}

/// Drops the tab's results.
#[utoipa::path(
    post,
    path = "/reset",
    params(TabQuery),
    responses((status = 204, description = "Done"))
)]
async fn reset(State(app): State<App>, Query(q): Query<TabQuery>) -> ApiResult<StatusCode> {
    app.run(move |e| e.reset(q.tab)).await.map(no_content)
}

/// A page of the tab's results, current values read live.
///
/// `limit` defaults to 100, at most 1000. Every result is listable, also after `any`.
/// `value` is null when unreadable; `static` is `module+offset` inside a module's
/// image.
#[utoipa::path(
    get,
    path = "/results",
    params(TabQuery, Paging),
    responses((status = 200, body = engine::Page<engine::Item>))
)]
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

#[derive(Deserialize, ToSchema)]
struct Write {
    address: String,
    #[serde(rename = "type")]
    ty: ValueType,
    value: String,
}

/// Writes a value once.
///
/// `address` as the memory viewer takes it (`0x...`, `module+offset`, `$var`, a named
/// path), resolved now.
#[utoipa::path(
    post,
    path = "/write",
    request_body = Write,
    responses((status = 204, description = "Done"))
)]
async fn write(State(app): State<App>, Body(b): Body<Write>) -> ApiResult<StatusCode> {
    app.run(move |e| e.write(&b.address, b.ty, &b.value))
        .await
        .map(no_content)
}

#[derive(Deserialize, ToSchema)]
#[schema(as = WriteAllBody)]
struct WriteAll {
    value: String,
}

/// Writes a value to every result of the tab.
///
/// Refused above 10 000 matches.
#[utoipa::path(
    post,
    path = "/write-all",
    params(TabQuery),
    request_body = WriteAll,
    responses((status = 200, body = engine::WriteAll))
)]
async fn write_all(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(b): Body<WriteAll>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.write_all(q.tab, &b.value)).await?))
}

/// The address list.
///
/// `address` is the resolved address; it and `value` are null when unresolved or
/// unreadable.
#[utoipa::path(
    get,
    path = "/watch",
    responses((status = 200, body = Vec<engine::WatchItem>))
)]
async fn watch_list(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| Ok(e.watch_list())).await?))
}

#[derive(Deserialize, ToSchema)]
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
    /// The description, at most 256 characters.
    #[serde(default)]
    label: String,
    #[serde(default)]
    group: String,
}

#[derive(Deserialize, ToSchema)]
struct WatchOrder {
    ids: Vec<u64>,
}

/// Puts the address list in this order.
///
/// `ids` must name every entry once (`409` otherwise).
#[utoipa::path(
    post,
    path = "/watch/order",
    request_body = WatchOrder,
    responses((status = 204, description = "Done"))
)]
async fn watch_order(State(app): State<App>, Body(b): Body<WatchOrder>) -> ApiResult<StatusCode> {
    app.run(move |e| e.watch_order(&b.ids))
        .await
        .map(no_content)
}

/// Adds an address list entry.
///
/// `base` is `0x...`, `Module.dll+0x...`, `$var` or a named path; offsets are followed
/// as pointers. `length` (bytes) is needed for `bytes`/`utf8`/`utf16` unless the
/// current results have that type. At most 10 000 entries.
#[utoipa::path(
    post,
    path = "/watch",
    request_body = WatchAdd,
    responses((status = 201, body = super::Created))
)]
async fn watch_add(
    State(app): State<App>,
    Body(b): Body<WatchAdd>,
) -> ApiResult<impl IntoResponse> {
    app.run(move |e| e.watch_add(&b.base, &b.offsets, b.ty, b.length, b.label, &b.group))
        .await
        .map(created)
}

/// Changes an address list entry.
///
/// Setting `frozen` without a value freezes the current value; `base`/`offsets` change
/// the location.
#[utoipa::path(
    patch,
    path = "/watch/{id}",
    params(("id" = u64, Path, description = "The entry's id.")),
    request_body = WatchPatch,
    responses((status = 204, description = "Done"))
)]
async fn watch_patch(
    State(app): State<App>,
    UrlPath(id): UrlPath<u64>,
    Body(b): Body<WatchPatch>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.watch_patch(id, b)).await.map(no_content)
}

/// Removes an address list entry.
#[utoipa::path(
    delete,
    path = "/watch/{id}",
    params(("id" = u64, Path, description = "The entry's id.")),
    responses((status = 204, description = "Done"))
)]
async fn watch_delete(State(app): State<App>, UrlPath(id): UrlPath<u64>) -> ApiResult<StatusCode> {
    app.run(move |e| e.watch_delete(id)).await.map(no_content)
}

/// A variable: a location, or a pointer catcher. A catcher's definition is plain data
/// and always stored; installing it is the `catchers` feature.
#[derive(Deserialize, ToSchema)]
#[serde(untagged, expecting = "give either a base (and offsets) or a catch")]
enum VarSet {
    Location(VarLocation),
    Catch(VarCatch),
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct VarLocation {
    base: String,
    #[serde(default)]
    offsets: Vec<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct VarCatch {
    catch: engine::CatchDef,
}

/// The variables: named bases (`$name`) for address list entries.
///
/// `address` is null when it does not resolve. A catcher shows its definition and
/// whether it is installed.
#[utoipa::path(
    get,
    path = "/vars",
    responses((status = 200, body = Vec<engine::VarItem>))
)]
async fn vars_list(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| Ok(e.vars())).await?))
}

/// Defines a variable: a location, or a pointer catcher.
///
/// A catcher's definition is plain data, kept without the `catchers` feature;
/// installing it needs that feature. Names: a letter or `_`, then letters, digits or
/// `_`, at most 32; at most 64 variables.
#[utoipa::path(
    put,
    path = "/vars/{name}",
    params(("name" = String, Path, description = "The variable's name, without `$`.")),
    request_body = VarSet,
    responses((status = 204, description = "Done"))
)]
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

/// Removes a variable.
///
/// `409` while an address list entry or a preset uses it.
#[utoipa::path(
    delete,
    path = "/vars/{name}",
    params(("name" = String, Path, description = "The variable's name, without `$`.")),
    responses((status = 204, description = "Done"))
)]
async fn var_delete(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.delete_var(&name)).await.map(no_content)
}
