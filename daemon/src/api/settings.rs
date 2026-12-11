//! The settings file from the web (`--settings`): read without its secrets, changed key
//! by key, applied by the daemon restarting itself.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::{ApiError, ApiResult, App, Body, blocking};
use crate::settings::{self, Changed, Env, Settings, Store};

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(get_settings, put_settings))
        .routes(routes!(generate_password))
}

/// The file key a change names in the API (`settings::api_name`). `enabled` is never one:
/// switching dowserd on and off is the Decky plugin starting it.
fn file_key(api: &str) -> Option<&'static str> {
    settings::KEYS
        .iter()
        .copied()
        .find(|&k| k != "enabled" && settings::api_name(k) == api)
}

/// The settings, without the password and the upload token.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct View {
    /// Whether the Decky plugin starts dowserd (changed only in the panel).
    enabled: bool,
    port: u16,
    /// `all`, `localhost` or one of `ips`.
    listen: String,
    /// Whether a password is saved (it always is once the file exists).
    password_set: bool,
    require_password: bool,
    /// Every user's processes, not only the `deck` user's.
    all_users: bool,
    /// Scan threads, 1 to `cpus`; null: one per CPU.
    workers: Option<usize>,
    /// Find what writes and code injection.
    debugger: bool,
    /// The MCP endpoint for AI agents (`/mcp`).
    mcp: bool,
    /// The MCP code injection tools (only with `mcp` and `debugger`).
    mcp_inject: bool,
    /// Shared knowledge repositories, `owner/name[@branch]`, the default first.
    repos: Vec<String>,
    /// Whether an upload token is saved.
    repo_token_set: bool,
    /// The process name patterns never listed, the built-in list unless `hiddenCustom`.
    hidden: Vec<String>,
    hidden_custom: bool,
    /// This machine's LAN addresses, for `listen`.
    ips: Vec<String>,
    /// CPUs, the most `workers` can be.
    cpus: usize,
}

impl View {
    fn new(s: &Settings, env: &Env) -> Self {
        Self {
            enabled: s.enabled,
            port: s.port,
            listen: s.listen.clone(),
            password_set: !s.password.is_empty(),
            require_password: s.require_password,
            all_users: s.all_users,
            workers: s.workers,
            debugger: s.debugger,
            mcp: s.mcp,
            mcp_inject: s.mcp_inject,
            repos: s.repos.clone(),
            repo_token_set: !s.repo_token.is_empty(),
            hidden: s.hidden_list(env),
            hidden_custom: s.hidden.is_some(),
            ips: env.ips.clone(),
            cpus: env.cpus,
        }
    }
}

/// A change: only the settings given, each checked; null `workers` is one thread per
/// CPU, null `hidden` the built-in list, an empty `repoToken` removes the token.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
struct Patch {
    /// 1024 to 65535.
    port: Option<u16>,
    /// `all`, `localhost` or one of the machine's LAN addresses (`ips`).
    listen: Option<String>,
    /// At least 12 characters, no whitespace.
    password: Option<String>,
    require_password: Option<bool>,
    all_users: Option<bool>,
    workers: Option<usize>,
    debugger: Option<bool>,
    mcp: Option<bool>,
    mcp_inject: Option<bool>,
    /// At most 8, `owner/name` or `owner/name@branch`.
    repos: Option<Vec<String>>,
    /// Up to 255 characters without spaces.
    repo_token: Option<String>,
    /// At most 256 patterns of 1 to 64 characters, no commas; `*` matches any run.
    hidden: Option<Vec<String>>,
}

/// Where to find the daemon once it restarted.
#[derive(Serialize, ToSchema)]
struct Reconnect {
    /// The address to use; null keeps the one used now (it listens on every interface).
    host: Option<String>,
    port: u16,
}

/// What a change did.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct Saved {
    settings: View,
    /// The daemon restarts to apply it, about a second after this answer; `GET /api/auth`'s
    /// `started` changes once it is back.
    restart: bool,
    /// Where it answers after the restart (only with `restart`).
    reconnect: Option<Reconnect>,
    /// Whether the restarted daemon asks for a password.
    auth: bool,
    /// The restarted daemon asks for another password than the one in use.
    password_changed: bool,
    /// The new password, from `POST /api/settings/password` only: the one time it is sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    password: Option<String>,
}

fn store(app: &App) -> ApiResult<Arc<Store>> {
    app.settings.clone().ok_or_else(|| {
        ApiError(
            StatusCode::NOT_FOUND,
            "not_found",
            "dowserd was started without --settings: its command line sets its configuration"
                .into(),
        )
    })
}

fn io_error(e: std::io::Error) -> ApiError {
    ApiError(
        StatusCode::INTERNAL_SERVER_ERROR,
        "failed",
        format!("the settings file: {e}"),
    )
}

/// Runs a change off the async workers and logs it by key, never by value.
async fn change(
    app: &App,
    keys: Vec<String>,
    f: impl FnOnce(&mut Settings, &Env) -> Result<(), String> + Send + 'static,
) -> ApiResult<(Changed, Env)> {
    let store = store(app)?;
    let (r, env) = blocking(move || (store.change(f), store.env())).await?;
    let c = r.map_err(|e| match e {
        Ok(msg) => ApiError::bad_request(msg),
        Err(e) => io_error(e),
    })?;
    eprintln!(
        "dowserd: settings changed from the web ({}){}",
        keys.join(", "),
        if c.restart { "; restarting" } else { "" }
    );
    Ok((c, env))
}

fn saved(c: Changed, env: &Env, password: Option<String>) -> Saved {
    let s = &c.settings;
    Saved {
        reconnect: c.restart.then(|| Reconnect {
            host: settings::reconnect_host(&s.listen),
            port: s.port,
        }),
        restart: c.restart,
        auth: s.require_password,
        password_changed: c.password_changed,
        password,
        settings: View::new(s, env),
    }
}

/// The settings (the Decky panel's), without the password and the upload token.
///
/// `404` when dowserd was started without `--settings`.
#[utoipa::path(get, path = "/settings", responses((status = 200, body = View)))]
async fn get_settings(State(app): State<App>) -> ApiResult<Json<View>> {
    let store = store(&app)?;
    let (s, env) = blocking(move || (store.load(), store.env())).await?;
    Ok(Json(View::new(&s.map_err(io_error)?, &env)))
}

/// Changes some settings.
///
/// All or nothing: `400` names every bad key. A change the running daemon cannot take as it
/// is (most are, as the configuration is read at start) restarts it once answered: the job
/// ends, a paused game is resumed and hooks are taken out, as on SIGTERM; `reconnect` says
/// where it answers then. `enabled` is changed only in the Decky panel. `404` when dowserd
/// was started without `--settings`.
#[utoipa::path(put, path = "/settings", request_body = Patch,
    responses((status = 200, body = Saved)))]
async fn put_settings(
    State(app): State<App>,
    Body(patch): Body<Map<String, Value>>,
) -> ApiResult<Json<Saved>> {
    let mut changes = Vec::new();
    let mut keys = Vec::new();
    let mut errors = Vec::new();
    for (k, v) in patch {
        match file_key(&k) {
            Some(file) => {
                changes.push((file, v));
                keys.push(k);
            }
            None if k == "enabled" => {
                errors.push("enabled: switched on and off in the Decky panel".to_string())
            }
            None => errors.push(format!("{k}: unknown setting")),
        }
    }
    if !errors.is_empty() {
        return Err(ApiError::bad_request(errors.join("; ")));
    }
    let (c, env) = change(&app, keys, move |s, env| {
        s.patch_as(
            changes.iter().map(|(k, v)| (*k, v)),
            env,
            settings::api_name,
        )
    })
    .await?;
    Ok(Json(saved(c, &env, None)))
}

/// Saves a new random password and sends it back, this once.
///
/// It is required at once when a password is (the daemon restarts, `passwordChanged`),
/// otherwise once Require password is switched on. `404` when dowserd was started without
/// `--settings`.
#[utoipa::path(post, path = "/settings/password", responses((status = 200, body = Saved)))]
async fn generate_password(State(app): State<App>) -> ApiResult<Json<Saved>> {
    let password = settings::new_password().map_err(io_error)?;
    let p = password.clone();
    let (c, env) = change(&app, vec!["password".into()], move |s, _| {
        s.password = p;
        Ok(())
    })
    .await?;
    Ok(Json(saved(c, &env, Some(password))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_documents_every_key_by_its_api_name() {
        let schema = serde_json::to_value(<Patch as utoipa::PartialSchema>::schema()).unwrap();
        let mut documented: Vec<&str> = schema["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let mut keys: Vec<String> = settings::KEYS
            .iter()
            .filter_map(|k| file_key(&settings::api_name(k)).map(settings::api_name))
            .collect();
        documented.sort();
        keys.sort();
        assert_eq!(documented, keys);
        assert_eq!(file_key("requirePassword"), Some("require_password"));
        assert_eq!(file_key("enabled"), None);
        assert_eq!(file_key("require_password"), None);
    }
}
