//! Feature `unity`: an IL2CPP game's classes.

use axum::Json;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{ApiResult, App, Body, Paging, accepted, no_content};
use crate::engine::presets::PresetEdit;
use crate::engine::unity::{BrowseEdit, DictEdit, DictPage, ListEdit, MAX_INSTANCES, MAX_OWNERS};

/// Most classes one page lists.
const MAX_PAGE: usize = 500;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(info))
        .routes(routes!(classes))
        .routes(routes!(class))
        .routes(routes!(dict, edit_dict))
        .routes(routes!(browse, edit_browse))
        .routes(routes!(edit_list))
        .routes(routes!(assets))
        .routes(routes!(asset_kinds))
        .routes(routes!(owners))
        .routes(routes!(copies))
        .routes(routes!(instances))
        .routes(routes!(presets))
        .routes(routes!(preset_set, preset_delete))
        .routes(routes!(preset_apply))
        .routes(routes!(preset_run))
}

/// Lists the edit presets.
///
/// Named sets of browser writes, kept with the address list. Each item has the preset's `name`, its `edits` and its `inputs` (the `{name}` placeholders of the edits, first use first).
#[utoipa::path(
    get,
    path = "/unity/presets",
    responses((status = 200, body = Vec<crate::engine::presets::PresetView>)),
)]
async fn presets(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| Ok(e.presets())).await?))
}

#[derive(Deserialize, ToSchema)]
struct PresetBody {
    edits: Vec<PresetEdit>,
}

/// Creates or replaces an edit preset.
///
/// Each edit is a named path and the value typed in the browser. A path or value may hold `{name}` inputs. At most 64 presets and 256 edits each; `400` for a bad path, name or limit.
#[utoipa::path(
    put,
    path = "/unity/presets/{name}",
    params(("name" = String, Path, description = "The preset's name, 1 to 32 characters.")),
    request_body = PresetBody,
    responses((status = 204)),
)]
async fn preset_set(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
    Body(b): Body<PresetBody>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.set_preset(&name, b.edits))
        .await
        .map(no_content)
}

/// Deletes an edit preset.
#[utoipa::path(
    delete,
    path = "/unity/presets/{name}",
    params(("name" = String, Path, description = "The preset's name.")),
    responses((status = 204)),
)]
async fn preset_delete(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.delete_preset(&name))
        .await
        .map(no_content)
}

#[derive(Deserialize, ToSchema)]
struct ApplyBody {
    #[serde(default)]
    copies: bool,
    #[serde(default)]
    inputs: std::collections::HashMap<String, String>,
}

/// Applies an edit preset in the background.
///
/// Starts a job (status `job.kind` `preset`) that writes each edit as the browser would. An edit that fails does not stop the rest. Missing inputs are `400` before the job starts; `409` while another job runs.
#[utoipa::path(
    post,
    path = "/unity/presets/{name}/apply",
    params(("name" = String, Path, description = "The preset's name.")),
    request_body = ApplyBody,
    responses((status = 202)),
)]
async fn preset_apply(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
    Body(b): Body<ApplyBody>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.apply_preset(&name, b.copies, &b.inputs))
        .await
        .map(accepted)
}

/// Returns the outcome of the last apply, so far.
///
/// `null` before one, or when the last apply was another preset.
#[utoipa::path(
    get,
    path = "/unity/presets/{name}/run",
    params(("name" = String, Path, description = "The preset's name.")),
    responses((status = 200, body = Option<crate::engine::presets::PresetRun>)),
)]
async fn preset_run(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| Ok(e.preset_run(&name))).await?))
}

/// Describes the attached IL2CPP game.
///
/// Detected on first use after attach. `400` with the reason when the game is not IL2CPP or its version is not supported.
#[utoipa::path(
    get,
    path = "/unity",
    responses((status = 200, body = crate::engine::unity::UnityInfo)),
)]
async fn info(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| e.unity_info()).await?))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct ClassQuery {
    #[serde(default)]
    q: String,
    /// Also classes the game has not used yet.
    #[serde(default)]
    all: bool,
}

/// Searches the game's classes by full name.
///
/// Loaded classes only unless `all` is set (their `address` is null otherwise). At most 500 per page.
#[utoipa::path(
    get,
    path = "/unity/classes",
    params(ClassQuery, Paging),
    responses((status = 200, body = crate::engine::Page<crate::engine::unity::ClassItem>)),
)]
async fn classes(
    State(app): State<App>,
    Query(q): Query<ClassQuery>,
    Query(p): Query<Paging>,
) -> ApiResult<impl IntoResponse> {
    let (offset, limit) = (p.offset as usize, p.limit(100, MAX_PAGE));
    Ok(Json(
        app.run(move |e| e.unity_classes(&q.q, q.all, offset, limit))
            .await?,
    ))
}

/// Returns one class with its fields and methods.
///
/// `404` for no such class, `409` while it is not loaded.
#[utoipa::path(
    get,
    path = "/unity/classes/{class}",
    params(("class" = String, Path, description = "The class table index or `Namespace.Name`.")),
    responses((status = 200, body = crate::engine::unity::ClassView)),
)]
async fn class(
    State(app): State<App>,
    UrlPath(class): UrlPath<String>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.unity_class(&class)).await?))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct DictQuery {
    /// The field holding the dictionary, or a path to it (`at` is the older name).
    #[serde(alias = "at")]
    path: String,
    #[serde(default)]
    q: String,
}

/// Reads a .NET `Dictionary` by key.
///
/// One page of the entries matching `q` (key text, asset name and value text), with the enum keys no entry has under `missing`. `path` is the field holding the dictionary, or a named path to it.
#[utoipa::path(
    get,
    path = "/unity/dict",
    params(DictQuery, Paging),
    responses((status = 200, body = crate::engine::unity::DictView)),
)]
async fn dict(
    State(app): State<App>,
    Query(q): Query<DictQuery>,
    Query(p): Query<Paging>,
) -> ApiResult<impl IntoResponse> {
    let page = DictPage {
        offset: p.offset as usize,
        limit: p.limit,
        q: q.q,
    };
    Ok(Json(app.run(move |e| e.unity_dict(&q.path, &page)).await?))
}

/// Sets, adds or removes a dictionary entry.
///
/// Pauses the game for the writes. With `copies` every copy of the dictionary in memory is written. `previous` holds the parts a set or removal replaced.
#[utoipa::path(
    post,
    path = "/unity/dict",
    request_body = DictEdit,
    responses((status = 200, body = crate::engine::unity::Edited<Vec<String>>)),
)]
async fn edit_dict(
    State(app): State<App>,
    Body(b): Body<DictEdit>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.unity_dict_edit(&b)).await?))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct BrowseQuery {
    path: String,
}

/// Shows what a named path leads to.
///
/// The path is `Class::field.field[0]`, `@asset.field`, `@0x....field` or `$var...`. Gives its address, type, value, fields or elements. `409` while the class it starts at is not loaded yet (the game has not used it).
#[utoipa::path(
    get,
    path = "/unity/browse",
    params(BrowseQuery),
    responses((status = 200, body = crate::engine::unity::BrowseView)),
)]
async fn browse(
    State(app): State<App>,
    Query(q): Query<BrowseQuery>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.unity_browse(&q.path)).await?))
}

/// Counts the objects an edit with `copies` would write.
///
/// A scan of writable memory, so asked on demand; `409` while a job runs.
#[utoipa::path(
    get,
    path = "/unity/copies",
    params(BrowseQuery),
    responses((status = 200, body = crate::engine::unity::Copies)),
)]
async fn copies(
    State(app): State<App>,
    Query(q): Query<BrowseQuery>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.unity_copies(&q.path)).await?))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct InstancesQuery {
    /// A table index, or `Namespace.Name`.
    class: String,
    /// Field names, separated by commas.
    #[serde(default)]
    fields: String,
    /// Also objects of the classes deriving from it.
    #[serde(default)]
    sub: bool,
}

/// Lists the objects of a class in writable memory.
///
/// Each is checked by its header; with `sub` also objects of loaded classes deriving from it. Fields are formatted as the browser shows them. At most 2000; `404` for no such class, `409` while it is not loaded or a job runs.
#[utoipa::path(
    get,
    path = "/unity/instances",
    params(InstancesQuery, Paging),
    responses((status = 200, body = crate::engine::unity::InstancePage)),
)]
async fn instances(
    State(app): State<App>,
    Query(q): Query<InstancesQuery>,
    Query(p): Query<Paging>,
) -> ApiResult<impl IntoResponse> {
    let (offset, limit) = (p.offset as usize, p.limit(MAX_INSTANCES, MAX_INSTANCES));
    let fields: Vec<String> = q
        .fields
        .split(',')
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .map(String::from)
        .collect();
    Ok(Json(
        app.run(move |e| e.unity_instances(&q.class, &fields, q.sub, offset, limit))
            .await?,
    ))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct OwnersQuery {
    /// A path to the object, or its address (`address` is the older name).
    #[serde(alias = "address")]
    path: String,
}

/// Finds what points at an object.
///
/// Scans writable memory for holders: static fields, array elements and object fields. Up to 100 per page, statics first; `409` while a job runs.
#[utoipa::path(
    get,
    path = "/unity/owners",
    params(OwnersQuery, Paging),
    responses((status = 200, body = crate::engine::Page<crate::engine::unity::OwnerView>)),
)]
async fn owners(
    State(app): State<App>,
    Query(q): Query<OwnersQuery>,
    Query(p): Query<Paging>,
) -> ApiResult<impl IntoResponse> {
    let (offset, limit) = (p.offset as usize, p.limit(MAX_OWNERS, MAX_OWNERS));
    Ok(Json(
        app.run(move |e| e.unity_owners(&q.path, offset, limit))
            .await?,
    ))
}

/// Writes the number or enum a named path leads to.
///
/// An engine's fixed-point number (Photon Quantum's `FP`) takes the decimal as the browser
/// shows it (`97.5`) and its boolean (`QBoolean`) `false` or `true`; both are written as the
/// raw integer behind them, and `previous` is given back the same way. With `copies` the write also reaches every copy of the object holding it. `previous` is what it replaced, for Undo.
#[utoipa::path(
    post,
    path = "/unity/browse",
    request_body = BrowseEdit,
    responses((status = 200, body = crate::engine::unity::Edited<String>)),
)]
async fn edit_browse(
    State(app): State<App>,
    Body(b): Body<BrowseEdit>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.unity_browse_edit(&b)).await?))
}

/// Adds, removes or moves an element of a list.
///
/// Works on `List<T>` and on lists an asset engine owns, within the list's capacity. `add` puts a copy of element `index` at the end; `move` puts `index` at `to`.
#[utoipa::path(
    post,
    path = "/unity/list",
    request_body = ListEdit,
    responses((status = 200, body = crate::engine::unity::Edited<String>)),
)]
async fn edit_list(
    State(app): State<App>,
    Body(b): Body<ListEdit>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.unity_list_edit(&b)).await?))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct AssetQuery {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    q: String,
}

/// Lists the classes assets are of, most first.
#[utoipa::path(
    get,
    path = "/unity/assets/kinds",
    responses((status = 200, body = crate::engine::unity::AssetKinds)),
)]
async fn asset_kinds(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| e.unity_asset_kinds()).await?))
}

/// Lists the assets a field of a kind takes.
///
/// From the asset engine that recognised the game; `400` when none did. Default 500 per page, at most 2000.
#[utoipa::path(
    get,
    path = "/unity/assets",
    params(AssetQuery, Paging),
    responses((status = 200, body = crate::engine::unity::AssetPage)),
)]
async fn assets(
    State(app): State<App>,
    Query(q): Query<AssetQuery>,
    Query(p): Query<Paging>,
) -> ApiResult<impl IntoResponse> {
    // The engine caps it (MAX_ASSETS).
    let (offset, limit) = (p.offset as usize, p.limit(500, usize::MAX));
    Ok(Json(
        app.run(move |e| e.unity_assets(&q.kind, &q.q, offset, limit))
            .await?,
    ))
}
