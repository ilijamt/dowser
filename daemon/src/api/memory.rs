//! Feature `memory`: the memory viewer.

use axum::Json;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{ApiResult, App, Body, no_content};
use crate::engine::structs::{DissectRequest, StructField};

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(memory))
        .routes(routes!(disasm))
        .routes(routes!(dissect_one, dissect))
        .routes(routes!(structs))
        .routes(routes!(struct_set, struct_delete))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct DissectQuery {
    address: String,
    length: Option<usize>,
    #[serde(rename = "struct")]
    structure: Option<String>,
    /// Comma-separated.
    #[serde(default)]
    offsets: String,
}

/// Dissects the memory at one address into guessed fields.
///
/// `address` is read as the memory viewer takes it (`0x...`, `module+offset`, `$var`, a named
/// path). `length` defaults to 256 (or the structure's end, when longer), at most 4096.
/// `offsets` (comma-separated hex) follow pointers first (`[[address+o1]+o2]`). `struct` names a
/// user structure that fixes the fields it names.
#[utoipa::path(
    get,
    path = "/memory/struct",
    params(DissectQuery),
    responses((status = 200, body = crate::engine::structs::Dissection))
)]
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

/// Dissects the memory at 1 to 8 addresses with one layout.
///
/// Gives one cell per address, and marks the fields whose bytes differ between the addresses
/// (`differs`). The first address that resolves supplies the guesses.
#[utoipa::path(
    post,
    path = "/memory/struct",
    request_body = DissectRequest,
    responses((status = 200, body = crate::engine::structs::Dissection))
)]
async fn dissect(
    State(app): State<App>,
    Body(req): Body<DissectRequest>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.dissect(&req)).await?))
}

/// Lists the user structures kept for the dissector.
#[utoipa::path(
    get,
    path = "/structs",
    responses((status = 200, body = Vec<crate::engine::structs::StructDef>))
)]
async fn structs(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| Ok(e.structs())).await?))
}

#[derive(Deserialize, ToSchema)]
struct StructBody {
    fields: Vec<StructField>,
}

/// Creates or replaces a user structure.
///
/// Fields are sorted by offset, must not overlap and must end within 4 KB. At most 64
/// structures with 256 fields each. Names are 1 to 32 characters.
#[utoipa::path(
    put,
    path = "/structs/{name}",
    params(("name" = String, Path, description = "The structure's name.")),
    request_body = StructBody,
    responses((status = 204, description = "Done"))
)]
async fn struct_set(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
    Body(b): Body<StructBody>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.set_struct(&name, b.fields))
        .await
        .map(no_content)
}

/// Deletes a user structure.
#[utoipa::path(
    delete,
    path = "/structs/{name}",
    params(("name" = String, Path, description = "The structure's name.")),
    responses((status = 204, description = "Done"))
)]
async fn struct_delete(
    State(app): State<App>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<StatusCode> {
    app.run(move |e| e.delete_struct(&name))
        .await
        .map(no_content)
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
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

/// Disassembles the code at an address (read only).
///
/// `address` as the hex view takes it. `count` is 1 to 256 rows (default 64). `before` (at
/// most `count`) leads the listing with that many instructions found by decoding backwards,
/// and `address` in the answer says where the listing now starts. `next` is the address after
/// the last row, for paging down.
#[utoipa::path(
    get,
    path = "/memory/disasm",
    params(DisasmQuery),
    responses((status = 200, body = crate::disasm::Disassembly))
)]
async fn disasm(
    State(app): State<App>,
    Query(q): Query<DisasmQuery>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(
        app.run(move |e| e.disassemble(&q.address, q.count, q.before))
            .await?,
    ))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct MemoryQuery {
    address: String,
    #[serde(default = "default_view")]
    length: usize,
}

fn default_view() -> usize {
    512
}

/// Reads bytes at an address as hex.
///
/// `length` defaults to 512, at most 64 KB. `data` is two hex digits per byte, `??` for a byte
/// that could not be read. `regions` are the mappings the range touches.
#[utoipa::path(
    get,
    path = "/memory",
    params(MemoryQuery),
    responses((status = 200, body = crate::engine::memory_view::MemoryView))
)]
async fn memory(
    State(app): State<App>,
    Query(q): Query<MemoryQuery>,
) -> ApiResult<impl IntoResponse> {
    Ok(Json(
        app.run(move |e| e.read_memory(&q.address, q.length))
            .await?,
    ))
}
