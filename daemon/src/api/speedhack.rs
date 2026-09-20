//! Feature `speedhack`: the game's clocks at another speed.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};

use super::{ApiResult, App, no_content};

pub fn routes() -> Router<App> {
    Router::new().route("/speedhack", get(view).put(set_speed).delete(remove))
}

async fn view(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(|e| e.speedhack()).await?))
}

#[derive(serde::Deserialize)]
struct Speed {
    speed: f64,
}

/// Hooks the time functions on first use; later a change is a memory write.
async fn set_speed(State(app): State<App>, Json(b): Json<Speed>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.run(move |e| e.set_speed(b.speed)).await?))
}

async fn remove(State(app): State<App>) -> ApiResult<StatusCode> {
    app.run(|e| e.remove_speedhack()).await.map(no_content)
}
