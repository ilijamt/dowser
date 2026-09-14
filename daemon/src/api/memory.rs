//! Feature `memory`: the memory viewer.

use axum::extract::{Query, State};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;

use super::{ApiResult, App};

pub fn routes() -> Router<App> {
    Router::new().route("/memory", get(memory))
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
