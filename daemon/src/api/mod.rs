//! HTTP API: password auth with lockout, CORS, static UI, the server loop, and the
//! routes: the core ones (`core`) and those of each enabled feature.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{ConnectInfo, FromRequest, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde::Deserialize;
use subtle::ConstantTimeEq;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::services::ServeDir;
use tower_http::set_header::SetResponseHeaderLayer;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;

use crate::engine::{self, Engine};
use crate::features::Feature;

#[cfg(feature = "debugger")]
mod catchers;
mod core;
mod files;
mod knowledge;
mod memory;
mod openapi;
mod pointers;
#[cfg(feature = "debugger")]
mod scripts;
mod settings;
#[cfg(feature = "debugger")]
mod speedhack;
#[cfg(feature = "debugger")]
mod trace;
mod unity;
#[cfg(feature = "debugger")]
mod unrandom;

pub(crate) const BODY_LIMIT: usize = 64 << 10;
const MAX_FAILURES: u32 = 10;
const LOCKOUT: Duration = Duration::from_secs(5 * 60);
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);

/// An error answer: `{"error": message, "code": kind}`, `code` a short stable name
/// (`engine::Error::code`, or `unauthorized`, `locked_out`, `forbidden`).
pub struct ApiError(StatusCode, &'static str, String);

/// What a route that creates something answers (`201`).
#[derive(serde::Serialize, ToSchema)]
struct Created {
    id: u64,
}

impl ApiError {
    fn bad_request(message: String) -> Self {
        Self(StatusCode::BAD_REQUEST, "bad_request", message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(serde_json::json!({ "error": self.2, "code": self.1 })),
        )
            .into_response()
    }
}

impl From<engine::Error> for ApiError {
    fn from(e: engine::Error) -> Self {
        use engine::Error as E;
        let status = match &e {
            E::BadRequest(_) => StatusCode::BAD_REQUEST,
            E::NotFound(_) => StatusCode::NOT_FOUND,
            E::Conflict(_) | E::Busy(_) | E::NotAttached | E::ProcessChanged => {
                StatusCode::CONFLICT
            }
            E::Failed(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self(status, e.code(), e.message())
    }
}

impl From<axum::extract::rejection::JsonRejection> for ApiError {
    fn from(e: axum::extract::rejection::JsonRejection) -> Self {
        Self::bad_request(e.body_text())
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
    /// The settings file, with `--settings`.
    settings: Option<Arc<crate::settings::Store>>,
    /// When this process started (ms since 1970), so a client sees a restart.
    started: u64,
}

impl App {
    /// Runs engine work off the async workers: it locks the engine, and may read memory,
    /// walk /proc, touch files or free gigabytes.
    async fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Arc<Engine>) -> Result<T, engine::Error> + Send + 'static,
    ) -> ApiResult<T> {
        let e = self.engine.clone();
        blocking(move || f(&e)).await?.map_err(ApiError::from)
    }
}

/// Runs `f` on a blocking thread; a panic there is a `500`.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "failed", e.to_string()))
}

fn no_content(_: ()) -> StatusCode {
    StatusCode::NO_CONTENT
}

fn accepted<T>(_: T) -> StatusCode {
    StatusCode::ACCEPTED
}

fn created(id: impl Into<u64>) -> (StatusCode, Json<Created>) {
    (StatusCode::CREATED, Json(Created { id: id.into() }))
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
            "locked_out",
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
    if same_password(given.as_bytes(), password.as_bytes()) {
        return next.run(req).await;
    }
    if !given.is_empty() {
        // One atomic step, so wrong passwords sent at once all count.
        app.failures
            .entry(ip)
            .and_upsert_with(|e| e.map_or(1, |e| e.into_value() + 1));
    }
    ApiError(
        StatusCode::UNAUTHORIZED,
        "unauthorized",
        "wrong or missing password".into(),
    )
    .into_response()
}

/// Compares in time that depends only on the password's length, never on where or by how
/// much `given` differs, nor on its length.
fn same_password(given: &[u8], password: &[u8]) -> bool {
    let mut padded = vec![0u8; password.len()];
    let n = given.len().min(padded.len());
    padded[..n].copy_from_slice(&given[..n]);
    let lengths = (given.len() as u64).ct_eq(&(password.len() as u64));
    bool::from(padded.ct_eq(password) & lengths)
}

/// `?tab=<id>`: the search tab a route works on; the first tab when left out.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct TabQuery {
    /// The tab's id (status `tabs`); the first tab when left out.
    tab: Option<u32>,
}

/// A body that only names something: a tab label, a saved scan or a saved list.
#[derive(Deserialize, ToSchema)]
struct Name {
    name: String,
}

/// `?offset=&limit=`: which page of a list. Taken as its own `Query` beside a route's
/// other parameters: flattened into one, the numbers would not parse from a query string.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct Paging {
    /// The place of the first item, from 0.
    #[serde(default)]
    offset: u64,
    /// How many items; each route has its default and maximum, and lowers a larger one.
    limit: Option<usize>,
}

impl Paging {
    /// The limit asked for, `default` without one, never more than `max`.
    fn limit(&self, default: usize, max: usize) -> usize {
        self.limit.unwrap_or(default).min(max)
    }
}

type Routes = fn() -> OpenApiRouter<App>;

/// Each feature's routes and the features they need. A route of a feature that is off
/// does not exist (404).
const FEATURE_ROUTES: &[(&[Feature], Routes)] = &[
    (&[Feature::Memory], memory::routes),
    (&[Feature::Pointers], pointers::routes),
    (&[Feature::Files], files::routes),
    (&[Feature::Files, Feature::Pointers], files::pointer_routes),
    (&[Feature::Files], knowledge::routes),
    #[cfg(feature = "repo")]
    (&[Feature::Repo], knowledge::repo_routes),
    #[cfg(feature = "debugger")]
    (&[Feature::Trace], trace::routes),
    #[cfg(feature = "debugger")]
    (&[Feature::Catchers], catchers::routes),
    #[cfg(feature = "debugger")]
    (&[Feature::Scripts], scripts::routes),
    #[cfg(feature = "debugger")]
    (&[Feature::Speedhack], speedhack::routes),
    #[cfg(feature = "debugger")]
    (&[Feature::Unrandomizer], unrandom::routes),
    (&[Feature::Unity], unity::routes),
];

/// `GET /api/auth`: needs no password and touches no memory, so the UI served by the Deck
/// asks it before connecting instead of drawing a 401.
#[utoipa::path(get, path = "/auth", tag = "core", security(()),
    responses((status = 200, body = AuthInfo)))]
async fn auth_info(State(app): State<App>) -> Json<AuthInfo> {
    Json(AuthInfo {
        password: app.password.is_some(),
        started: app.started,
    })
}

#[derive(serde::Serialize, ToSchema)]
struct AuthInfo {
    /// Whether a password is required (false in open mode).
    password: bool,
    /// When this daemon started (ms since 1970): it changes when a settings change
    /// restarts it.
    started: u64,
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
            "forbidden",
            "without a password, dowser only answers to an IP address or a local hostname".into(),
        )
        .into_response();
    }
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        let origin_host = origin.split_once("://").map_or(origin, |(_, rest)| rest);
        if origin_host != host {
            return ApiError(
                StatusCode::FORBIDDEN,
                "forbidden",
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
    router_with(engine, password, web, None)
}

/// As `router`, with the settings file (`--settings`) the settings routes change.
pub fn router_with(
    engine: Arc<Engine>,
    password: Option<&str>,
    web: Option<&Path>,
    settings: Option<Arc<crate::settings::Store>>,
) -> Router {
    let features = engine.features();
    #[cfg(feature = "mcp")]
    let mcp_engine = engine.clone();
    let app = App {
        engine,
        password: password.map(Into::into),
        failures: moka::sync::Cache::builder()
            .max_capacity(10_000)
            .time_to_live(LOCKOUT)
            .build(),
        settings,
        started: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64),
    };

    // Auth is a header, not a cookie, so allowing any origin is safe; it lets a UI served
    // elsewhere (`pnpm dev`) connect.
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::any())
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
        ])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE])
        .allow_private_network(true);

    let mut api = core::routes();
    for (needs, routes) in FEATURE_ROUTES {
        if features.has_all(needs) {
            api = api.merge(routes());
        }
    }
    let (api, _) = api.split_for_parts();
    // `/auth` sits outside the password check: the UI asks it whether to show the
    // password form before trying, so a locked Deck is not a 401 in the console.
    // It is readable from any page, also in open mode: after a settings change moved the
    // daemon (another port or address), the UI waits there for `started` to change. It
    // tells only whether a password is needed and when the daemon started.
    let auth_info = Router::new()
        .route("/auth", axum::routing::get(auth_info))
        .layer(
            CorsLayer::new()
                .allow_origin(AllowOrigin::any())
                .allow_methods([Method::GET])
                .allow_private_network(true),
        );
    let api = if app.password.is_some() {
        api.route_layer(middleware::from_fn_with_state(app.clone(), auth))
            .layer(cors)
            .merge(auth_info)
    } else {
        api.route_layer(middleware::from_fn(same_site_only))
            .merge(auth_info)
    }
    .with_state(app.clone());

    let mut router = Router::new().nest("/api", api);
    #[cfg(feature = "mcp")]
    if features.has(Feature::Mcp) {
        // Same checks as /api: the password (with lockout), or open mode's same-site rule.
        let mcp = Router::new().route_service("/mcp", crate::mcp::service(mcp_engine));
        let mcp = if app.password.is_some() {
            mcp.route_layer(middleware::from_fn_with_state(app.clone(), auth))
        } else {
            mcp.route_layer(middleware::from_fn(same_site_only))
        };
        router = router.merge(mcp);
    }
    if let Some(dir) = web {
        router = router.fallback_service(
            Router::new()
                // The build writes a .gz next to each asset; browsers that accept gzip get
                // it, which cuts the first load over the LAN about 4x.
                .fallback_service(ServeDir::new(dir).precompressed_gzip())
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
        let (stream, peer) = match listener.accept().await {
            Ok(c) => c,
            Err(e) => {
                // Out of file descriptors or a connection reset before it was taken: the
                // listener itself is fine, so wait a moment and go on.
                eprintln!("accepting a connection: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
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

pub use openapi::openapi;

#[cfg(test)]
mod tests;
