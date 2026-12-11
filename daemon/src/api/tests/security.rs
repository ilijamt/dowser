//! Auth, lockout, CORS, open mode and static files.

use super::*;

#[tokio::test]
async fn auth_is_required() {
    let t = setup();
    let (s, v) = t
        .call_from([10, 0, 0, 3], "GET", "/api/status", None, None)
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert!(v["error"].is_string());
    let (s, _) = t
        .call_from([10, 0, 0, 3], "GET", "/api/status", Some("nope"), None)
        .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, v) = t.call("GET", "/api/status", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["process"], Value::Null);
    // Whether a password is needed can be asked without one, and costs no try.
    for _ in 0..12 {
        let (s, v) = t
            .call_from([10, 0, 0, 4], "GET", "/api/auth", None, None)
            .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["password"], true);
    }
    let (s, _) = t
        .call_from([10, 0, 0, 4], "GET", "/api/status", Some(PASS), None)
        .await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn lockout_after_ten_wrong_passwords() {
    let t = setup();
    let ip = [10, 0, 0, 9];
    for _ in 0..10 {
        let (s, _) = t
            .call_from(ip, "GET", "/api/status", Some("bad"), None)
            .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }
    let (s, _) = t
        .call_from(ip, "GET", "/api/status", Some(PASS), None)
        .await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    // Other clients are unaffected.
    let (s, _) = t.call("GET", "/api/status", None).await;
    assert_eq!(s, StatusCode::OK);
}

#[test]
fn password_compare_needs_the_same_length() {
    let pw = b"correct horse";
    assert!(crate::api::same_password(pw, pw));
    for given in [
        &b""[..],
        b"correct",
        b"correct horsE",
        b"correct horse!",
        b"correct horse\0",
    ] {
        assert!(!crate::api::same_password(given, pw), "{given:?}");
    }
}

#[tokio::test]
async fn cors_preflight_and_security_headers() {
    let t = setup();
    let req = Request::builder()
        .method("OPTIONS")
        .uri("/api/status")
        .header("origin", "http://192.168.1.5:5173")
        .header("access-control-request-method", "GET")
        .header("access-control-request-headers", "authorization")
        .header("access-control-request-private-network", "true")
        .body(HttpBody::empty())
        .unwrap();
    let res = t.router.clone().oneshot(req).await.unwrap();
    assert!(res.status().is_success());
    let h = res.headers();
    assert_eq!(h["access-control-allow-origin"], "*");
    assert_eq!(h["access-control-allow-private-network"], "true");
    assert_eq!(h["x-content-type-options"], "nosniff");
    assert_eq!(h["referrer-policy"], "no-referrer");
}

#[tokio::test]
async fn static_files_send_gzip_when_accepted() {
    let dir = TempDir::new("web-gz");
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::write(dir.join("index.html"), "<html>").unwrap();
    std::fs::write(dir.join("assets/app.js"), "plain").unwrap();
    std::fs::write(dir.join("assets/app.js.gz"), "gzipped").unwrap();
    let host = FakeHost { procs: Vec::new() };
    let app = router(
        Engine::with_meminfo(Arc::new(host), Config::with_workers(1), || None),
        Some(PASS),
        Some(&dir),
    );
    let get = |gzip: bool| {
        let mut req = Request::builder().uri("/assets/app.js");
        if gzip {
            req = req.header(header::ACCEPT_ENCODING, "gzip, deflate");
        }
        app.clone().oneshot(req.body(HttpBody::empty()).unwrap())
    };

    let res = get(true).await.unwrap();
    assert_eq!(res.headers()[header::CONTENT_ENCODING], "gzip");
    assert!(
        res.headers()[header::CACHE_CONTROL]
            .to_str()
            .unwrap()
            .contains("immutable")
    );
    let body = axum::body::to_bytes(res.into_body(), 1024).await.unwrap();
    assert_eq!(&body[..], b"gzipped");

    let res = get(false).await.unwrap();
    assert_eq!(res.headers().get(header::CONTENT_ENCODING), None);
    let body = axum::body::to_bytes(res.into_body(), 1024).await.unwrap();
    assert_eq!(&body[..], b"plain");
}

fn open_router() -> Router {
    let host = FakeHost { procs: Vec::new() };
    router(
        Engine::with_meminfo(Arc::new(host), Config::with_workers(1), || None),
        None,
        None,
    )
}

async fn open_call(headers: &[(&str, &str)], method: &str) -> axum::http::Response<HttpBody> {
    open_call_to("/api/status", headers, method).await
}

async fn open_call_to(
    path: &str,
    headers: &[(&str, &str)],
    method: &str,
) -> axum::http::Response<HttpBody> {
    let mut req = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let mut req = req.body(HttpBody::empty()).unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([10, 0, 0, 2], 50000))));
    open_router().oneshot(req).await.unwrap()
}

#[tokio::test]
async fn open_mode_needs_no_password_but_stays_same_site() {
    for host in [
        "192.168.1.20:8787",
        "steamdeck:8787",
        "steamdeck.local:8787",
        "[fe80::1]:8787",
        "localhost",
    ] {
        let res = open_call(&[("host", host)], "GET").await;
        assert_eq!(res.status(), StatusCode::OK, "{host}");
    }
    let res = open_call_to("/api/auth", &[("host", "steamdeck")], "GET").await;
    let body = axum::body::to_bytes(res.into_body(), 1 << 10)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["password"],
        false
    );
    let res = open_call(
        &[
            ("host", "192.168.1.20:8787"),
            ("origin", "http://192.168.1.20:8787"),
        ],
        "GET",
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);

    // A public domain rebound to the Deck, a foreign origin, or no Host at all.
    for headers in [
        vec![("host", "evil.example.com:8787")],
        vec![
            ("host", "192.168.1.20:8787"),
            ("origin", "https://evil.example.com"),
        ],
        vec![],
    ] {
        let res = open_call(&headers, "GET").await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "{headers:?}");
    }
    // No CORS in open mode.
    let res = open_call(
        &[
            ("host", "192.168.1.20:8787"),
            ("origin", "https://evil.example.com"),
            ("access-control-request-method", "GET"),
        ],
        "OPTIONS",
    )
    .await;
    assert!(res.headers().get("access-control-allow-origin").is_none());
}
