//! Feature `unity`: an IL2CPP game's classes.

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;

use super::{ApiResult, App, Body, accepted, no_content};
use crate::engine::presets::PresetEdit;
use crate::engine::unity::{BrowseEdit, DictEdit, DictPage, ListEdit, MAX_INSTANCES};

/// Most classes one page lists.
const MAX_PAGE: usize = 500;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/unity", get(info))
        .route("/unity/classes", get(classes))
        .route("/unity/classes/{index}", get(class))
        .route("/unity/dict", get(dict).post(edit_dict))
        .route("/unity/browse", get(browse).post(edit_browse))
        .route("/unity/list", axum::routing::post(edit_list))
        .route("/unity/assets", get(assets))
        .route("/unity/assets/kinds", get(asset_kinds))
        .route("/unity/owners", get(owners))
        .route("/unity/copies", get(copies))
        .route("/unity/instances", get(instances))
        .route("/unity/presets", get(presets))
        .route(
            "/unity/presets/{name}",
            axum::routing::put(preset_set).delete(preset_delete),
        )
        .route(
            "/unity/presets/{name}/apply",
            get(preset_run).post(preset_apply),
        )
}

async fn presets(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| Ok(e.presets())).await?))
}

#[derive(Deserialize)]
struct PresetBody {
    edits: Vec<PresetEdit>,
}

async fn preset_set(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
    Body(b): Body<PresetBody>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.set_preset(&name, b.edits))
        .await
        .map(no_content)
}

async fn preset_delete(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.delete_preset(&name))
        .await
        .map(no_content)
}

#[derive(Deserialize)]
struct ApplyBody {
    #[serde(default)]
    copies: bool,
    #[serde(default)]
    inputs: std::collections::HashMap<String, String>,
}

async fn preset_apply(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
    Body(b): Body<ApplyBody>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.apply_preset(&name, b.copies, &b.inputs))
        .await
        .map(accepted)
}

async fn preset_run(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| Ok(e.preset_run(&name))).await?))
}

async fn info(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| e.unity_info()).await?))
}

#[derive(Deserialize)]
struct ClassQuery {
    #[serde(default)]
    q: String,
    /// Also classes the game has not used yet.
    #[serde(default)]
    all: bool,
    #[serde(default)]
    offset: usize,
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_limit() -> usize {
    100
}

async fn classes(
    State(app): State<App>,
    Query(q): Query<ClassQuery>,
) -> ApiResult<impl IntoResponse> {
    let limit = q.limit.min(MAX_PAGE);
    Ok(Json(
        app.run(move |e| e.unity_classes(&q.q, q.all, q.offset, limit))
            .await?,
    ))
}

async fn class(
    State(app): State<App>,
    UrlPath(index): UrlPath<usize>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.unity_class(index)).await?))
}

#[derive(Deserialize)]
struct DictQuery {
    at: String,
    // Not a flattened `DictPage`: a query string flattened reads every value as text.
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
    #[serde(default)]
    q: String,
}

async fn dict(State(app): State<App>, Query(q): Query<DictQuery>) -> ApiResult<impl IntoResponse> {
    let page = DictPage {
        offset: q.offset,
        limit: q.limit,
        q: q.q,
    };
    Ok(Json(app.run(move |e| e.unity_dict(&q.at, &page)).await?))
}

async fn edit_dict(
    State(app): State<App>,
    Body(b): Body<DictEdit>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.unity_dict_edit(&b)).await?))
}

#[derive(Deserialize)]
struct BrowseQuery {
    path: String,
}

async fn browse(
    State(app): State<App>,
    Query(q): Query<BrowseQuery>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.unity_browse(&q.path)).await?))
}

async fn copies(
    State(app): State<App>,
    Query(q): Query<BrowseQuery>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.unity_copies(&q.path)).await?))
}

#[derive(Deserialize)]
struct InstancesQuery {
    class: usize,
    /// Field names, separated by commas.
    #[serde(default)]
    fields: String,
    /// Also objects of the classes deriving from it.
    #[serde(default)]
    sub: bool,
    #[serde(default = "max_instances")]
    limit: usize,
}

fn max_instances() -> usize {
    MAX_INSTANCES
}

async fn instances(
    State(app): State<App>,
    Query(q): Query<InstancesQuery>,
) -> ApiResult<impl IntoResponse> {
    let fields: Vec<String> = q
        .fields
        .split(',')
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .map(String::from)
        .collect();
    Ok(Json(
        app.run(move |e| e.unity_instances(q.class, &fields, q.sub, q.limit))
            .await?,
    ))
}

#[derive(Deserialize)]
struct OwnersQuery {
    address: String,
}

async fn owners(
    State(app): State<App>,
    Query(q): Query<OwnersQuery>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.unity_owners(&q.address)).await?))
}

async fn edit_browse(
    State(app): State<App>,
    Body(b): Body<BrowseEdit>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.unity_browse_edit(&b)).await?))
}

async fn edit_list(
    State(app): State<App>,
    Body(b): Body<ListEdit>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.unity_list_edit(&b)).await?))
}

#[derive(Deserialize)]
struct AssetQuery {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    q: String,
    #[serde(default = "default_assets")]
    limit: usize,
}

fn default_assets() -> usize {
    500
}

async fn asset_kinds(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| e.unity_asset_kinds()).await?))
}

async fn assets(
    State(app): State<App>,
    Query(q): Query<AssetQuery>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(
        app.run(move |e| e.unity_assets(&q.kind, &q.q, q.limit))
            .await?,
    ))
}
