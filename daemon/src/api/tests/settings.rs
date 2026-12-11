//! The settings routes: secrets kept out, changes checked, the restart asked for, and the
//! same access rules as every other route.

use super::*;
use crate::settings::{Env, Settings, Store};

fn env() -> Env {
    Env {
        ips: vec!["192.168.1.5".into()],
        cpus: 4,
        default_hidden: vec!["steam".into()],
    }
}

/// A router with a settings file whose password is `PASS` (required unless `open`).
fn with_settings(name: &str, open: bool) -> (Router, Arc<Store>, TempDir) {
    let dir = TempDir::new(&format!("settings-{name}"));
    let path = dir.join("settings.json");
    let mut s = Settings::load(&path, &env()).unwrap();
    s.password = PASS.into();
    s.require_password = !open;
    s.repo_token = "ghp_secret_token".into();
    s.save(&path).unwrap();
    let launch = s.launch();
    let store = Arc::new(Store::new(path, launch.clone()).with_env(env()));
    let host = FakeHost { procs: Vec::new() };
    let engine = Engine::with_meminfo(Arc::new(host), Config::with_workers(1), || None);
    let r = router_with(
        engine,
        launch.password.as_deref(),
        None,
        Some(store.clone()),
    );
    (r, store, dir)
}

async fn send(
    r: &Router,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let body = match body {
        Some(b) => {
            req = req.header("content-type", "application/json");
            HttpBody::from(b.to_string())
        }
        None => HttpBody::empty(),
    };
    let mut req = req.body(body).unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([10, 0, 0, 2], 50000))));
    let res = r.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

const AUTH: (&str, &str) = ("authorization", "Bearer correct-horse-battery");

#[tokio::test]
async fn get_hides_the_secrets() {
    let (r, store, _dir) = with_settings("get", false);
    let (s, v) = send(&r, "GET", "/api/settings", &[AUTH], None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["passwordSet"], true);
    assert_eq!(v["repoTokenSet"], true);
    assert_eq!(v["requirePassword"], true);
    assert_eq!(v["cpus"], 4);
    assert_eq!(v["ips"], json!(["192.168.1.5"]));
    assert_eq!(v["hidden"], json!(["steam"]));
    let text = v.to_string();
    assert!(
        !text.contains(PASS) && !text.contains("ghp_secret_token"),
        "{text}"
    );
    assert!(v.get("password").is_none() && v.get("repoToken").is_none());
    assert!(!store.restart_pending());
}

#[tokio::test]
async fn put_checks_every_key_and_changes_nothing_on_error() {
    let (r, store, _dir) = with_settings("put-bad", false);
    for (body, needle) in [
        (json!({"port": 80}), "port:"),
        (json!({"port": 9000, "workers": 5}), "workers:"),
        (json!({"listen": "10.9.9.9"}), "listen:"),
        (json!({"password": "short"}), "password:"),
        (json!({"requirePassword": "no"}), "requirePassword:"),
        (json!({"repos": ["a/b/c"]}), "repos:"),
        (json!({"hidden": ["a,b"]}), "hidden:"),
        (json!({"enabled": false}), "Decky panel"),
        (json!({"bogus": 1}), "bogus: unknown setting"),
    ] {
        let (s, v) = send(&r, "PUT", "/api/settings", &[AUTH], Some(body.clone())).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(v["code"], "bad_request");
        assert!(v["error"].as_str().unwrap().contains(needle), "{body}: {v}");
    }
    let (_, v) = send(&r, "PUT", "/api/settings", &[AUTH], Some(json!("x"))).await;
    assert_eq!(v["code"], "bad_request");
    let (_, v) = send(&r, "GET", "/api/settings", &[AUTH], None).await;
    assert_eq!(v["port"], 8787);
    assert!(!store.restart_pending());
}

#[tokio::test]
async fn a_change_is_saved_and_asks_for_a_restart() {
    let (r, store, dir) = with_settings("put", false);
    // Nothing the running daemon uses: saved, no restart.
    let (s, v) = send(
        &r,
        "PUT",
        "/api/settings",
        &[AUTH],
        Some(json!({"repos": ["ilijamt/dowser-packs"]})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["restart"], false);
    assert!(v["reconnect"].is_null());
    assert!(!store.restart_pending());

    let body = json!({"port": 9000, "listen": "192.168.1.5", "workers": 2, "allUsers": true,
        "hidden": ["foo"], "mcp": true});
    let (s, v) = send(&r, "PUT", "/api/settings", &[AUTH], Some(body)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["restart"], true);
    assert_eq!(v["reconnect"], json!({"host": "192.168.1.5", "port": 9000}));
    assert_eq!(v["auth"], true);
    assert_eq!(v["passwordChanged"], false);
    assert_eq!(v["settings"]["hiddenCustom"], true);
    assert!(store.restart_pending());

    let file: Value =
        serde_json::from_slice(&std::fs::read(dir.join("settings.json")).unwrap()).unwrap();
    assert_eq!(file["port"], 9000);
    assert_eq!(file["all_users"], true);
    assert_eq!(file["password"], PASS, "kept in the file");
    assert_eq!(file["repo_token"], "ghp_secret_token");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("settings.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // Write-only secrets: set, never echoed.
    let body = json!({"password": "another-long-one", "repoToken": "ghp_new_token"});
    let (s, v) = send(&r, "PUT", "/api/settings", &[AUTH], Some(body)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["passwordChanged"], true);
    assert!(
        !v.to_string().contains("another-long-one") && !v.to_string().contains("ghp_new_token")
    );
}

#[tokio::test]
async fn generate_sends_the_new_password_once() {
    let (r, store, dir) = with_settings("generate", false);
    let (s, v) = send(&r, "POST", "/api/settings/password", &[AUTH], None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let pw = v["password"].as_str().unwrap();
    assert_eq!(pw.len(), 16);
    assert_eq!(v["passwordChanged"], true);
    assert!(store.restart_pending());
    let file: Value =
        serde_json::from_slice(&std::fs::read(dir.join("settings.json")).unwrap()).unwrap();
    assert_eq!(file["password"], pw);
    let (_, v) = send(&r, "GET", "/api/settings", &[AUTH], None).await;
    assert!(!v.to_string().contains(pw));
}

#[tokio::test]
async fn the_password_is_still_required() {
    let (r, store, _dir) = with_settings("auth", false);
    let (s, _) = send(&r, "GET", "/api/settings", &[], None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let wrong = ("authorization", "Bearer nope");
    let (s, _) = send(
        &r,
        "PUT",
        "/api/settings",
        &[wrong],
        Some(json!({"requirePassword": false})),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = send(&r, "POST", "/api/settings/password", &[], None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert!(!store.restart_pending());
}

#[tokio::test]
async fn open_mode_changes_settings_but_only_same_site() {
    let (r, store, _dir) = with_settings("open", true);
    let host = ("host", "192.168.1.5:8787");
    let (s, v) = send(&r, "GET", "/api/settings", &[host], None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["requirePassword"], false);

    // Another site, or a public name rebound to the Deck, is refused.
    let evil = ("origin", "http://evil.example");
    let (s, _) = send(
        &r,
        "PUT",
        "/api/settings",
        &[host, evil],
        Some(json!({"port": 9000})),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let public = ("host", "deck.example.com:8787");
    let (s, _) = send(
        &r,
        "PUT",
        "/api/settings",
        &[public],
        Some(json!({"port": 9000})),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = send(&r, "POST", "/api/settings/password", &[host, evil], None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert!(!store.restart_pending());

    let own = ("origin", "http://192.168.1.5:8787");
    let (s, v) = send(
        &r,
        "PUT",
        "/api/settings",
        &[host, own],
        Some(json!({"requirePassword": true})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        (v["restart"].clone(), v["auth"].clone()),
        (json!(true), json!(true))
    );
    assert_eq!(v["passwordChanged"], true);
    assert!(store.restart_pending());
}

#[tokio::test]
async fn auth_tells_any_page_when_the_daemon_started() {
    let (r, _, _dir) = with_settings("started", true);
    let (s, v) = send(
        &r,
        "GET",
        "/api/auth",
        &[
            ("host", "deck.example.com"),
            ("origin", "http://elsewhere:8788"),
        ],
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["password"], false);
    assert!(v["started"].as_u64().unwrap() > 0);
}

#[tokio::test]
async fn without_a_settings_file_there_is_nothing_to_change() {
    let t = setup();
    let (s, v) = t.call("GET", "/api/settings", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(v["code"], "not_found");
    let (s, _) = t
        .call("PUT", "/api/settings", Some(json!({"port": 9000})))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}
