//! HTTP API: routes, password auth with lockout, CORS, static UI, and the server loop.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{ConnectInfo, FromRequest, Path as UrlPath, Query, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use subtle::ConstantTimeEq;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::services::ServeDir;
use tower_http::set_header::SetResponseHeaderLayer;

use crate::engine::{self, Engine, WatchPatch};
use crate::scan;
use crate::value::ValueType;

const BODY_LIMIT: usize = 64 << 10;
const MAX_FAILURES: u32 = 10;
const LOCKOUT: Duration = Duration::from_secs(5 * 60);
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);

pub struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({ "error": self.1 }))).into_response()
    }
}

impl From<engine::Error> for ApiError {
    fn from(e: engine::Error) -> Self {
        match e {
            engine::Error::BadRequest(m) => Self(StatusCode::BAD_REQUEST, m),
            engine::Error::Conflict(m) => Self(StatusCode::CONFLICT, m),
            engine::Error::NotFound(m) => Self(StatusCode::NOT_FOUND, m),
        }
    }
}

impl From<axum::extract::rejection::JsonRejection> for ApiError {
    fn from(e: axum::extract::rejection::JsonRejection) -> Self {
        Self(StatusCode::BAD_REQUEST, e.body_text())
    }
}

/// `Json` whose rejections are `{"error": ...}` like every other error.
#[derive(FromRequest)]
#[from_request(via(axum::Json), rejection(ApiError))]
struct Body<T>(T);

type ApiResult<T> = Result<T, ApiError>;

#[derive(Clone)]
struct App {
    engine: Arc<Engine>,
    /// None: open mode, no password (switched off in the Decky panel).
    password: Option<Arc<str>>,
    /// Wrong-password count per client; an entry expires 5 minutes after the last failure.
    failures: moka::sync::Cache<IpAddr, u32>,
}

/// Runs blocking engine work (memory reads, /proc walks) off the async workers.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, engine::Error> + Send + 'static,
) -> ApiResult<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(ApiError::from)
}

async fn auth(
    State(app): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
    next: Next,
) -> Response {
    let ip = peer.ip();
    if app.failures.get(&ip).unwrap_or(0) >= MAX_FAILURES {
        return ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            "too many wrong passwords; try again in 5 minutes".into(),
        )
        .into_response();
    }
    let Some(password) = &app.password else {
        return next.run(req).await;
    };
    let given = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if bool::from(given.as_bytes().ct_eq(password.as_bytes())) {
        return next.run(req).await;
    }
    if !given.is_empty() {
        let n = app.failures.get(&ip).unwrap_or(0) + 1;
        app.failures.insert(ip, n);
    }
    ApiError(StatusCode::UNAUTHORIZED, "wrong or missing password".into()).into_response()
}

/// `?tab=<id>`: the search tab a route works on; the first tab when left out.
#[derive(Deserialize)]
struct TabQuery {
    tab: Option<u32>,
}

async fn status(State(app): State<App>, Query(q): Query<TabQuery>) -> ApiResult<impl IntoResponse> {
    Ok(Json(app.engine.status(q.tab)?))
}

async fn add_tab(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    let id = app.engine.add_tab()?;
    Ok((StatusCode::CREATED, Json(serde_json::json!({ "id": id }))))
}

async fn delete_tab(
    State(app): State<App>,
    UrlPath(id): UrlPath<u32>,
) -> ApiResult<impl IntoResponse> {
    app.engine.delete_tab(id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn processes(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    let e = app.engine.clone();
    Ok(Json(blocking(move || e.processes()).await?))
}

async fn modules(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    let e = app.engine.clone();
    Ok(Json(blocking(move || e.modules()).await?))
}

#[derive(Deserialize)]
struct Attach {
    pid: i32,
}

async fn attach(State(app): State<App>, Body(b): Body<Attach>) -> ApiResult<impl IntoResponse> {
    let e = app.engine.clone();
    let (pid, name) = blocking(move || e.attach(b.pid)).await?;
    Ok(Json(serde_json::json!({ "pid": pid, "name": name })))
}

async fn start_scan(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(req): Body<scan::Request>,
) -> ApiResult<impl IntoResponse> {
    let e = app.engine.clone();
    blocking(move || e.start_scan(q.tab, req)).await?;
    Ok(StatusCode::ACCEPTED)
}

async fn stop(State(app): State<App>) -> impl IntoResponse {
    app.engine.stop();
    StatusCode::NO_CONTENT
}

async fn undo(State(app): State<App>, Query(q): Query<TabQuery>) -> ApiResult<impl IntoResponse> {
    app.engine.undo(q.tab)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn detach(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    app.engine.detach()?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Pause {
    paused: bool,
}

async fn pause(State(app): State<App>, Body(b): Body<Pause>) -> ApiResult<impl IntoResponse> {
    let e = app.engine.clone();
    blocking(move || e.set_paused(b.paused)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Save {
    name: String,
}

async fn save_scan(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    Body(b): Body<Save>,
) -> ApiResult<impl IntoResponse> {
    let e = app.engine.clone();
    blocking(move || e.save_scan(q.tab, &b.name)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_saved(
    State(app): State<App>,
    Query(q): Query<TabQuery>,
    UrlPath(name): UrlPath<String>,
) -> ApiResult<impl IntoResponse> {
    app.engine.delete_saved(q.tab, &name)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn reset(State(app): State<App>, Query(q): Query<TabQuery>) -> ApiResult<impl IntoResponse> {
    app.engine.reset(q.tab)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct PageQuery {
    tab: Option<u32>,
    #[serde(default)]
    offset: u64,
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_limit() -> usize {
    100
}

async fn results(
    State(app): State<App>,
    Query(q): Query<PageQuery>,
) -> ApiResult<impl IntoResponse> {
    let e = app.engine.clone();
    let limit = q.limit.min(1000);
    Ok(Json(
        blocking(move || e.results(q.tab, q.offset, limit)).await?,
    ))
}

#[derive(Deserialize)]
struct Write {
    address: String,
    #[serde(rename = "type")]
    ty: ValueType,
    value: String,
}

async fn write(State(app): State<App>, Body(b): Body<Write>) -> ApiResult<impl IntoResponse> {
    let e = app.engine.clone();
    blocking(move || e.write(&b.address, b.ty, &b.value)).await?;
    Ok(StatusCode::NO_CONTENT)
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
    let e = app.engine.clone();
    Ok(Json(blocking(move || e.write_all(q.tab, &b.value)).await?))
}

async fn watch_list(State(app): State<App>) -> ApiResult<impl IntoResponse> {
    let e = app.engine.clone();
    Ok(Json(blocking(move || Ok(e.watch_list())).await?))
}

#[derive(Deserialize)]
struct WatchAdd {
    address: String,
    #[serde(rename = "type")]
    ty: ValueType,
    /// Byte arrays and strings: bytes to show and freeze.
    #[serde(default)]
    length: Option<usize>,
    #[serde(default)]
    label: String,
}

async fn watch_add(
    State(app): State<App>,
    Body(b): Body<WatchAdd>,
) -> ApiResult<impl IntoResponse> {
    let id = app.engine.watch_add(&b.address, b.ty, b.length, b.label)?;
    Ok((StatusCode::CREATED, Json(serde_json::json!({ "id": id }))))
}

async fn watch_patch(
    State(app): State<App>,
    UrlPath(id): UrlPath<u64>,
    Body(b): Body<WatchPatch>,
) -> ApiResult<impl IntoResponse> {
    let e = app.engine.clone();
    blocking(move || e.watch_patch(id, b)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn watch_delete(
    State(app): State<App>,
    UrlPath(id): UrlPath<u64>,
) -> ApiResult<impl IntoResponse> {
    app.engine.watch_delete(id)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Whether `host` (from a Host header, port stripped) names this machine on the LAN rather
/// than a public domain: an IP address, `localhost`, a bare hostname, or `*.local`.
fn local_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    h.parse::<IpAddr>().is_ok()
        || (h.starts_with('[') && h.ends_with(']'))
        || h == "localhost"
        || !h.contains('.')
        || h.ends_with(".local")
}

fn strip_port(authority: &str) -> &str {
    match authority.rfind(':') {
        // `[v6]:port`, or `host:port` when there is exactly one colon.
        Some(i) if authority.starts_with('[') || authority.matches(':').count() == 1 => {
            &authority[..i]
        }
        _ => authority,
    }
}

/// Open mode has no password, so it only answers same-origin requests for a local host
/// name: other web pages cannot drive it through the user's browser, either cross-origin
/// or through a public domain rebound to the Deck's address.
async fn same_site_only(req: Request, next: Next) -> Response {
    let headers = req.headers();
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if host.is_empty() || !local_host(strip_port(host)) {
        return ApiError(
            StatusCode::FORBIDDEN,
            "without a password, dowser only answers to an IP address or a local hostname".into(),
        )
        .into_response();
    }
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        let origin_host = origin.split_once("://").map_or(origin, |(_, rest)| rest);
        if origin_host != host {
            return ApiError(
                StatusCode::FORBIDDEN,
                "without a password, dowser only answers its own UI".into(),
            )
            .into_response();
        }
    }
    next.run(req).await
}

/// Hashed `assets/*` never change; `index.html` must be revalidated.
async fn cache_headers(req: Request, next: Next) -> Response {
    let immutable = req.uri().path().starts_with("/assets/");
    let mut res = next.run(req).await;
    let value = if immutable {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(value));
    res
}

/// `password`: None serves the API without one (open mode).
pub fn router(engine: Arc<Engine>, password: Option<&str>, web: Option<&Path>) -> Router {
    let app = App {
        engine,
        password: password.map(Into::into),
        failures: moka::sync::Cache::builder()
            .max_capacity(10_000)
            .time_to_live(LOCKOUT)
            .build(),
    };

    // Auth is a header, not a cookie, so allowing any origin is safe; it lets a UI served
    // elsewhere (`pnpm dev`) connect.
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::any())
        .allow_methods([Method::GET, Method::POST, Method::PATCH, Method::DELETE])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE])
        .allow_private_network(true);

    let api = Router::new()
        .route("/status", get(status))
        .route("/processes", get(processes))
        .route("/modules", get(modules))
        .route("/attach", post(attach))
        .route("/scan", post(start_scan))
        .route("/stop", post(stop))
        .route("/reset", post(reset))
        .route("/undo", post(undo))
        .route("/pause", post(pause))
        .route("/tabs", post(add_tab))
        .route("/tabs/{id}", delete(delete_tab))
        .route("/saved", post(save_scan))
        .route("/saved/{name}", delete(delete_saved))
        .route("/detach", post(detach))
        .route("/results", get(results))
        .route("/write", post(write))
        .route("/write-all", post(write_all))
        .route("/watch", get(watch_list).post(watch_add))
        .route("/watch/{id}", patch(watch_patch).delete(watch_delete));
    let api = if app.password.is_some() {
        api.route_layer(middleware::from_fn_with_state(app.clone(), auth))
            .layer(cors)
    } else {
        api.route_layer(middleware::from_fn(same_site_only))
    }
    .with_state(app);

    let mut router = Router::new().nest("/api", api);
    if let Some(dir) = web {
        router = router.fallback_service(
            Router::new()
                .fallback_service(ServeDir::new(dir))
                .layer(middleware::from_fn(cache_headers)),
        );
    }
    router
        .layer(axum::extract::DefaultBodyLimit::max(BODY_LIMIT))
        .layer(SetResponseHeaderLayer::overriding(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ))
}

/// Serves `router` on `listener` over HTTP/1.1 with a header read timeout.
pub async fn serve(listener: tokio::net::TcpListener, router: Router) -> std::io::Result<()> {
    use hyper_util::rt::{TokioIo, TokioTimer};
    use tower::ServiceExt;

    loop {
        let (stream, peer) = listener.accept().await?;
        let router = router.clone();
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(
                move |mut req: hyper::Request<hyper::body::Incoming>| {
                    req.extensions_mut().insert(ConnectInfo(peer));
                    router.clone().oneshot(req.map(axum::body::Body::new))
                },
            );
            let _ = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(HEADER_TIMEOUT)
                .serve_connection(TokioIo::new(stream), svc)
                .await;
        });
    }
}

#[cfg(test)]
mod tests;
