//! Feature `memory`: the memory viewer.

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;

use super::{ApiResult, App, Body, no_content};
use crate::engine::structs::{DissectRequest, StructField};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/memory", get(memory))
        .route("/memory/disasm", get(disasm))
        .route("/memory/struct", get(dissect_one).post(dissect))
        .route("/structs", get(structs))
        .route(
            "/structs/{name}",
            axum::routing::put(struct_set).delete(struct_delete),
        )
}

#[derive(Deserialize)]
struct DissectQuery {
    address: String,
    length: Option<usize>,
    #[serde(rename = "struct")]
    structure: Option<String>,
    /// Comma-separated.
    #[serde(default)]
    offsets: String,
}

async fn dissect_one(
    State(app): State<App>,
    Query(q): Query<DissectQuery>,
) -> ApiResult<impl IntoResponse> {
    let req = DissectRequest {
        addresses: vec![q.address],
        length: q.length,
        structure: q.structure.filter(|s| !s.is_empty()),
        offsets: q
            .offsets
            .split(',')
            .map(str::trim)
            .filter(|o| !o.is_empty())
            .map(String::from)
            .collect(),
    };
    Ok(Json(app.run(move |e| e.dissect(&req)).await?))
}

async fn dissect(
    State(app): State<App>,
    Body(req): Body<DissectRequest>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.dissect(&req)).await?))
}

async fn structs(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| Ok(e.structs())).await?))
}

#[derive(Deserialize)]
struct StructBody {
    fields: Vec<StructField>,
}

async fn struct_set(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
    Body(b): Body<StructBody>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.set_struct(&name, b.fields))
        .await
        .map(no_content)
}

async fn struct_delete(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.delete_struct(&name))
        .await
        .map(no_content)
}

#[derive(Deserialize)]
struct DisasmQuery {
    address: String,
    #[serde(default = "default_rows")]
    count: usize,
    #[serde(default)]
    before: usize,
}

fn default_rows() -> usize {
    64
}

async fn disasm(
    State(app): State<App>,
    Query(q): Query<DisasmQuery>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(
        app.run(move |e| e.disassemble(&q.address, q.count, q.before))
            .await?,
    ))
}

#[derive(Deserialize)]
struct MemoryQuery {
    address: String,
    #[serde(default = "default_view")]
    length: usize,
}

fn default_view() -> usize {
    512
}

async fn memory(
    State(app): State<App>,
    Query(q): Query<MemoryQuery>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(
        app.run(move |e| e.read_memory(&q.address, q.length))
            .await?,
    ))
}
