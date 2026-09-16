use std::sync::Arc;
use std::time::Duration;

use axum::body::Body as HttpBody;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;
use crate::memory::{FakeMemory, Memory};
use crate::process::{FakeHost, ProcInfo};

const PASS: &str = "correct-horse-battery";
const BASE: u64 = 0x10000;

/// A data folder for one test, removed when dropped (also when the test fails).
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("dowser-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }
}

impl std::ops::Deref for TempDir {
    type Target = std::path::Path;
    fn deref(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A Game.exe image (an `MZ` header) of `len` bytes holding 8-byte `pointers` at offsets.
fn pe_image(len: usize, pointers: &[(usize, u64)]) -> Vec<u8> {
    let mut image = vec![0u8; len];
    image[..2].copy_from_slice(b"MZ");
    for &(at, p) in pointers {
        image[at..at + 8].copy_from_slice(&p.to_le_bytes());
    }
    image
}

/// A heap region of `len` bytes holding int32 `values` at offsets.
fn heap(len: usize, values: &[(usize, i32)]) -> Vec<u8> {
    let mut heap = vec![0u8; len];
    for &(at, v) in values {
        heap[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    heap
}

struct T {
    router: Router,
    mem: Arc<FakeMemory>,
    // Only the catcher test (debugger) shuts the engine down.
    #[cfg_attr(not(feature = "debugger"), allow(dead_code))]
    engine: Arc<Engine>,
}

fn setup() -> T {
    let mut bytes = vec![0u8; 1 << 16];
    bytes[0x40..0x44].copy_from_slice(&123456i32.to_le_bytes());
    bytes[0x80..0x84].copy_from_slice(&87.5f32.to_le_bytes());
    setup_with(FakeMemory::new().with_region(BASE, bytes))
}

fn setup_with(mem: FakeMemory) -> T {
    setup_data(mem, None)
}

fn setup_data(mem: FakeMemory, data: Option<std::path::PathBuf>) -> T {
    setup_features(mem, data, &[])
}

/// With every feature this build has, but `disabled` (`--disable`).
fn setup_features(mem: FakeMemory, data: Option<std::path::PathBuf>, disabled: &[Feature]) -> T {
    let mem = Arc::new(mem);
    let host = FakeHost {
        procs: vec![(
            ProcInfo {
                pid: 42,
                name: "Game.exe".into(),
                cmdline: r"Z:\Game.exe".into(),
            },
            mem.clone() as Arc<dyn crate::memory::Memory>,
        )],
    };
    let engine = Engine::with_meminfo(Arc::new(host), 2, 0, || None);
    let has_data = data.is_some();
    if let Some(d) = data {
        engine.set_data_dir(d);
    }
    engine.start_freezer();
    T {
        router: router(
            engine.clone(),
            Some(PASS),
            None,
            Features::new(disabled, has_data),
        ),
        mem,
        engine,
    }
}

impl T {
    async fn call_from(
        &self,
        ip: [u8; 4],
        method: &str,
        path: &str,
        pass: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path);
        if let Some(p) = pass {
            req = req.header("authorization", format!("Bearer {p}"));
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
            .insert(ConnectInfo(SocketAddr::from((ip, 50000))));
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.call_from([10, 0, 0, 2], method, path, Some(PASS), body)
            .await
    }

    async fn scan(&self, body: Value) -> Value {
        let (s, v) = self.call("POST", "/api/scan", Some(body)).await;
        assert_eq!(s, StatusCode::ACCEPTED, "{v}");
        self.wait_idle().await
    }

    /// Polls until no job runs and returns the status.
    async fn wait_idle(&self) -> Value {
        for _ in 0..1000 {
            let (_, st) = self.call("GET", "/api/status", None).await;
            if st["job"].is_null() {
                return st;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the job did not finish");
    }

    /// Applies preset `name` and waits for the job: its items.
    async fn apply_preset(&self, name: &str, body: Value) -> Value {
        let url = format!("/api/unity/presets/{name}/apply");
        let (s, v) = self.call("POST", &url, Some(body)).await;
        assert_eq!(s, StatusCode::ACCEPTED, "{v}");
        self.wait_idle().await;
        let (s, v) = self.call("GET", &url, None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["running"], false, "{v}");
        v["items"].clone()
    }

    async fn attach(&self) {
        let (s, v) = self
            .call("POST", "/api/attach", Some(json!({"pid": 42})))
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }

    fn read_i32(&self, addr: u64) -> i32 {
        let mut b = [0u8; 4];
        self.mem.read_at(addr, &mut b);
        i32::from_le_bytes(b)
    }
}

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
async fn bad_input() {
    let t = setup();
    let (s, v) = t
        .call(
            "POST",
            "/api/scan",
            Some(json!({"type": "int32", "op": "eq", "value": "1"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("attach"));

    let (s, _) = t.call("POST", "/api/attach", Some(json!({"pid": 7}))).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, v) = t
        .call("POST", "/api/attach", Some(json!({"pid": "x"})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].is_string());
    t.attach().await;

    for body in [
        json!({"type": "int32", "op": "eq", "value": "1.5"}),
        json!({"type": "uint8", "op": "eq", "value": "300"}),
        json!({"type": "int32", "op": "changed"}),
        json!({"type": "int33", "op": "eq", "value": "1"}),
    ] {
        let (s, v) = t.call("POST", "/api/scan", Some(body.clone())).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body} -> {v}");
        assert!(v["error"].is_string());
    }
    let (s, _) = t
        .call(
            "POST",
            "/api/write",
            Some(json!({"address": "nothex", "type": "int32", "value": "1"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = t
        .call("PATCH", "/api/watch/99", Some(json!({"frozen": true})))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn scan_lifecycle_write_and_freeze() {
    let t = setup();
    let (s, v) = t
        .call("POST", "/api/attach", Some(json!({"pid": 42})))
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["name"], "Game.exe");

    let st = t
        .scan(json!({"type": "int32", "op": "eq", "value": "123456"}))
        .await;
    assert_eq!(st["count"], 1);
    assert_eq!(st["scans"], 1);
    assert_eq!(st["type"], "int32");
    assert_eq!(st["process"]["alive"], true);

    let (_, page) = t.call("GET", "/api/results", None).await;
    assert_eq!(page["total"], 1);
    let addr = format!("0x{:x}", BASE + 0x40);
    assert_eq!(page["items"][0]["address"], addr.as_str());
    assert_eq!(page["items"][0]["value"], "123456");

    t.mem
        .write_at(BASE + 0x40, &123457i32.to_le_bytes())
        .unwrap();
    let st = t
        .scan(json!({"type": "int32", "op": "increased_by", "value": "1"}))
        .await;
    assert_eq!(st["count"], 1);
    let (_, page) = t.call("GET", "/api/results?offset=0&limit=5", None).await;
    assert_eq!(page["items"][0]["previous"], "123457");

    // Type is fixed after the first scan; `any` only as a first scan.
    let (s, _) = t
        .call(
            "POST",
            "/api/scan",
            Some(json!({"type": "int16", "op": "eq", "value": "1"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = t
        .call(
            "POST",
            "/api/scan",
            Some(json!({"type": "int32", "op": "any"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    let (s, _) = t
        .call(
            "POST",
            "/api/write",
            Some(json!({"address": addr, "type": "int32", "value": "999"})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(t.read_i32(BASE + 0x40), 999);
    let (_, v) = t
        .call("POST", "/api/write-all", Some(json!({"value": "1000"})))
        .await;
    assert_eq!(v["written"], 1);
    assert_eq!(t.read_i32(BASE + 0x40), 1000);

    let (s, v) = t
        .call(
            "POST",
            "/api/watch",
            Some(json!({"address": addr, "type": "int32", "label": "gold"})),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED);
    let id = v["id"].as_u64().unwrap();
    let (s, _) = t
        .call(
            "PATCH",
            &format!("/api/watch/{id}"),
            Some(json!({"frozen": true, "value": "4242"})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    t.mem.write_at(BASE + 0x40, &1i32.to_le_bytes()).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(t.read_i32(BASE + 0x40), 4242);
    let (_, list) = t.call("GET", "/api/watch", None).await;
    assert_eq!(list[0]["frozen"], true);
    assert_eq!(list[0]["value"], "4242");
    assert_eq!(list[0]["label"], "gold");

    t.call(
        "PATCH",
        &format!("/api/watch/{id}"),
        Some(json!({"frozen": false})),
    )
    .await;
    t.mem.write_at(BASE + 0x40, &1i32.to_le_bytes()).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(t.read_i32(BASE + 0x40), 1);
    let (s, _) = t.call("DELETE", &format!("/api/watch/{id}"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    let (s, _) = t.call("POST", "/api/reset", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["type"], Value::Null);
    let st = t
        .scan(json!({"type": "float32", "op": "eq", "value": "87.5"}))
        .await;
    assert_eq!(st["count"], 1);
}

#[tokio::test]
async fn conflicts_while_scanning_and_stop() {
    let t = setup();
    t.attach().await;
    t.mem.set_read_delay(Duration::from_millis(400));
    let (s, _) = t
        .call(
            "POST",
            "/api/scan",
            Some(json!({"type": "int32", "op": "any"})),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    for (m, p, b) in [
        (
            "POST",
            "/api/scan",
            Some(json!({"type": "int32", "op": "eq", "value": "1"})),
        ),
        ("POST", "/api/attach", Some(json!({"pid": 42}))),
        ("POST", "/api/reset", None),
        ("GET", "/api/results", None),
        ("POST", "/api/write-all", Some(json!({"value": "1"}))),
        ("POST", "/api/undo", None),
        ("POST", "/api/detach", None),
    ] {
        let (s, _) = t.call(m, p, b).await;
        assert_eq!(s, StatusCode::CONFLICT, "{m} {p}");
    }
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["scanning"], true);
    let (s, _) = t.call("POST", "/api/stop", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    t.mem.set_read_delay(Duration::ZERO);
    let st = t.wait_idle().await;
    assert_eq!(st["error"], "stopped");
    assert_eq!(st["type"], Value::Null);
    let st = t.scan(json!({"type": "int32", "op": "any"})).await;
    assert_eq!(st["error"], Value::Null);
    assert_eq!(st["count"], (1 << 16) / 4);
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
        Engine::with_meminfo(Arc::new(host), 1, 0, || None),
        Some(PASS),
        Some(&dir),
        Features::new(&[], false),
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
        Engine::with_meminfo(Arc::new(host), 1, 0, || None),
        None,
        None,
        Features::new(&[], false),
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

#[tokio::test]
async fn undo_restores_the_previous_results() {
    let t = setup();
    t.attach().await;
    let (s, _) = t.call("POST", "/api/undo", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    let st = t.scan(json!({"type": "int32", "op": "any"})).await;
    assert_eq!(st["canUndo"], false); // a first scan is undone with Reset
    let all = st["count"].clone();

    t.mem.write_at(BASE + 0x40, &5i32.to_le_bytes()).unwrap();
    let st = t.scan(json!({"type": "int32", "op": "changed"})).await;
    assert_eq!(st["count"], 1);
    assert_eq!(st["scans"], 2);
    assert_eq!(st["canUndo"], true);

    let (s, _) = t.call("POST", "/api/undo", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["count"], all);
    assert_eq!(st["scans"], 1);
    assert_eq!(st["canUndo"], false);
    // Previous values are the snapshot's, so the same search finds the change again.
    let (_, page) = t.call("GET", "/api/results?offset=16&limit=1", None).await;
    assert_eq!(page["items"][0]["address"], format!("0x{:x}", BASE + 0x40));
    assert_eq!(page["items"][0]["previous"], "123456");
    let (s, _) = t.call("POST", "/api/undo", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let st = t.scan(json!({"type": "int32", "op": "changed"})).await;
    assert_eq!(st["count"], 1);

    // Reset drops the copy.
    t.call("POST", "/api/reset", None).await;
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["canUndo"], false);
}

#[tokio::test]
async fn detach_releases_the_process_and_stops_freezing() {
    let t = setup();
    t.attach().await;
    t.scan(json!({"type": "int32", "op": "eq", "value": "123456"}))
        .await;
    let addr = format!("0x{:x}", BASE + 0x40);
    let (_, v) = t
        .call(
            "POST",
            "/api/watch",
            Some(json!({"address": addr, "type": "int32"})),
        )
        .await;
    let id = v["id"].as_u64().unwrap();
    t.call(
        "PATCH",
        &format!("/api/watch/{id}"),
        Some(json!({"frozen": true, "value": "7"})),
    )
    .await;

    let (s, _) = t.call("POST", "/api/detach", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["process"], Value::Null);
    assert_eq!(st["count"], 0);
    let (_, list) = t.call("GET", "/api/watch", None).await;
    assert_eq!(list, json!([]));
    t.mem.write_at(BASE + 0x40, &1i32.to_le_bytes()).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(t.read_i32(BASE + 0x40), 1);
}

#[tokio::test]
async fn compare_to_first_scan_over_the_api() {
    let t = setup();
    t.attach().await;
    let st = t
        .scan(json!({"type": "int32", "op": "eq", "value": "123456"}))
        .await;
    assert_eq!(st["canCompareFirst"], true);
    t.mem.write_at(BASE + 0x40, &7i32.to_le_bytes()).unwrap();
    t.scan(json!({"type": "int32", "op": "changed"})).await;
    t.mem
        .write_at(BASE + 0x40, &123456i32.to_le_bytes())
        .unwrap();
    let st = t
        .scan(json!({"type": "int32", "op": "unchanged", "compareFirst": true}))
        .await;
    assert_eq!(st["count"], 1);
    assert_eq!(st["error"], Value::Null);
    t.call("POST", "/api/reset", None).await;
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["canCompareFirst"], false);
}

#[tokio::test]
async fn modules_need_a_process() {
    let t = setup();
    let (s, _) = t.call("GET", "/api/modules", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    t.attach().await;
    let (s, v) = t.call("GET", "/api/modules", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v, json!([])); // fake regions are anonymous
}

#[tokio::test]
async fn pause_holds_the_game_only_while_scanning() {
    let t = setup();
    t.attach().await;
    t.mem.set_read_delay(Duration::from_millis(200));
    let (s, _) = t
        .call(
            "POST",
            "/api/scan",
            Some(json!({"type": "int32", "op": "eq", "value": "123456", "pause": true})),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(t.mem.is_paused());
    t.mem.set_read_delay(Duration::ZERO);
    let st = t.wait_idle().await;
    assert_eq!(st["count"], 1);
    assert!(!t.mem.is_paused());
}

#[tokio::test]
async fn strings_over_the_api() {
    let t = setup();
    t.mem.write_at(BASE + 0x100, b"dowser!").unwrap();
    t.attach().await;
    let st = t
        .scan(json!({"type": "utf8", "op": "eq", "value": "dowser"}))
        .await;
    assert_eq!(st["count"], 1);
    let (_, page) = t.call("GET", "/api/results", None).await;
    assert_eq!(page["items"][0]["value"], "dowser");
    let addr = page["items"][0]["address"].as_str().unwrap().to_string();
    let (s, _) = t
        .call(
            "POST",
            "/api/watch",
            Some(json!({"address": addr, "type": "utf8", "label": "name"})),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED);
    let (s, v) = t
        .call(
            "POST",
            "/api/watch",
            Some(json!({"address": addr, "type": "bytes"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, _) = t
        .call(
            "POST",
            "/api/write",
            Some(json!({"address": addr, "type": "utf8", "value": "DOWSER"})),
        )
        .await;
    assert!(s.is_success());
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(w[0]["value"], "DOWSER");
    assert_eq!(w[0]["length"], 6);
    let (s, v) = t
        .call(
            "POST",
            "/api/scan",
            Some(json!({"type": "utf8", "op": "eq", "value": "DOWSERS"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("length is fixed"));
}

#[tokio::test]
async fn saved_scans_and_all_types() {
    let t = setup();
    t.attach().await;
    let (s, _) = t
        .call("POST", "/api/saved", Some(json!({"name": "start"})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "nothing to save yet");
    let st = t
        .scan(json!({"type": "all", "op": "eq", "value": "123456"}))
        .await;
    assert_eq!(st["type"], "all");
    assert!(st["count"].as_u64().unwrap() >= 2); // int32 and int64 views at least
    let (_, page) = t.call("GET", "/api/results", None).await;
    let types: Vec<_> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["type"].as_str().unwrap().to_string())
        .collect();
    assert!(types.contains(&"int32".to_string()));

    let (s, _) = t
        .call("POST", "/api/saved", Some(json!({"name": "start"})))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["saved"], json!(["start"]));

    let (s, v) = t
        .call(
            "POST",
            "/api/scan",
            Some(json!({"type": "all", "op": "unchanged", "compareTo": "nope"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    t.mem.write_at(BASE + 0x40, &1i32.to_le_bytes()).unwrap();
    t.scan(json!({"type": "all", "op": "changed"})).await;
    t.mem
        .write_at(BASE + 0x40, &123456i32.to_le_bytes())
        .unwrap();
    let st = t
        .scan(json!({"type": "all", "op": "unchanged", "compareTo": "start"}))
        .await;
    assert!(st["count"].as_u64().unwrap() >= 1);

    let (s, _) = t.call("DELETE", "/api/saved/start", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = t.call("DELETE", "/api/saved/start", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = t
        .call("POST", "/api/saved", Some(json!({"name": "again"})))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    t.call("POST", "/api/reset", None).await;
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["saved"], json!([]));
}

#[tokio::test]
async fn kill_ends_the_process() {
    let t = setup();
    let (s, _) = t.call("POST", "/api/kill", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "needs a process");
    t.attach().await;
    t.mem.set_read_delay(Duration::from_millis(20));
    let (s, _) = t
        .call(
            "POST",
            "/api/scan",
            Some(json!({"type": "int32", "op": "any"})),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let (s, _) = t.call("POST", "/api/kill", None).await;
    assert_eq!(s, StatusCode::CONFLICT, "not while a job reads it");
    t.call("POST", "/api/stop", None).await;
    t.mem.set_read_delay(Duration::ZERO);
    t.wait_idle().await;
    let (s, _) = t.call("POST", "/api/kill", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["process"]["alive"], false);
}

#[tokio::test]
async fn pause_and_resume_by_hand() {
    let t = setup();
    let (s, _) = t
        .call("POST", "/api/pause", Some(json!({"paused": true})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "needs a process");
    t.attach().await;
    t.call("POST", "/api/pause", Some(json!({"paused": true})))
        .await;
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["paused"], true);
    assert!(t.mem.is_paused());
    // A scan with "pause" leaves a game the user paused paused.
    t.scan(json!({"type": "int32", "op": "eq", "value": "123456", "pause": true}))
        .await;
    assert!(t.mem.is_paused());
    t.call("POST", "/api/pause", Some(json!({"paused": false})))
        .await;
    assert!(!t.mem.is_paused());
    // Detaching resumes it.
    t.call("POST", "/api/pause", Some(json!({"paused": true})))
        .await;
    t.call("POST", "/api/detach", None).await;
    assert!(!t.mem.is_paused());
}

#[tokio::test]
async fn search_tabs_are_independent() {
    let t = setup();
    t.attach().await;
    let (s, v) = t.call("POST", "/api/tabs", None).await;
    assert_eq!(s, StatusCode::CREATED);
    let tab2 = v["id"].as_u64().unwrap();
    assert_eq!(tab2, 2);

    // Tab 1: int32, tab 2: float32.
    t.scan(json!({"type": "int32", "op": "eq", "value": "123456"}))
        .await;
    let (s, _) = t
        .call(
            "POST",
            &format!("/api/scan?tab={tab2}"),
            Some(json!({"type": "float32", "op": "eq", "value": "87.5"})),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    t.wait_idle().await;
    let (_, st) = t
        .call("GET", &format!("/api/status?tab={tab2}"), None)
        .await;
    assert_eq!(
        (st["tab"].as_u64(), st["type"].as_str()),
        (Some(tab2), Some("float32"))
    );
    assert_eq!(st["tabs"].as_array().unwrap().len(), 2);
    let (_, st1) = t.call("GET", "/api/status?tab=1", None).await;
    assert_eq!(st1["type"], "int32");
    let (_, page) = t
        .call("GET", &format!("/api/results?tab={tab2}"), None)
        .await;
    assert_eq!(page["items"][0]["value"], "87.5");

    // One scan at a time; other tabs stay browsable meanwhile.
    t.mem.set_read_delay(Duration::from_millis(300));
    let (s, _) = t
        .call(
            "POST",
            "/api/scan?tab=1",
            Some(json!({"type": "int32", "op": "unchanged"})),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let (s, _) = t
        .call(
            "POST",
            &format!("/api/scan?tab={tab2}"),
            Some(json!({"type": "float32", "op": "unchanged"})),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, _) = t.call("DELETE", "/api/tabs/1", None).await;
    assert_eq!(s, StatusCode::CONFLICT, "its scan is running");
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["scanningTab"], 1);
    // Reads live values through the slow fake, so it goes last.
    let (s, _) = t
        .call("GET", &format!("/api/results?tab={tab2}"), None)
        .await;
    assert_eq!(s, StatusCode::OK);
    t.mem.set_read_delay(Duration::ZERO);
    t.wait_idle().await;

    // Reset touches only its own tab; the last tab cannot be closed.
    t.call("POST", &format!("/api/reset?tab={tab2}"), None)
        .await;
    let (_, st1) = t.call("GET", "/api/status?tab=1", None).await;
    assert_eq!(st1["type"], "int32");
    let (s, _) = t.call("DELETE", &format!("/api/tabs/{tab2}"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = t.call("DELETE", "/api/tabs/1", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = t.call("GET", "/api/status?tab=9", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn watch_through_module_and_pointers() {
    // Game.exe's image at 0x1000 holds a pointer at +0x10 to an object on the heap at
    // 0x20000; the value sits at +0x8 in the object.
    const HEAP: u64 = 0x20000;
    let mut image = pe_image(0x1000, &[(0x10, HEAP)]);
    image[0x100..0x104].copy_from_slice(&777i32.to_le_bytes());
    let heap = heap(0x1000, &[(0x8, 50), (0x808, 60)]);
    let t = setup_with(
        FakeMemory::new()
            .with_file(0x1000, image, "/games/Game.exe")
            .with_region(HEAP, heap),
    );
    t.attach().await;

    let (s, _) = t
        .call(
            "POST",
            "/api/watch",
            Some(json!({"base": "game.exe+0x10", "offsets": ["0x8"], "type": "int32", "label": "hp"})),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED);
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(w[0]["base"], "game.exe+0x10");
    assert_eq!(w[0]["offsets"], json!(["0x8"]));
    assert_eq!(w[0]["address"], "0x20008");
    assert_eq!(w[0]["value"], "50");
    let id = w[0]["id"].as_u64().unwrap();

    // Freeze, then the game moves the object: the freeze follows the pointer.
    t.call(
        "PATCH",
        &format!("/api/watch/{id}"),
        Some(json!({"value": "99", "frozen": true})),
    )
    .await;
    t.mem
        .write_at(0x1010, &(HEAP + 0x800).to_le_bytes())
        .unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(t.read_i32(HEAP + 0x808), 99);
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(w[0]["address"], "0x20808");

    // A broken chain shows no address or value, and cannot be written.
    t.mem.write_at(0x1010, &0u64.to_le_bytes()).unwrap();
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(
        (w[0]["address"].clone(), w[0]["value"].clone()),
        (Value::Null, Value::Null)
    );
    let (s, _) = t
        .call(
            "PATCH",
            &format!("/api/watch/{id}"),
            Some(json!({"value": "1"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // Changing the location; a missing module resolves to nothing.
    let (s, _) = t
        .call(
            "PATCH",
            &format!("/api/watch/{id}"),
            Some(json!({"base": "Game.exe+0x100", "offsets": [], "frozen": false})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(w[0]["value"], "777");
    t.call(
        "POST",
        "/api/watch",
        Some(json!({"base": "Other.dll+0x10", "type": "int32"})),
    )
    .await;
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(w[1]["address"], Value::Null);
    let (s, _) = t
        .call(
            "POST",
            "/api/watch",
            Some(json!({"base": "0xzz", "type": "int32"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // Results inside the image carry their module+offset; heap results do not.
    let st = t
        .scan(json!({"type": "int32", "op": "eq", "value": "777"}))
        .await;
    assert_eq!(st["count"], 1);
    let (_, page) = t.call("GET", "/api/results", None).await;
    assert_eq!(page["items"][0]["static"], "Game.exe+0x100");
    t.call("POST", "/api/reset", None).await;
    t.scan(json!({"type": "int32", "op": "eq", "value": "60"}))
        .await;
    let (_, page) = t.call("GET", "/api/results", None).await;
    assert_eq!(page["items"][0].get("static"), None);
}

#[tokio::test]
async fn pointer_scan_lifecycle() {
    const HEAP: u64 = 0x20000;
    let image = pe_image(0x1000, &[(0x10, HEAP)]);
    let heap = heap(0x1000, &[(0x8, 50)]);
    let t = setup_with(
        FakeMemory::new()
            .with_file(0x1000, image, "/games/Game.exe")
            .with_region(HEAP, heap),
    );
    let (s, _) = t
        .call("POST", "/api/pointers", Some(json!({"address": "0x20008"})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "needs a process");
    t.attach().await;
    for bad in [
        json!({"address": "20008"}),
        json!({"address": "0x20008", "maxDepth": 0}),
        json!({"address": "0x20008", "module": "Other.dll"}),
    ] {
        let (s, v) = t.call("POST", "/api/pointers", Some(bad)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    }

    // While the map is built, other jobs and paths wait.
    t.mem.set_read_delay(Duration::from_millis(100));
    let (s, _) = t
        .call(
            "POST",
            "/api/pointers",
            Some(json!({"address": "0x20008", "maxDepth": 3})),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["job"], "pointers");
    for (m, p, b) in [
        (
            "POST",
            "/api/scan",
            Some(json!({"type": "int32", "op": "eq", "value": "1"})),
        ),
        ("POST", "/api/pointers", Some(json!({"address": "0x20008"}))),
        ("GET", "/api/pointers", None),
        ("POST", "/api/detach", None),
    ] {
        let (s, _) = t.call(m, p, b).await;
        assert_eq!(s, StatusCode::CONFLICT, "{m} {p}");
    }
    t.mem.set_read_delay(Duration::ZERO);
    let st = t.wait_idle().await;
    assert_eq!(st["pointers"][0]["address"], "0x20008");
    assert_eq!(st["pointers"][0]["count"], 1);
    assert_eq!(st["pointers"][0]["error"], Value::Null);

    let (s, p) = t.call("GET", "/api/pointers?type=int32", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(p["total"], 1);
    assert_eq!(p["items"][0]["base"], "Game.exe+0x10");
    assert_eq!(p["items"][0]["offsets"], json!(["0x8"]));
    assert_eq!(p["items"][0]["address"], "0x20008");
    assert_eq!(p["items"][0]["value"], "50");

    let (s, _) = t.call("DELETE", "/api/pointers", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["pointers"][0]["address"], Value::Null);
    assert_eq!(st["pointers"][0]["count"], 0);
}

#[tokio::test]
async fn pointer_rescan_after_a_restart() {
    // Two static pointers to the object at 0x20000; the value sits at +0x8.
    const HEAP: u64 = 0x20000;
    let image = pe_image(0x1000, &[(0x10, HEAP), (0x20, HEAP)]);
    let heap = heap(0x1000, &[(0x8, 12345)]);
    let t = setup_with(
        FakeMemory::new()
            .with_file(0x1000, image, "/games/Game.exe")
            .with_region(HEAP, heap),
    );
    t.attach().await;
    let (s, v) = t
        .call(
            "POST",
            "/api/pointers/rescan",
            Some(json!({"address": "0x20008"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "nothing to rescan yet: {v}");
    t.call(
        "POST",
        "/api/pointers",
        Some(json!({"address": "0x20008", "maxDepth": 1})),
    )
    .await;
    assert_eq!(t.wait_idle().await["pointers"][0]["count"], 2);

    // "Restart": attach again (the paths stay), the object now lives at 0x20800 and only
    // the pointer at +0x10 follows it.
    t.attach().await;
    t.mem
        .write_at(0x1010, &(HEAP + 0x800).to_le_bytes())
        .unwrap();
    t.mem.write_at(0x20808, &12345i32.to_le_bytes()).unwrap();
    t.mem.write_at(0x20008, &0i32.to_le_bytes()).unwrap();

    for bad in [
        json!({}),
        json!({"address": "0x20808", "type": "int32", "value": "1"}),
        json!({"type": "int32"}),
        json!({"type": "bytes", "value": "12 34"}),
    ] {
        let (s, v) = t.call("POST", "/api/pointers/rescan", Some(bad)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    }
    let (s, _) = t
        .call(
            "POST",
            "/api/pointers/rescan",
            Some(json!({"type": "int32", "value": "12345"})),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let st = t.wait_idle().await;
    assert_eq!(st["pointers"][0]["count"], 1);
    assert_eq!(st["pointers"][0]["rescans"], 1);
    let (_, p) = t.call("GET", "/api/pointers?type=int32", None).await;
    assert_eq!(p["items"][0]["base"], "Game.exe+0x10");
    assert_eq!(p["items"][0]["address"], "0x20808");

    // By address; a wrong one leaves nothing.
    t.call(
        "POST",
        "/api/pointers/rescan",
        Some(json!({"address": "0x20808"})),
    )
    .await;
    let st = t.wait_idle().await;
    assert_eq!(
        (
            st["pointers"][0]["count"].clone(),
            st["pointers"][0]["address"].clone()
        ),
        (json!(1), json!("0x20808"))
    );
    t.call(
        "POST",
        "/api/pointers/rescan",
        Some(json!({"address": "0x30000"})),
    )
    .await;
    assert_eq!(t.wait_idle().await["pointers"][0]["count"], 0);
}

/// Two static pointers (Game.exe+0x10, +0x20) to an object at 0x20000 holding 7 at +0x8,
/// attached and pointer-scanned for 0x20008 into tab 1.
async fn two_paths(data: Option<std::path::PathBuf>) -> T {
    const HEAP: u64 = 0x20000;
    let image = pe_image(0x1000, &[(0x10, HEAP), (0x20, HEAP)]);
    let heap = heap(0x1000, &[(0x8, 7)]);
    let t = setup_data(
        FakeMemory::new()
            .with_file(0x1000, image, "/games/Game.exe")
            .with_region(HEAP, heap),
        data,
    );
    t.attach().await;
    t.call(
        "POST",
        "/api/pointers",
        Some(json!({"address": "0x20008", "maxDepth": 1})),
    )
    .await;
    assert_eq!(t.wait_idle().await["pointers"][0]["count"], 2);
    t
}

#[tokio::test]
async fn pointer_stability_check() {
    let t = two_paths(None).await;
    for bad in [
        json!({"address": "0x20008", "seconds": 0}),
        json!({"address": "0x20008", "seconds": 301}),
        json!({"type": "int32", "value": "7", "seconds": 5}),
    ] {
        let (s, v) = t.call("POST", "/api/pointers/rescan", Some(bad)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    }

    // The pointer at +0x20 breaks for a moment, between the checks at 0 s and 2 s.
    let (s, _) = t
        .call(
            "POST",
            "/api/pointers/rescan",
            Some(json!({"address": "0x20008", "seconds": 2})),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["phase"], "rescan");
    // The paths still count while they are checked.
    assert_eq!(st["pointers"][0]["count"], 2);
    let (s, _) = t
        .call(
            "POST",
            "/api/pointers/rescan",
            Some(json!({"address": "0x20008"})),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT);
    t.mem.write_at(0x1020, &0u64.to_le_bytes()).unwrap();
    tokio::time::sleep(Duration::from_millis(1200)).await;
    t.mem.write_at(0x1020, &0x20000u64.to_le_bytes()).unwrap();
    let st = t.wait_idle().await;
    assert_eq!(st["pointers"][0]["count"], 1);
    assert_eq!(st["pointers"][0]["rescans"], 1);
    assert_eq!(st["pointers"][0]["stopped"], false);
    let (_, p) = t.call("GET", "/api/pointers", None).await;
    assert_eq!(p["items"][0]["base"], "Game.exe+0x10");

    // Stop ends it early and keeps the paths.
    t.call(
        "POST",
        "/api/pointers/rescan",
        Some(json!({"address": "0x20008", "seconds": 300})),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    t.call("POST", "/api/stop", None).await;
    let st = t.wait_idle().await;
    assert_eq!(st["pointers"][0]["count"], 1);
    assert_eq!(st["pointers"][0]["stopped"], true);
    assert_eq!(st["pointers"][0]["error"], Value::Null);
}

#[tokio::test]
async fn where_the_paths_lead() {
    let t = two_paths(None).await;
    let (s, v) = t.call("GET", "/api/pointers/targets", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        v,
        json!({"total": 2, "resolved": 2, "unresolved": 0,
            "targets": [{"address": "0x20008", "count": 2}]})
    );

    t.mem.write_at(0x1020, &0x20800u64.to_le_bytes()).unwrap();
    let (_, v) = t.call("GET", "/api/pointers/targets?tab=1", None).await;
    assert_eq!(
        v["targets"],
        json!([{"address": "0x20008", "count": 1}, {"address": "0x20808", "count": 1}])
    );
    let (_, v) = t.call("GET", "/api/pointers/targets?limit=1", None).await;
    assert_eq!(v["targets"].as_array().unwrap().len(), 1);

    // A null pointer ends the chain.
    t.mem.write_at(0x1020, &0u64.to_le_bytes()).unwrap();
    let (_, v) = t.call("GET", "/api/pointers/targets", None).await;
    assert_eq!(
        (v["resolved"].clone(), v["unresolved"].clone()),
        (json!(1), json!(1))
    );

    let (_, v) = t.call("POST", "/api/pointer-tabs", None).await;
    let (_, v) = t
        .call(
            "GET",
            &format!("/api/pointers/targets?tab={}", v["id"]),
            None,
        )
        .await;
    assert_eq!(v["total"], 0);
    let (s, _) = t.call("GET", "/api/pointers/targets?tab=99", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn compare_with_a_saved_list() {
    let dir = TempDir::new("compare");
    let t = two_paths(Some(dir.to_path_buf())).await;
    let lists = dir.join("Game.exe/pointers");
    std::fs::create_dir_all(&lists).unwrap();
    std::fs::write(
        lists.join("other run.txt"),
        "# dowser pointer list\ngame.exe+0x20 0x8\nGame.exe+0x30 0x8\nGame.exe+0x10 0x8 0x0\n",
    )
    .unwrap();
    let compare = async |tab: u64, name: &str| {
        t.call(
            "POST",
            &format!("/api/pointers/compare?tab={tab}"),
            Some(json!({ "name": name })),
        )
        .await
    };
    let (s, _) = compare(1, "missing").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = compare(1, "../x").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (_, v) = t.call("POST", "/api/pointer-tabs", None).await;
    let (s, _) = compare(v["id"].as_u64().unwrap(), "other run").await;
    assert_eq!(
        s,
        StatusCode::BAD_REQUEST,
        "an empty tab has nothing to compare"
    );

    // Busy while the tab's job runs.
    t.call(
        "POST",
        "/api/pointers/rescan",
        Some(json!({"address": "0x20008", "seconds": 300})),
    )
    .await;
    let (s, _) = compare(1, "other run").await;
    assert_eq!(s, StatusCode::CONFLICT);
    t.call("POST", "/api/stop", None).await;
    t.wait_idle().await;

    let (s, v) = compare(1, "other run").await;
    assert_eq!((s, v), (StatusCode::OK, json!({"kept": 1})));
    let (_, p) = t.call("GET", "/api/pointers", None).await;
    assert_eq!(p["total"], 1);
    assert_eq!(p["items"][0]["base"], "Game.exe+0x20");
}

#[tokio::test]
async fn pointer_tabs_save_and_load() {
    const HEAP: u64 = 0x20000;
    let image = pe_image(0x1000, &[(0x10, HEAP), (0x20, HEAP)]);
    let heap = heap(0x1000, &[(0x8, 7)]);
    let mem = || {
        FakeMemory::new()
            .with_file(0x1000, image.clone(), "/games/Game.exe")
            .with_region(HEAP, heap.clone())
    };
    // Without --data, the files feature is off.
    let t = setup_with(mem());
    t.attach().await;
    let (s, v) = t.call("GET", "/api/files/pointers", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");

    let dir = TempDir::new("api");
    let t = setup_data(mem(), Some(dir.to_path_buf()));
    let (s, _) = t.call("GET", "/api/files/pointers", None).await;
    assert_eq!(
        s,
        StatusCode::BAD_REQUEST,
        "needs a process for the game folder"
    );
    t.attach().await;

    // Two tabs, each with its own paths.
    let (s, v) = t.call("POST", "/api/pointer-tabs", None).await;
    assert_eq!(s, StatusCode::CREATED);
    let tab2 = v["id"].as_u64().unwrap();
    assert_eq!(tab2, 2);
    t.call(
        "POST",
        "/api/pointers?tab=1",
        Some(json!({"address": "0x20008", "maxDepth": 1})),
    )
    .await;
    let st = t.wait_idle().await;
    assert_eq!(st["pointers"][0]["count"], 2);
    assert_eq!(st["pointers"][1]["count"], 0);
    let (_, p) = t
        .call("GET", &format!("/api/pointers?tab={tab2}"), None)
        .await;
    assert_eq!(p["total"], 0);

    // Save tab 1, load it into tab 2.
    for bad in ["../x", "", ".h"] {
        let (s, _) = t
            .call(
                "POST",
                "/api/files/pointers?tab=1",
                Some(json!({"name": bad})),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad:?}");
    }
    let (s, v) = t
        .call(
            "POST",
            "/api/files/pointers?tab=1",
            Some(json!({"name": "hp run 1"})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let text = std::fs::read_to_string(dir.join("Game.exe/pointers/hp run 1.txt")).unwrap();
    assert!(text.contains("# address 0x20008\n"), "{text}");
    assert!(text.contains("Game.exe+0x10 0x8\n"), "{text}");
    let (_, files) = t.call("GET", "/api/files/pointers", None).await;
    assert_eq!(files[0]["name"], "hp run 1");
    let (s, v) = t
        .call(
            "POST",
            &format!("/api/files/pointers/load?tab={tab2}"),
            Some(json!({"name": "hp run 1"})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["pointers"][1]["count"], 2);
    assert_eq!(st["pointers"][1]["file"], "hp run 1");
    assert_eq!(st["pointers"][1]["address"], "0x20008");
    let (_, p) = t
        .call("GET", &format!("/api/pointers?tab={tab2}&type=int32"), None)
        .await;
    assert_eq!(p["items"][0]["value"], "7");

    // A rescan in tab 2 leaves tab 1 alone.
    t.mem.write_at(0x1020, &0u64.to_le_bytes()).unwrap();
    t.call(
        "POST",
        &format!("/api/pointers/rescan?tab={tab2}"),
        Some(json!({"address": "0x20008"})),
    )
    .await;
    let st = t.wait_idle().await;
    assert_eq!(
        (
            st["pointers"][0]["count"].clone(),
            st["pointers"][1]["count"].clone()
        ),
        (json!(2), json!(1))
    );

    // Bad files, missing files, deleting.
    std::fs::write(dir.join("Game.exe/pointers/bad.txt"), "Game.exe+0x10 zz\n").unwrap();
    let (s, v) = t
        .call(
            "POST",
            "/api/files/pointers/load",
            Some(json!({"name": "bad"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("line 1"), "{v}");
    let (s, _) = t
        .call(
            "POST",
            "/api/files/pointers/load",
            Some(json!({"name": "none"})),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = t.call("DELETE", "/api/files/pointers/bad", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, files) = t.call("GET", "/api/files/pointers", None).await;
    assert_eq!(files.as_array().unwrap().len(), 1);

    // Tabs: closing, the last one stays; attach keeps them.
    t.attach().await;
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["pointers"].as_array().unwrap().len(), 2);
    let (s, _) = t.call("DELETE", "/api/pointer-tabs/1", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = t
        .call("DELETE", &format!("/api/pointer-tabs/{tab2}"), None)
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn watch_lists_save_and_load() {
    let dir = TempDir::new("watch");
    let t = setup_data(
        FakeMemory::new().with_region(BASE, vec![0u8; 0x1000]),
        Some(dir.to_path_buf()),
    );
    t.attach().await;
    let (s, _) = t
        .call("POST", "/api/files/watch", Some(json!({"name": "empty"})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "nothing to save");
    t.call(
        "POST",
        "/api/watch",
        Some(json!({"base": "0x10010", "type": "int32", "label": "gold"})),
    )
    .await;
    t.call(
        "POST",
        "/api/watch",
        Some(json!({"base": "Game.exe+0x10", "offsets": ["0x54", "-0x8"], "type": "utf8", "length": 6, "label": "name"})),
    )
    .await;
    let (_, w) = t.call("GET", "/api/watch", None).await;
    let id = w[0]["id"].as_u64().unwrap();
    t.call(
        "PATCH",
        &format!("/api/watch/{id}"),
        Some(json!({"value": "42", "frozen": true, "group": " Resources "})),
    )
    .await;
    // Order: the string first; an order that misses an entry is refused.
    let id2 = w[1]["id"].as_u64().unwrap();
    let (s, _) = t
        .call("POST", "/api/watch/order", Some(json!({"ids": [id2]})))
        .await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, _) = t
        .call("POST", "/api/watch/order", Some(json!({"ids": [id2, id]})))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, v) = t
        .call("POST", "/api/files/watch", Some(json!({"name": "run"})))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let (_, files) = t.call("GET", "/api/files/watch", None).await;
    assert_eq!(files[0]["name"], "run");

    // Attaching clears the list; loading brings it back, unfrozen.
    t.attach().await;
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(w, json!([]));
    let (s, v) = t
        .call(
            "POST",
            "/api/files/watch/load",
            Some(json!({"name": "run"})),
        )
        .await;
    assert_eq!((s, v), (StatusCode::OK, json!({"loaded": 2})));
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(w[1]["label"], "gold");
    assert_eq!(w[1]["value"], "42");
    assert_eq!(w[1]["frozen"], false);
    assert_eq!(w[1]["group"], "Resources");
    assert_eq!(w[0]["group"], "");
    assert_eq!(w[0]["base"], "Game.exe+0x10");
    assert_eq!(w[0]["offsets"], json!(["0x54", "-0x8"]));
    assert_eq!(
        (w[0]["type"].clone(), w[0]["length"].clone()),
        (json!("utf8"), json!(6))
    );

    std::fs::write(dir.join("Game.exe/watch/bad.json"), "[{\"base\": \"zz\"}]").unwrap();
    let (s, _) = t
        .call(
            "POST",
            "/api/files/watch/load",
            Some(json!({"name": "bad"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = t.call("DELETE", "/api/files/watch/run", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn download_and_upload_saved_lists() {
    let dir = TempDir::new("updown");
    let t = setup_data(
        FakeMemory::new().with_region(BASE, vec![0u8; 0x1000]),
        Some(dir.to_path_buf()),
    );
    t.attach().await;
    t.call(
        "POST",
        "/api/watch",
        Some(
            json!({"base": "Game.exe+0x10", "offsets": ["0x54"], "type": "int32", "label": "gold"}),
        ),
    )
    .await;
    t.call("POST", "/api/files/watch", Some(json!({"name": "run"})))
        .await;

    // Download: the file as saved, named for the game.
    let raw = |method: &str, path: &str, body: &str| {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {PASS}"))
            .body(HttpBody::from(body.to_string()))
            .unwrap();
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([10, 0, 0, 2], 50000))));
        t.router.clone().oneshot(req)
    };
    let res = raw("GET", "/api/files/watch/run/content", "")
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()["content-disposition"],
        "attachment; filename=\"Game.exe run.json\""
    );
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
        .await
        .unwrap();
    let list: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(list[0]["label"], "gold");

    // Upload under another name, then load it.
    let res = raw(
        "PUT",
        "/api/files/watch/copy/content",
        std::str::from_utf8(&bytes).unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let (s, v) = t
        .call(
            "POST",
            "/api/files/watch/load",
            Some(json!({"name": "copy"})),
        )
        .await;
    assert_eq!((s, v), (StatusCode::OK, json!({"loaded": 1})));

    // Invalid content, names and kinds are refused and nothing is written.
    for (path, body, want) in [
        (
            "/api/files/watch/bad/content",
            "not json",
            StatusCode::BAD_REQUEST,
        ),
        (
            "/api/files/pointers/bad/content",
            "Game.exe+0x10 zz",
            StatusCode::BAD_REQUEST,
        ),
        (
            "/api/files/watch/..%2Fx/content",
            "[]",
            StatusCode::BAD_REQUEST,
        ),
        ("/api/files/other/x/content", "[]", StatusCode::NOT_FOUND),
    ] {
        let res = raw("PUT", path, body).await.unwrap();
        assert_eq!(res.status(), want, "{path}");
    }
    let (_, files) = t.call("GET", "/api/files/watch", None).await;
    assert_eq!(files.as_array().unwrap().len(), 2);

    // A pointer list round trip, larger than the usual 64 KB body limit.
    let big: String = (0..5000)
        .map(|i| format!("Game.exe+0x{:x} 0x54 0x80\n", i * 8))
        .collect();
    assert!(big.len() > 64 << 10);
    let res = raw("PUT", "/api/files/pointers/big/content", &big)
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let (s, _) = t
        .call(
            "POST",
            "/api/files/pointers/load",
            Some(json!({"name": "big"})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["pointers"][0]["count"], 5000);
    let res = raw("GET", "/api/files/pointers/big/content", "")
        .await
        .unwrap();
    assert_eq!(res.headers()["content-type"], "text/plain; charset=utf-8");
}

#[tokio::test]
async fn tabs_can_be_renamed() {
    let t = setup();
    let (s, _) = t
        .call("PATCH", "/api/tabs/1", Some(json!({"name": " Cogs "})))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = t
        .call(
            "PATCH",
            "/api/pointer-tabs/1",
            Some(json!({"name": "Shells"})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["tabs"][0]["name"], "Cogs");
    assert_eq!(st["pointers"][0]["name"], "Shells");

    // Reset drops the results, not the label.
    let (s, _) = t.call("POST", "/api/reset", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["tabs"][0]["name"], "Cogs");

    let long = "x".repeat(33);
    let (s, _) = t
        .call("PATCH", "/api/tabs/1", Some(json!({"name": long})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = t
        .call("PATCH", "/api/pointer-tabs/9", Some(json!({"name": "x"})))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = t
        .call("PATCH", "/api/tabs/1", Some(json!({"name": ""})))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["tabs"][0]["name"], "");
}

#[tokio::test]
async fn memory_view_reads_around_holes() {
    let mut image = pe_image(0x1000, &[]);
    image[0x10] = 0xab;
    // Two regions with an unmapped page between them.
    let t = setup_with(
        FakeMemory::new()
            .with_file(0x1000, image, "/games/Game.exe")
            .with_region(0x3000, vec![0x11; 0x1000]),
    );
    let (s, _) = t.call("GET", "/api/memory?address=0x1000", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "nothing attached");
    t.attach().await;

    let (s, v) = t
        .call(
            "GET",
            "/api/memory?address=Game.exe%2B0xffe&length=8196",
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["address"], "0x1ffe");
    assert_eq!(v["pointerSize"], 8);
    let data = v["data"].as_str().unwrap();
    assert_eq!(data.len(), 8196 * 2);
    assert_eq!(&data[..4], "0000");
    assert!(data[4..4 + 0x1000 * 2].chars().all(|c| c == '?'));
    assert_eq!(&data[4 + 0x1000 * 2..][..4], "1111");
    let regions = v["regions"].as_array().unwrap();
    assert_eq!(regions.len(), 2);
    assert_eq!(regions[0]["path"], "/games/Game.exe");

    let (_, v) = t
        .call("GET", "/api/memory?address=0x1010&length=1", None)
        .await;
    assert_eq!(v["data"], "ab");
    let (s, _) = t
        .call(
            "POST",
            "/api/write",
            Some(json!({"address": "0x1010", "type": "bytes", "value": "cd"})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, v) = t
        .call("GET", "/api/memory?address=0x1010&length=1", None)
        .await;
    assert_eq!(v["data"], "cd");
    let (s, _) = t
        .call("GET", "/api/memory?address=0x1000&length=70000", None)
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn dissects_structures() {
    let dir = TempDir::new("structs");
    // Two records on the heap, the first pointing at the second and into the image.
    let image = pe_image(0x1000, &[]);
    let mut h = vec![0u8; 0x1000];
    let rec = |h: &mut [u8], at: usize, hp: i32, next: u64| {
        h[at..at + 8].copy_from_slice(&0x10010u64.to_le_bytes());
        h[at + 8..at + 16].copy_from_slice(&next.to_le_bytes());
        h[at + 16..at + 20].copy_from_slice(&hp.to_le_bytes());
        h[at + 20..at + 24].copy_from_slice(&2.5f32.to_le_bytes());
    };
    rec(&mut h, 0x100, 90, 0x20200);
    rec(&mut h, 0x200, 40, 0);
    let t = setup_data(
        FakeMemory::new()
            .with_file(0x10000, image, "/games/Game.exe")
            .executable()
            .with_region(0x20000, h),
        Some(dir.to_path_buf()),
    );
    t.attach().await;

    let (s, v) = t
        .call("GET", "/api/memory/struct?address=0x20100&length=32", None)
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["length"], 32);
    assert_eq!(v["columns"], json!([{"address": "0x20100"}]));
    let f = &v["fields"];
    let types: Vec<&str> = f
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        types,
        ["pointer", "pointer", "int32", "float32", "int32", "int32"]
    );
    let target = &f[0]["cells"][0]["target"];
    assert_eq!(target["static"], "Game.exe+0x10");
    assert_eq!(target["kind"], "code");
    assert_eq!(f[1]["cells"][0]["target"]["kind"], "data");
    assert_eq!(f[2]["cells"][0]["text"], "90");
    assert!(
        f[3]["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["type"] == "int32" && c["text"] == "1075838976")
    );

    // Compare: the two records side by side; only hp and the next pointer differ.
    let (s, v) = t
        .call(
            "POST",
            "/api/memory/struct",
            Some(json!({"addresses": ["0x20100", "0x20200", "0x90000"], "length": 24})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // An address with nothing mapped resolves, but reads as nothing.
    assert_eq!(v["columns"][2], json!({"address": "0x90000"}));
    let differs: Vec<bool> = v["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["differs"].as_bool().unwrap())
        .collect();
    assert_eq!(differs, [false, true, true, false]);
    assert_eq!(v["fields"][2]["cells"][1]["text"], "40");
    assert_eq!(v["fields"][2]["cells"][2]["text"], Value::Null);

    // Nested: follow the next pointer at +8.
    let (_, v) = t
        .call(
            "GET",
            "/api/memory/struct?address=0x20100&offsets=0x8&length=24",
            None,
        )
        .await;
    assert_eq!(v["columns"][0]["address"], "0x20200");
    // Its next pointer is null, so +8 is guessed as two zero ints: hp is the fourth field.
    assert_eq!(v["fields"][3]["offset"], "0x10");
    assert_eq!(v["fields"][3]["cells"][0]["text"], "40");
    // The second record's next is null: nothing there.
    let (_, v) = t
        .call(
            "GET",
            "/api/memory/struct?address=0x20200&offsets=0x8",
            None,
        )
        .await;
    assert_eq!(v["columns"][0]["address"], Value::Null);

    // A structure fixes hp as uint16 and names it; the rest is still guessed.
    for bad in [
        json!({"fields": [{"offset": "0x0", "type": "int64"}, {"offset": "0x4", "type": "int32"}]}),
        json!({"fields": [{"offset": "0x0", "type": "all"}]}),
        json!({"fields": [{"offset": "0x0", "type": "utf8"}]}),
    ] {
        let (s, _) = t.call("PUT", "/api/structs/Rec", Some(bad)).await;
        assert!(s.is_client_error(), "{s}");
    }
    let def = json!({"fields": [
        {"offset": "0x10", "name": "hp", "type": "uint16"},
        {"offset": "0x8", "name": "next", "type": "pointer", "struct": "Rec"},
    ]});
    let (s, v) = t.call("PUT", "/api/structs/Rec", Some(def)).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let (_, v) = t.call("GET", "/api/structs", None).await;
    assert_eq!(v[0]["fields"][0]["name"], "next", "sorted by offset");
    let (s, v) = t
        .call(
            "GET",
            "/api/memory/struct?address=0x20100&length=24&struct=Rec",
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let f = &v["fields"];
    assert_eq!(f[1]["name"], "next");
    assert_eq!(f[1]["struct"], "Rec");
    assert_eq!(f[1]["defined"], true);
    assert_eq!(f[2]["name"], "hp");
    assert_eq!(f[2]["type"], "uint16");
    assert_eq!(f[2]["cells"][0]["text"], "90");
    assert_eq!(f[3]["offset"], "0x12");
    assert_eq!(f[3]["defined"], false);
    let (s, _) = t
        .call(
            "GET",
            "/api/memory/struct?address=0x20100&struct=Nope",
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // Saved with the address list and back; attach clears them.
    let (s, _) = t
        .call("POST", "/api/files/watch", Some(json!({"name": "s"})))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    t.attach().await;
    let (_, v) = t.call("GET", "/api/structs", None).await;
    assert_eq!(v, json!([]));
    let (s, v) = t
        .call("POST", "/api/files/watch/load", Some(json!({"name": "s"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (_, v) = t.call("GET", "/api/structs", None).await;
    assert_eq!(v[0]["name"], "Rec");
    assert_eq!(v[0]["fields"][1]["name"], "hp");
    // An older list without structures loads and leaves none.
    let (s, v) = t
        .call(
            "PUT",
            "/api/files/watch/old/content",
            Some(json!([{"base": "0x20110", "type": "int32", "length": 4}])),
        )
        .await;
    assert!(s.is_success(), "{s} {v}");
    let (s, v) = t
        .call(
            "POST",
            "/api/files/watch/load",
            Some(json!({"name": "old"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (_, v) = t.call("GET", "/api/structs", None).await;
    assert_eq!(v, json!([]));
    t.call("POST", "/api/files/watch/load", Some(json!({"name": "s"})))
        .await;
    let (s, _) = t.call("DELETE", "/api/structs/Rec", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = t.call("DELETE", "/api/structs/Rec", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn disassembles_by_module_offset() {
    let mut image = pe_image(0x1000, &[]);
    // 0x1100: nop; call 0x1200; ret
    image[0x100..0x107].copy_from_slice(&[0x90, 0xe8, 0xfa, 0x00, 0x00, 0x00, 0xc3]);
    let t = setup_with(FakeMemory::new().with_file(0x1000, image, "/games/Game.exe"));
    t.attach().await;

    let (s, v) = t
        .call(
            "GET",
            "/api/memory/disasm?address=Game.exe%2B0x101&count=2",
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        (&v["address"], &v["next"]),
        (&json!("0x1101"), &json!("0x1107"))
    );
    let call = &v["items"][0];
    assert_eq!(call["static"], "Game.exe+0x101");
    assert_eq!(call["bytes"], "e8 fa 00 00 00");
    assert_eq!(
        (&call["target"], &call["targetStatic"]),
        (&json!("0x1200"), &json!("Game.exe+0x200"))
    );
    assert_eq!(v["items"][1]["text"], "ret");

    // One row back from the call: the nop.
    let (_, v) = t
        .call(
            "GET",
            "/api/memory/disasm?address=0x1101&count=2&before=1",
            None,
        )
        .await;
    assert_eq!(v["address"], "0x1100");
    assert_eq!(v["items"][0]["text"], "nop");

    for bad in ["count=0", "count=257", "count=2&before=3"] {
        let (s, _) = t
            .call(
                "GET",
                &format!("/api/memory/disasm?address=0x1100&{bad}"),
                None,
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
    }
}

#[cfg(feature = "debugger")]
#[tokio::test]
async fn find_what_writes() {
    use crate::regs::Regs;
    use crate::trace::RawHit;
    // Game.exe's code at 0x2000: mov [rax],edx (89 10), so rip after it is 0x2002.
    let mut image = vec![0x90u8; 0x2000];
    image[..2].copy_from_slice(b"MZ");
    image[0x1000..0x1002].copy_from_slice(&[0x89, 0x10]);
    // Its caller: call rel32 at 0x2100, so the return address is 0x2105.
    image[0x1100] = 0xe8;
    // The stack: a code address that follows no call (skipped), then the return address.
    let mut stack = vec![0u8; 0x1000];
    stack[0x800..0x808].copy_from_slice(&0x2002u64.to_le_bytes());
    stack[0x810..0x818].copy_from_slice(&0x2105u64.to_le_bytes());
    let t = setup_with(
        FakeMemory::new()
            .with_file(0x1000, image, "/games/Game.exe")
            .executable()
            .with_region(BASE, stack),
    );
    let mut regs = Regs {
        rip: 0x2002,
        ..Regs::default()
    };
    regs.gpr[0] = BASE + 0x40;
    regs.gpr[4] = BASE + 0x800;
    t.mem.set_watch_hits(vec![RawHit { tid: 7, regs }; 3]);
    let body = json!({"address": "0x10040", "kind": "write", "seconds": 1});
    let (s, _) = t.call("POST", "/api/trace", Some(body.clone())).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "nothing attached");
    t.attach().await;
    let (s, _) = t
        .call(
            "POST",
            "/api/trace",
            Some(json!({"address": "0x10042", "kind": "write"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "misaligned for 4 bytes");

    let (s, v) = t.call("POST", "/api/trace", Some(body)).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["job"], "trace");
    let (s, _) = t
        .call("POST", "/api/pause", Some(json!({"paused": true})))
        .await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, _) = t
        .call(
            "POST",
            "/api/scan",
            Some(json!({"type": "int32", "op": "eq", "value": "1"})),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT);

    let mut v = Value::Null;
    for _ in 0..300 {
        (_, v) = t.call("GET", "/api/trace", None).await;
        if v["running"] == false {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(v["running"], false, "{v}");
    assert_eq!(v["hits"], 3);
    let it = &v["items"][0];
    assert_eq!(it["instruction"], "mov [rax],edx");
    assert_eq!(it["address"], "0x2000");
    assert_eq!(it["static"], "Game.exe+0x1000");
    assert_eq!(
        (it["access"].clone(), it["effective"].clone()),
        (json!("write"), json!("0x10040"))
    );
    assert_eq!(it["count"], 3);
    assert_eq!(it["latest"][0], json!({"name": "rax", "value": "0x10040"}));
    assert_eq!(
        it["stacks"],
        json!([{"count": 3, "frames": [{"address": "0x2105", "static": "Game.exe+0x1105", "at": "[rsp+0x10]"}]}])
    );

    // Stop ends a long watch early.
    let (s, _) = t
        .call(
            "POST",
            "/api/trace",
            Some(json!({"address": "0x10040", "kind": "access", "seconds": 60})),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    t.call("POST", "/api/stop", None).await;
    for _ in 0..300 {
        (_, v) = t.call("GET", "/api/trace", None).await;
        if v["running"] == false {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        (v["running"].clone(), v["kind"].clone()),
        (json!(false), json!("access"))
    );
    let (s, _) = t.call("DELETE", "/api/trace", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, v) = t.call("GET", "/api/trace", None).await;
    assert_eq!(v, Value::Null);
}

#[tokio::test]
async fn variables_move_every_entry_that_uses_them() {
    // Game.exe+0x10 points to a table on the heap; entries sit at +0x10c and +0x11c.
    const HEAP: u64 = 0x20000;
    let image = pe_image(0x1000, &[(0x10, HEAP)]);
    let heap = heap(0x2000, &[(0x10c, 30), (0x11c, 10), (0x110c, 31)]);
    let dir = TempDir::new("vars");
    let t = setup_data(
        FakeMemory::new()
            .with_file(0x1000, image, "/games/Game.exe")
            .with_region(HEAP, heap),
        Some(dir.to_path_buf()),
    );
    t.attach().await;

    let (s, _) = t
        .call(
            "POST",
            "/api/watch",
            Some(json!({"base": "$hub+0x10c", "type": "int32", "label": "cogs"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "no such variable yet");
    let (s, _) = t
        .call(
            "PUT",
            "/api/vars/hub",
            Some(json!({"base": "Game.exe+0x10", "offsets": ["0"]})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    for bad in [
        ("/api/vars/1x", json!({"base": "0x10"})),
        ("/api/vars/other", json!({"base": "$hub"})),
    ] {
        let (s, _) = t.call("PUT", bad.0, Some(bad.1)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }
    for (base, label) in [("$hub+0x10c", "cogs"), ("$hub+0x11c", "grass")] {
        t.call(
            "POST",
            "/api/watch",
            Some(json!({"base": base, "type": "int32", "label": label})),
        )
        .await;
    }
    let (_, v) = t.call("GET", "/api/vars", None).await;
    assert_eq!(
        v,
        json!([{"name": "hub", "base": "Game.exe+0x10", "offsets": ["0x0"], "address": "0x20000"}])
    );
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(w[0]["base"], "$hub+0x10c");
    assert_eq!(
        (&w[0]["value"], &w[1]["value"]),
        (&json!("30"), &json!("10"))
    );

    // The table moves: changing the variable moves both entries.
    t.call("PUT", "/api/vars/hub", Some(json!({"base": "0x21000"})))
        .await;
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(w[0]["address"], "0x2110c");
    assert_eq!(w[0]["value"], "31");

    // The memory viewer takes variables too.
    let (s, m) = t
        .call("GET", "/api/memory?address=$hub%2B0x10c&length=4", None)
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(m["address"], "0x2110c");

    let (s, _) = t.call("DELETE", "/api/vars/hub", None).await;
    assert_eq!(s, StatusCode::CONFLICT, "entries still use it");

    // Saved with the list, and replaced by a load.
    t.call("POST", "/api/files/watch", Some(json!({"name": "hub"})))
        .await;
    t.call("PUT", "/api/vars/extra", Some(json!({"base": "0x1"})))
        .await;
    t.call(
        "POST",
        "/api/files/watch/load",
        Some(json!({"name": "hub"})),
    )
    .await;
    let (_, v) = t.call("GET", "/api/vars", None).await;
    assert_eq!(v.as_array().unwrap().len(), 1);
    assert_eq!(v[0]["base"], "0x21000");
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(w[1]["value"], "0");

    for id in [w[0]["id"].as_u64().unwrap(), w[1]["id"].as_u64().unwrap()] {
        t.call("DELETE", &format!("/api/watch/{id}"), None).await;
    }
    let (s, _) = t.call("DELETE", "/api/vars/hub", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = t.call("DELETE", "/api/vars/hub", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[cfg(feature = "debugger")]
#[tokio::test]
async fn conditional_catcher() {
    const PAGE: u64 = 0x40000;
    let mut image = pe_image(0x1000, &[]);
    image[0x200..0x206].copy_from_slice(&[0x89, 0x68, 0x44, 0x89, 0xd8, 0xc3]);
    let t = setup_with(
        FakeMemory::new()
            .with_file(0x1000, image, "/games/Game.exe")
            .with_spare_page(PAGE),
    );
    t.attach().await;
    let put = |when: Value, register: &str| json!({"catch": {"code": "Game.exe+0x200", "register": register, "when": when}});
    for (what, reg) in [
        ("rsp", "rax"),
        ("[rsp+3]", "rax"),
        ("[rbp+8]", "rax"),
        ("[rsp+0x2000]", "rax"),
        ("rcx", "rsp"),
    ] {
        let (s, _) = t
            .call(
                "PUT",
                "/api/vars/obj",
                Some(put(json!({"what": what, "value": "0x1"}), reg)),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{what} {reg}");
    }
    // Only when called from Game.exe+0x300: the return address at [rsp+8].
    let when = json!({"what": "[rsp+0x8]", "value": "Game.exe+0x300"});
    let (s, _) = t
        .call("PUT", "/api/vars/obj", Some(put(when.clone(), "rax")))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, v) = t.call("GET", "/api/vars", None).await;
    assert_eq!(v[0]["catch"]["when"], when);
    let (s, v) = t.call("POST", "/api/vars/obj/install", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let (_, v) = t.call("GET", "/api/vars", None).await;
    let stub: Vec<&str> = v[0]["catch"]["hook"]["stub"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["text"].as_str().unwrap())
        .collect();
    assert_eq!(
        stub[..5],
        [
            "lea rsp,[rsp-80h]",
            "pushfq",
            "push rcx",
            "mov rcx,1300h",
            "cmp [rsp+98h],rcx"
        ]
    );
}

#[cfg(feature = "debugger")]
#[tokio::test]
async fn pointer_catcher_hooks_and_restores_the_code() {
    // Game.exe+0x200 holds `mov [rax+44h],ebp; mov eax,ebx; ret`; the object is on the heap.
    const HEAP: u64 = 0x20000;
    const PAGE: u64 = 0x40000;
    let code = [0x89, 0x68, 0x44, 0x89, 0xd8, 0xc3];
    let mut image = pe_image(0x1000, &[]);
    image[0x200..0x206].copy_from_slice(&code);
    let heap = heap(0x1000, &[(0x44, 9700)]);
    let dir = TempDir::new("catch");
    let t = setup_data(
        FakeMemory::new()
            .with_file(0x1000, image, "/games/Game.exe")
            .with_region(HEAP, heap)
            .with_spare_page(PAGE)
            .with_spare_page(PAGE + 0x1000)
            .with_spare_page(PAGE + 0x2000),
        Some(dir.to_path_buf()),
    );
    t.attach().await;
    let read = |a: u64, n: usize| {
        let mut b = vec![0u8; n];
        t.mem.read_at(a, &mut b);
        b
    };

    let (s, _) = t
        .call(
            "PUT",
            "/api/vars/obj",
            Some(json!({"catch": {"code": "Game.exe+0x200", "register": "eax"}})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "64-bit registers only");
    let (s, _) = t
        .call(
            "PUT",
            "/api/vars/obj",
            Some(json!({"catch": {"code": "Game.exe+0x200", "register": "rax"}})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    t.call(
        "POST",
        "/api/watch",
        Some(json!({"base": "$obj+0x44", "type": "int32", "label": "shells"})),
    )
    .await;
    let (_, v) = t.call("GET", "/api/vars", None).await;
    assert_eq!(
        v[0]["catch"],
        json!({"code": "Game.exe+0x200", "register": "rax", "installed": false})
    );
    assert_eq!(v[0]["address"], Value::Null);

    let (s, _) = t.call("POST", "/api/vars/obj/install", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let patched = read(0x1200, 5);
    assert_eq!(patched[0], 0xe9, "a jmp to the stub");
    let rel = i32::from_le_bytes(patched[1..5].try_into().unwrap());
    assert_eq!(0x1205 + rel as i64, (PAGE + 0x40) as i64);
    // Nothing caught yet: the slot is 0, so the variable does not resolve.
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(w[0]["address"], Value::Null);
    // As if the hook ran with rax = the object.
    t.mem.write_at(PAGE, &HEAP.to_le_bytes()).unwrap();
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(
        (&w[0]["address"], &w[0]["value"]),
        (&json!("0x20044"), &json!("9700"))
    );
    let (_, v) = t.call("GET", "/api/vars", None).await;
    assert_eq!(v[0]["catch"]["installed"], true);
    let hook = &v[0]["catch"]["hook"];
    assert_eq!(hook["slot"], format!("0x{PAGE:x}"));
    assert_eq!(hook["original"][0]["address"], "0x1200");
    assert_eq!(
        hook["patch"][0]["bytes"].as_str().unwrap().len(),
        14,
        "e9 + rel32"
    );
    assert!(
        hook["patch"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("jmp")
    );
    assert_eq!(hook["stub"][0]["text"], format!("mov [{PAGE:X}h],rax"));

    // Saved with the list as a definition; loading does not install it.
    t.call("POST", "/api/files/watch", Some(json!({"name": "c"})))
        .await;
    let (s, _) = t.call("POST", "/api/vars/obj/uninstall", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(read(0x1200, 6), code, "the original bytes are back");
    t.call("POST", "/api/files/watch/load", Some(json!({"name": "c"})))
        .await;
    let (_, v) = t.call("GET", "/api/vars", None).await;
    assert_eq!(v[0]["catch"]["installed"], false);
    assert_eq!(v[0]["catch"]["code"], "Game.exe+0x200");

    // Detach restores the code too.
    t.call("POST", "/api/vars/obj/install", None).await;
    assert_eq!(read(0x1200, 1), [0xe9]);
    t.call("POST", "/api/detach", None).await;
    assert_eq!(read(0x1200, 6), code);

    // And so does dowserd stopping (SIGTERM), also while a game is paused.
    t.attach().await;
    t.call(
        "PUT",
        "/api/vars/obj",
        Some(json!({"catch": {"code": "Game.exe+0x200", "register": "rax"}})),
    )
    .await;
    t.call("POST", "/api/vars/obj/install", None).await;
    t.call("POST", "/api/pause", Some(json!({"paused": true})))
        .await;
    assert_eq!(read(0x1200, 1), [0xe9]);
    let e = t.engine.clone();
    tokio::task::spawn_blocking(move || e.shutdown())
        .await
        .unwrap();
    assert_eq!(read(0x1200, 6), code);
    assert!(!t.mem.is_paused());
}

#[tokio::test]
async fn unity_classes() {
    let (mem, _, _) = crate::il2cpp::fake::game();
    let t = setup_with(mem);
    t.attach().await;
    let (s, v) = t.call("GET", "/api/unity", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v,
        json!({"version": 39, "classes": 3, "loaded": 2, "platform": "windows",
               "firstArg": "rcx"})
    );

    let (_, v) = t.call("GET", "/api/unity/classes?q=PLAY", None).await;
    assert_eq!(v["total"], 1);
    assert_eq!(v["items"][0]["name"], "Player");
    assert_eq!(v["items"][0]["namespace"], "Game");
    // Not loaded: listed only with all.
    let (_, v) = t.call("GET", "/api/unity/classes?q=unused", None).await;
    assert_eq!(v["total"], 0);
    let (_, v) = t
        .call("GET", "/api/unity/classes?q=unused&all=true", None)
        .await;
    assert_eq!(v["items"][0]["address"], Value::Null);
    let (s, _) = t.call("GET", "/api/unity/classes/1", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "not loaded yet");

    let (s, c) = t.call("GET", "/api/unity/classes/0", None).await;
    assert_eq!(s, StatusCode::OK, "{c}");
    assert_eq!(c["parent"]["name"], "Int32");
    assert_eq!(
        c["fields"][0],
        json!({"name": "hp", "type": "int", "valueType": "int32", "offset": "0x50",
               "static": false, "literal": false, "address": null})
    );
    assert_eq!(c["fields"][1]["address"], "0x800808");
    assert_eq!(c["methods"][0]["code"], "GameAssembly.dll+0x1800");
    assert_eq!(c["methods"][0]["returns"], "int");
}

#[tokio::test]
async fn unity_native_linux_build() {
    let (mem, _, _) = crate::il2cpp::fake::game_on(true);
    let t = setup_with(mem);
    t.attach().await;
    let (s, v) = t.call("GET", "/api/unity", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        (v["platform"].as_str(), v["firstArg"].as_str()),
        (Some("linux"), Some("rdi"))
    );
    let (_, c) = t.call("GET", "/api/unity/classes/0", None).await;
    assert_eq!(c["methods"][0]["code"], "GameAssembly.so+0x1800");
    assert_eq!(c["fields"][1]["address"], "0x800808");

    let (mem, _) = crate::il2cpp::fake_dict::game_on(true);
    let t = setup_with(mem);
    t.attach().await;
    let (s, v) = t
        .call(
            "POST",
            "/api/watch",
            Some(json!({"base": "Holder::Instance.bag[C]", "type": "uint32", "label": "C"})),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(w[0]["value"], "3");
}

#[tokio::test]
async fn unity_dictionary() {
    use crate::il2cpp::fake_dict::{COPY, game};
    let (mem, _) = game();
    let t = setup_with(mem);
    t.attach().await;
    let at = "/api/unity/dict?at=0x801800";
    let (s, v) = t.call("GET", at, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["name"], "Dictionary<Kind, uint>");
    assert_eq!(
        (v["count"].clone(), v["capacity"].clone()),
        (json!(2), json!(7))
    );
    assert_eq!(
        v["key"]["parts"][0]["choices"],
        json!([{"name": "A", "value": "0"}, {"name": "B", "value": "5"},
               {"name": "C", "value": "7"}])
    );
    assert_eq!(
        v["entries"][1],
        json!({"index": 1, "key": ["7"], "text": "C", "value": "3", "valueText": "3",
               "offsets": ["0x18", "0x3c"]})
    );
    assert_eq!(v["total"], 2);
    assert_eq!(v["missing"], json!([{"name": "B", "value": "5"}]));
    // A page, and a filter: entries keep their index among all of them.
    let (_, p) = t.call("GET", &format!("{at}&offset=1&limit=5"), None).await;
    assert_eq!(
        (p["total"].clone(), p["entries"].as_array().unwrap().len()),
        (json!(2), 1)
    );
    assert_eq!(p["entries"][0]["index"], 1);
    let (_, p) = t.call("GET", &format!("{at}&q=c"), None).await;
    assert_eq!(p["total"], 1);
    assert_eq!(p["entries"][0]["text"], "C");
    assert_eq!(p["missing"], json!([]));
    let (_, p) = t.call("GET", &format!("{at}&q=b&limit=0"), None).await;
    assert_eq!(
        (p["total"].clone(), p["entries"].clone()),
        (json!(0), json!([]))
    );
    assert_eq!(p["missing"], json!([{"name": "B", "value": "5"}]));
    // The value of entry 1, through the address list's location rules.
    let (s, _) = t
        .call(
            "POST",
            "/api/watch",
            Some(
                json!({"base": "0x801800", "offsets": ["0x18", "0x3c"], "type": "uint32",
                        "label": "C"}),
            ),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED);
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(w[0]["value"], "3");

    let edit = |action: &str, key: &str, value: Option<&str>, copies: bool| {
        json!({"at": "0x801800", "action": action, "key": [key], "value": value,
               "copies": copies})
    };
    let (s, v) = t
        .call(
            "POST",
            "/api/unity/dict",
            Some(edit("set", "C", Some("4"), false)),
        )
        .await;
    assert_eq!((s, v), (StatusCode::OK, json!({"changed": 1})));
    let (s, v) = t
        .call(
            "POST",
            "/api/unity/dict",
            Some(edit("add", "B", Some("1"), true)),
        )
        .await;
    assert_eq!(
        (s, v),
        (StatusCode::OK, json!({"changed": 2})),
        "the copy too"
    );
    let (_, v) = t.call("GET", at, None).await;
    assert_eq!(v["count"], 3);
    assert_eq!(v["entries"][2]["text"], "B");
    assert_eq!(v["entries"][0]["value"], "10");
    assert_eq!(v["entries"][1]["value"], "4");
    // The copy holds B as well, and still C = 3 (set did not reach it).
    let copy = t
        .call(
            "GET",
            &format!("/api/memory?address=0x{:x}&length=4", COPY + 0x20),
            None,
        )
        .await
        .1;
    assert_eq!(copy["data"], "03000000");
    assert!(!t.mem.is_paused(), "resumed after the writes");

    let (s, _) = t
        .call(
            "POST",
            "/api/unity/dict",
            Some(edit("add", "C", Some("1"), false)),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "already there");
    let (s, _) = t
        .call(
            "POST",
            "/api/unity/dict",
            Some(edit("set", "Z", Some("1"), false)),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "no such name");
    let (s, v) = t
        .call(
            "POST",
            "/api/unity/dict",
            Some(edit("remove", "A", None, false)),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (_, v) = t.call("GET", at, None).await;
    assert_eq!(v["count"], 2);
    assert_eq!(v["entries"][0]["text"], "C");
    assert_eq!(v["entries"][1]["text"], "B");
    let (s, _) = t.call("GET", "/api/unity/dict?at=0x800000", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "not a dictionary");
}

#[tokio::test]
async fn named_locations() {
    let (mem, _) = crate::il2cpp::fake_dict::game();
    let t = setup_with(mem);
    t.attach().await;
    // The UI lists the modules right after attaching; named paths must still resolve.
    let (s, _) = t.call("GET", "/api/modules", None).await;
    assert_eq!(s, StatusCode::OK);
    let (s, v) = t
        .call(
            "PUT",
            "/api/vars/h",
            Some(json!({"base": "Holder::Instance"})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let (_, v) = t.call("GET", "/api/vars", None).await;
    assert_eq!(v[0]["base"], "Holder::Instance");
    assert_eq!(v[0]["address"], "0x801c00");
    for (base, ty, want) in [
        ("$h.bag[C]", "uint32", "3"),
        ("Game.Holder::Instance.Pos.y", "int32", "4"),
        ("$h.list[0].bag[A]", "uint32", "10"),
    ] {
        let (s, v) = t
            .call(
                "POST",
                "/api/watch",
                Some(json!({"base": base, "type": ty, "label": base})),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{base}: {v}");
        let (_, w) = t.call("GET", "/api/watch", None).await;
        let e = w.as_array().unwrap().last().unwrap();
        assert_eq!(
            (e["base"].as_str(), e["value"].as_str()),
            (Some(base), Some(want))
        );
    }
    // A missing link: no address, no value.
    t.call(
        "POST",
        "/api/watch",
        Some(json!({"base": "Holder::Instance.bag[B]", "type": "uint32", "label": "B"})),
    )
    .await;
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(w[3]["address"], Value::Null);
    let (s, _) = t
        .call(
            "POST",
            "/api/watch",
            Some(json!({"base": "$nope.bag[A]", "type": "uint32", "label": ""})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "an unknown variable");
    let (s, _) = t
        .call("PUT", "/api/vars/g", Some(json!({"base": "$h.bag"})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "variables do not nest");

    // The browser: what a path leads to.
    let browse = |p: &str| format!("/api/unity/browse?path={}", urlencode(p));
    let (s, v) = t.call("GET", &browse("$h"), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        (v["kind"].as_str(), v["class"].as_str()),
        (Some("object"), Some("Game.Holder"))
    );
    assert_eq!(v["object"], "0x801900");
    let names: Vec<&str> = v["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["bag", "arr", "Pos", "list", "vecs"]);
    assert_eq!(v["fields"][0]["points"], "2 entries");
    assert_eq!(v["fields"][3]["points"], "1 item");
    let (_, v) = t.call("GET", &browse("Holder::Instance.Pos"), None).await;
    assert_eq!(v["kind"], "struct");
    assert_eq!(
        (
            v["fields"][1]["name"].as_str(),
            v["fields"][1]["value"].as_str()
        ),
        (Some("y"), Some("4"))
    );
    let (_, v) = t.call("GET", &browse("Holder::Instance.arr"), None).await;
    assert_eq!(
        (v["kind"].as_str(), v["length"].as_u64()),
        (Some("array"), Some(1))
    );
    assert_eq!(v["elements"][0]["text"], "Holder");
    let (_, v) = t.call("GET", &browse("$h.list"), None).await;
    assert_eq!(
        (v["kind"].as_str(), v["length"].as_u64()),
        (Some("list"), Some(1))
    );
    let (_, v) = t.call("GET", &browse("$h.bag"), None).await;
    assert_eq!(
        (v["kind"].as_str(), v["length"].as_u64()),
        (Some("dictionary"), Some(2))
    );
    let (_, v) = t.call("GET", &browse("$h.bag[C]"), None).await;
    assert_eq!(
        (v["kind"].as_str(), v["value"].as_str()),
        (Some("value"), Some("3"))
    );
    let (s, v) = t.call("GET", &browse("$h.nope"), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains(".nope"), "{v}");

    // Find owners: what points at the holder object, and at its dictionary.
    let (s, v) = t
        .call("GET", "/api/unity/owners?address=0x801900", None)
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v[0]["kind"], "static");
    assert_eq!(v[0]["path"], "Game.Holder::Instance");
    assert!(
        v.as_array()
            .unwrap()
            .iter()
            .any(|o| o["kind"] == "element" && o["step"] == "[0]"),
        "{v}"
    );
    let (_, v) = t
        .call("GET", "/api/unity/owners?address=0x801000", None)
        .await;
    assert!(
        v.as_array()
            .unwrap()
            .iter()
            .any(|o| o["kind"] == "field" && o["step"] == ".bag" && o["object"] == "0x801900"),
        "{v}"
    );
}

#[tokio::test]
async fn edit_presets() {
    let (mem, _) = crate::il2cpp::fake_dict::game();
    let dir = TempDir::new("presets");
    let t = setup_data(mem, Some(dir.to_path_buf()));
    t.attach().await;
    let edits = json!({"edits": [
        {"path": "Holder::Instance.Pos.y", "value": "40"},
        {"path": "Holder::Instance.bag[C]", "value": "9"},
        {"path": "Holder::Instance.nope", "value": "1"},
    ]});
    for bad in [
        json!({"edits": [{"path": "0x801c00", "value": "1"}]}),
        json!({"edits": [{"path": "Holder::Instance.Pos.y", "value": " "}]}),
        json!({"edits": [
            {"path": "Holder::Instance.Pos.y", "value": "1"},
            {"path": "Holder::Instance.Pos.y", "value": "2"},
        ]}),
    ] {
        let (s, _) = t.call("PUT", "/api/unity/presets/loadout", Some(bad)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }
    let (s, v) = t
        .call("PUT", "/api/unity/presets/loadout", Some(edits.clone()))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let (_, v) = t.call("GET", "/api/unity/presets", None).await;
    assert_eq!(
        v,
        json!([{"name": "loadout", "edits": edits["edits"], "inputs": []}])
    );

    // Each edit is written (with copies), a failing one does not stop the rest.
    let v = t.apply_preset("loadout", json!({"copies": true})).await;
    assert_eq!(
        v[0],
        json!({"path": "Holder::Instance.Pos.y", "changed": 2, "previous": "4"})
    );
    assert_eq!(v[1]["changed"], 2, "the dictionary and its copy");
    assert!(v[2]["error"].is_string(), "{v}");
    let get = |p: &str| format!("/api/unity/browse?path={}", urlencode(p));
    let (_, v) = t.call("GET", &get("Holder::Instance.Pos.y"), None).await;
    assert_eq!(v["value"], "40");
    let (_, v) = t.call("GET", &get("Holder::Instance.bag[C]"), None).await;
    assert_eq!(v["value"], "9");

    // Kept with a saved address list; attach clears them, loading brings them back.
    let (s, v) = t
        .call("POST", "/api/files/watch", Some(json!({"name": "presets"})))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    t.attach().await;
    let (_, v) = t.call("GET", "/api/unity/presets", None).await;
    assert_eq!(v, json!([]));
    let (s, v) = t
        .call(
            "POST",
            "/api/files/watch/load",
            Some(json!({"name": "presets"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (_, v) = t.call("GET", "/api/unity/presets", None).await;
    assert_eq!(v[0]["edits"], edits["edits"]);

    // A variable a preset uses cannot be removed.
    t.call(
        "PUT",
        "/api/vars/h",
        Some(json!({"base": "Holder::Instance"})),
    )
    .await;
    t.call(
        "PUT",
        "/api/unity/presets/mine",
        Some(json!({"edits": [{"path": "$h.Pos.x", "value": "1"}]})),
    )
    .await;
    let (s, _) = t.call("DELETE", "/api/vars/h", None).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, _) = t.call("DELETE", "/api/unity/presets/%20mine", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "names are trimmed");
    let (s, _) = t.call("DELETE", "/api/vars/h", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    // Inputs: listed, required, and substituted into path and value.
    let (s, v) = t
        .call(
            "PUT",
            "/api/unity/presets/with",
            Some(json!({"edits": [
                {"path": "Holder::Instance.bag[{key}]", "value": "{n}"},
                {"path": "Holder::Instance.Pos.y", "value": "{n}"},
            ]})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let (_, v) = t.call("GET", "/api/unity/presets", None).await;
    let with = v.as_array().unwrap().iter().find(|p| p["name"] == "with");
    assert_eq!(with.unwrap()["inputs"], json!(["key", "n"]));
    let (s, v) = t
        .call(
            "PUT",
            "/api/unity/presets/broken",
            Some(json!({"edits": [{"path": "Holder::Instance.bag[{key]", "value": "1"}]})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, v) = t
        .call(
            "POST",
            "/api/unity/presets/with/apply",
            Some(json!({"inputs": {"key": "C"}})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains('n'), "{v}");
    let (_, v) = t.call("GET", &get("Holder::Instance.bag[C]"), None).await;
    assert_eq!(v["value"], "9", "nothing written");
    let v = t
        .apply_preset("with", json!({"inputs": {"key": "C", "n": "7"}}))
        .await;
    assert_eq!(v[0]["path"], "Holder::Instance.bag[C]");
    assert!(v[0]["changed"].is_number(), "{v}");
    let (_, v) = t.call("GET", &get("Holder::Instance.bag[C]"), None).await;
    assert_eq!(v["value"], "7");
    let (_, v) = t.call("GET", &get("Holder::Instance.Pos.y"), None).await;
    assert_eq!(v["value"], "7");
    t.call("DELETE", "/api/unity/presets/with", None).await;

    let (s, _) = t.call("DELETE", "/api/unity/presets/loadout", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = t
        .call("POST", "/api/unity/presets/loadout/apply", Some(json!({})))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn preset_apply_is_a_job() {
    let (mem, _) = crate::il2cpp::fake_dict::game();
    let t = setup_with(mem);
    t.attach().await;
    let edits = json!({"edits": [
        {"path": "Holder::Instance.Pos.y", "value": "{n}"},
        {"path": "Holder::Instance.bag[C]", "value": "{n}"},
        {"path": "Holder::Instance.Pos.x", "value": "{n}"},
    ]});
    let (s, v) = t.call("PUT", "/api/unity/presets/p", Some(edits)).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let url = "/api/unity/presets/p/apply";
    let (_, v) = t.call("GET", url, None).await;
    assert!(v.is_null(), "nothing applied yet: {v}");

    // Missing inputs are refused before the job starts.
    let (s, v) = t.call("POST", url, Some(json!({}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert!(st["job"].is_null(), "{st}");

    // Runs in the background: status names it, other jobs and edits wait.
    t.mem.set_read_delay(Duration::from_millis(5));
    let (s, v) = t
        .call("POST", url, Some(json!({"inputs": {"n": "5"}})))
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["job"], "preset", "{st}");
    let (s, _) = t
        .call("POST", url, Some(json!({"inputs": {"n": "5"}})))
        .await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, _) = t
        .call(
            "POST",
            "/api/scan",
            Some(json!({"type": "int32", "op": "any"})),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, _) = t
        .call(
            "POST",
            "/api/unity/browse",
            Some(json!({"path": "Holder::Instance.Pos.y", "value": "1"})),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (_, v) = t.call("GET", url, None).await;
    assert_eq!(
        (v["running"].as_bool(), v["total"].as_u64()),
        (Some(true), Some(3)),
        "{v}"
    );
    t.mem.set_read_delay(Duration::ZERO);
    let st = t.wait_idle().await;
    assert_eq!(st["progress"], 0.0);
    let (_, v) = t.call("GET", url, None).await;
    assert_eq!(v["stopped"], false, "{v}");
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 3, "{v}");
    assert!(items.iter().all(|i| i["changed"] == 1), "{v}");
    let get = |p: &str| format!("/api/unity/browse?path={}", urlencode(p));
    let (_, v) = t.call("GET", &get("Holder::Instance.Pos.x"), None).await;
    assert_eq!(v["value"], "5");

    // Another preset's outcome is not this one's.
    let (_, v) = t.call("GET", "/api/unity/presets/other/apply", None).await;
    assert!(v.is_null(), "{v}");

    // Stop ends it between edits; the edits done stay written.
    t.mem.set_read_delay(Duration::from_millis(5));
    let (s, _) = t
        .call("POST", url, Some(json!({"inputs": {"n": "6"}})))
        .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    for _ in 0..1000 {
        let (_, v) = t.call("GET", url, None).await;
        if !v["items"].as_array().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert!(st["progress"].as_f64().unwrap() > 0.0, "{st}");
    let (s, _) = t.call("POST", "/api/stop", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    t.mem.set_read_delay(Duration::ZERO);
    t.wait_idle().await;
    let (_, v) = t.call("GET", url, None).await;
    assert_eq!(
        (v["running"].as_bool(), v["stopped"].as_bool()),
        (Some(false), Some(true)),
        "{v}"
    );
    let done = v["items"].as_array().unwrap().len();
    assert!((1..3).contains(&done), "{v}");
    let (_, v) = t.call("GET", &get("Holder::Instance.Pos.y"), None).await;
    assert_eq!(v["value"], "6", "the first edit stays written");
    let (_, v) = t.call("GET", &get("Holder::Instance.Pos.x"), None).await;
    assert_eq!(v["value"], "5", "the last edit was never made");

    // Refused while another job runs.
    t.mem.set_read_delay(Duration::from_millis(5));
    let (s, _) = t
        .call(
            "POST",
            "/api/scan",
            Some(json!({"type": "int32", "op": "any"})),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let (s, _) = t
        .call("POST", url, Some(json!({"inputs": {"n": "7"}})))
        .await;
    assert_eq!(s, StatusCode::CONFLICT);
    t.mem.set_read_delay(Duration::ZERO);
    t.wait_idle().await;

    // Attach drops the outcome with the presets.
    t.attach().await;
    let (_, v) = t.call("GET", url, None).await;
    assert!(v.is_null(), "{v}");
}

#[tokio::test]
async fn unity_browser_edits() {
    let (mem, _) = crate::il2cpp::fake_dict::game();
    let t = setup_with(mem);
    t.attach().await;
    let get = |p: &str| format!("/api/unity/browse?path={}", urlencode(p));
    let set = |path: &str, value: &str, copies: bool| json!({"path": path, "value": value, "copies": copies});

    // A struct field, with copies in the holder and its copy, then in the holder only.
    let (s, v) = t
        .call(
            "POST",
            "/api/unity/browse",
            Some(set("Holder::Instance.Pos.y", "40", true)),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["changed"], 2, "the copy has the same y: {v}");
    assert_eq!(v["previous"], "4", "what it replaced, for Undo");
    let (_, v) = t
        .call(
            "POST",
            "/api/unity/browse",
            Some(set("Holder::Instance.Pos.x", "30", false)),
        )
        .await;
    assert_eq!(v["changed"], 1);
    let (_, v) = t.call("GET", &get("Holder::Instance.Pos.x"), None).await;
    assert_eq!(v["value"], "30");
    let (_, v) = t.call("GET", &get("Holder::Instance.Pos.y"), None).await;
    assert_eq!(v["value"], "40", "writing x leaves its neighbour y alone");
    let (s, _) = t
        .call(
            "POST",
            "/api/unity/browse",
            Some(set("Holder::Instance.Pos", "1", false)),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "a struct is not a number");

    // A list of structs: summaries, add a copy of an element, move, remove; with copies.
    let (_, v) = t.call("GET", &get("Holder::Instance.vecs"), None).await;
    assert_eq!(
        (v["length"].as_u64(), v["capacity"].as_u64()),
        (Some(2), Some(4))
    );
    assert_eq!(v["elements"][1]["text"], "x 5 · y 6");
    // The list and its copy (their `_version`s differ), counted before an edit.
    let (s, v) = t
        .call("GET", "/api/unity/copies?path=Holder::Instance.vecs", None)
        .await;
    assert_eq!((s, v["count"].as_u64()), (StatusCode::OK, Some(2)), "{v}");
    let list = |action: &str, index: u64, to: u64| json!({"path": "Holder::Instance.vecs", "action": action, "index": index, "to": to, "copies": true});
    let (s, v) = t
        .call("POST", "/api/unity/list", Some(list("add", 0, 0)))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["changed"], 2);
    t.call("POST", "/api/unity/list", Some(list("move", 2, 0)))
        .await;
    let (_, v) = t.call("GET", &get("Holder::Instance.vecs"), None).await;
    let texts: Vec<&str> = v["elements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, ["x 1 · y 2", "x 1 · y 2", "x 5 · y 6"]);
    t.call("POST", "/api/unity/list", Some(list("remove", 0, 0)))
        .await;
    t.call("POST", "/api/unity/list", Some(list("add", 1, 0)))
        .await;
    t.call("POST", "/api/unity/list", Some(list("add", 1, 0)))
        .await;
    let (s, v) = t
        .call("POST", "/api/unity/list", Some(list("add", 1, 0)))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("full"), "{v}");
    let (s, _) = t
        .call(
            "POST",
            "/api/unity/list",
            Some(json!({"path": "Holder::Instance.arr", "action": "add", "index": 0})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "an array has a fixed length");

    // No asset engine recognises the fake game.
    let (s, v) = t
        .call("GET", "/api/unity/assets?kind=WeaponData", None)
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("quantum"), "{v}");
}

/// An asset engine for the fake game: asset 5 ("Hero") is the object held at
/// `Holder::Instance`, assets 6 and 7 are both named "Twin".
fn fake_assets(g: &crate::engines::Game) -> Result<Arc<dyn crate::engines::Assets>, String> {
    let k = (g.class)("Holder")
        .and_then(|i| g.il.class_ptr(g.mem, i))
        .ok_or("no Holder")?;
    let slot =
        g.il.static_slot(g.mem, k, "Instance")
            .ok_or("no Instance")?;
    let asset = |id: i64, name: &str, slot| crate::engines::Asset {
        id: id.to_string(),
        name: name.into(),
        path: format!("DB/{name}"),
        class: "Holder".into(),
        kinds: vec!["Holder".into()],
        title: None,
        text: None,
        slot,
    };
    Ok(Arc::new(crate::engines::quantum::Quantum::new(vec![
        asset(5, "Hero", Some((slot.addr, slot.ty))),
        asset(6, "Twin", None),
        asset(7, "Twin", None),
    ])))
}

static FAKE_ASSETS: crate::engines::AssetEngine = crate::engines::AssetEngine {
    feature: Feature::Quantum,
    detect: fake_assets,
};

#[tokio::test]
async fn unity_asset_and_object_roots() {
    use crate::il2cpp::fake_dict::{BOSS, HOLDER, HOLDER_COPY, game};
    let (mem, _) = game();
    let t = setup_with(mem);
    t.engine.set_asset_engines(vec![&FAKE_ASSETS]);
    t.attach().await;
    let get = |p: &str| format!("/api/unity/browse?path={}", urlencode(p));

    // An object: its fields, as from a static field holding it.
    let (s, v) = t.call("GET", &get("@0x801900"), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        (v["kind"].as_str(), v["object"].as_str(), v["type"].as_str()),
        (Some("object"), Some("0x801900"), Some("Holder"))
    );
    assert_eq!(v["path"], "@0x801900");
    let (_, v) = t.call("GET", &get("@0x804800.Pos.y"), None).await;
    assert_eq!(v["value"], "8");
    let (s, v) = t.call("GET", &get("@0x801904"), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "not an object: {v}");

    // An asset by id or name, in the browser, the address list and a variable.
    let (_, v) = t.call("GET", &get("@hero.Pos.x"), None).await;
    assert_eq!(v["value"], "3", "{v}");
    let (s, v) = t.call("GET", &get("@Twin.Pos"), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("2 assets"), "{v}");
    let (s, _) = t
        .call(
            "POST",
            "/api/watch",
            Some(json!({"base": "@5.Pos.y", "type": "int32", "label": "y"})),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED);
    let (s, _) = t
        .call("PUT", "/api/vars/hero", Some(json!({"base": "@Hero"})))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    t.call(
        "POST",
        "/api/watch",
        Some(json!({"base": "$hero.Pos.x", "type": "int32", "label": "x"})),
    )
    .await;
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(
        (w[0]["value"].as_str(), w[1]["value"].as_str()),
        (Some("4"), Some("3"))
    );
    // A write with every copy through an asset root reaches the holder's copy.
    let (s, v) = t
        .call(
            "POST",
            "/api/unity/browse",
            Some(json!({"path": "@Hero.Pos.x", "value": "9", "copies": true})),
        )
        .await;
    assert_eq!((s, v["changed"].as_u64()), (StatusCode::OK, Some(2)), "{v}");

    // The game reloads the asset: the path follows it.
    t.mem
        .write_at(0x801c00, &HOLDER_COPY.to_le_bytes())
        .unwrap();
    t.mem
        .write_at(HOLDER_COPY + 0x24, &44i32.to_le_bytes())
        .unwrap();
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(w[0]["address"], format!("0x{:x}", HOLDER_COPY + 0x24));
    assert_eq!(w[0]["value"], "44");

    // Instances of Holder (index 4): the holder, its copy and, with sub, the Boss; never
    // the decoy or the class's own words.
    let (s, v) = t
        .call(
            "GET",
            "/api/unity/instances?class=4&fields=Pos,bag,%3CPos%3Ek__BackingField",
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["total"], 2, "{v}");
    assert_eq!(v["columns"], json!(["Pos", "bag", "<Pos>k__BackingField"]));
    let items = v["items"].as_array().unwrap();
    assert_eq!(items[0]["address"], format!("0x{HOLDER:x}"));
    assert_eq!(items[0]["class"], "Game.Holder");
    assert_eq!(items[0]["values"]["Pos"], "x 9 · y 4");
    assert_eq!(items[0]["values"]["bag"], "2 entries");
    assert_eq!(
        items[0]["asset"],
        Value::Null,
        "reloaded: no longer the asset"
    );
    assert_eq!(items[1]["asset"]["id"], "5");
    assert_eq!(items[1]["asset"]["name"], "Hero");
    let (_, v) = t
        .call("GET", "/api/unity/instances?class=4&sub=true&limit=1", None)
        .await;
    assert_eq!(v["total"], 3);
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    let (_, v) = t
        .call("GET", "/api/unity/instances?class=9&fields=Pos", None)
        .await;
    assert_eq!(v["items"][0]["address"], format!("0x{BOSS:x}"));
    assert_eq!(v["items"][0]["class"], "Game.Boss");
    assert_eq!(v["items"][0]["values"]["Pos"], "x 7 · y 8");
    let (s, _) = t.call("GET", "/api/unity/instances?class=99", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

/// The fake asset engine with the fake game's `Vec` taken for an engine boolean whose
/// integer is `x`, as Photon Quantum's `QBoolean` is.
struct Bools(Arc<dyn crate::engines::Assets>);

impl crate::engines::Assets for Bools {
    fn engine(&self) -> &'static str {
        self.0.engine()
    }
    fn reference(&self, t: &str) -> Option<crate::engines::Reference> {
        self.0.reference(t)
    }
    fn boolean(&self, t: &str) -> Option<&'static str> {
        (t == "Vec").then_some(".x")
    }
    fn get(&self, id: i64) -> Option<&crate::engines::Asset> {
        self.0.get(id)
    }
    fn list(&self, kind: &str) -> Vec<&crate::engines::Asset> {
        self.0.list(kind)
    }
}

static BOOL_ASSETS: crate::engines::AssetEngine = crate::engines::AssetEngine {
    feature: Feature::Quantum,
    detect: |g| Ok(Arc::new(Bools(fake_assets(g)?))),
};

#[tokio::test]
async fn unity_engine_booleans() {
    use crate::il2cpp::fake_dict::game;
    let (mem, _) = game();
    let t = setup_with(mem);
    t.engine.set_asset_engines(vec![&BOOL_ASSETS]);
    t.attach().await;
    let pos = async || {
        let (s, v) = t
            .call(
                "GET",
                &format!("/api/unity/browse?path={}", urlencode("@0x801900")),
                None,
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == "Pos")
            .cloned()
            .unwrap()
    };
    let f = pos().await;
    assert_eq!(f["value"], "true", "x is 3: {f}");
    assert_eq!(f["boolean"], ".x");
    assert_eq!(f["valueType"], "int32", "the integer sits at the field");
    assert_eq!(f["choices"][0]["name"], "false");
    let (s, v) = t
        .call(
            "POST",
            "/api/unity/browse",
            Some(json!({"path": "@0x801900.Pos.x", "value": "0"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(pos().await["value"], "false");
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

mod ct;
mod features;

#[tokio::test]
async fn quantum_component_copies() {
    let g = crate::il2cpp::fake_quantum::game();
    let (copy, mine) = (g.copy.clone(), g.hittable.clone());
    let data = |v: &[(u64, u64)], e: u64| v.iter().find(|h| h.0 == e).unwrap().1;
    let t = setup_with(g.mem);
    t.attach().await;
    // FP is a struct here (no asset engine to read it as a number): its raw value.
    let p = "Runner::Frame.Hittable[PlayerInfo].currentHealth.RawValue";
    let (s, v) = t
        .call(
            "GET",
            &format!("/api/unity/copies?path={}", urlencode(p)),
            None,
        )
        .await;
    assert_eq!((s, v["count"].as_u64()), (StatusCode::OK, Some(2)), "{v}");
    let (s, v) = t
        .call(
            "POST",
            "/api/unity/browse",
            Some(json!({"path": p, "value": "4915200", "copies": true})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["changed"], 2, "the frame and its copy: {v}");
    let raw = async |a: u64| {
        let (_, v) = t
            .call("GET", &format!("/api/memory?address={a:#x}&length=8"), None)
            .await;
        let h = v["data"].as_str().unwrap().to_string();
        i64::from_str_radix(
            &h.as_bytes()
                .chunks(2)
                .rev()
                .map(|c| std::str::from_utf8(c).unwrap())
                .collect::<String>(),
            16,
        )
        .unwrap()
    };
    assert_eq!(raw(data(&mine, 4) + 0x50).await, 75 << 16);
    assert_eq!(raw(data(&copy, 4) + 0x50).await, 75 << 16);
    assert_eq!(
        raw(data(&copy, 7) + 0x50).await,
        70 << 16,
        "other entities untouched"
    );
    // Without copies only the frame the path names.
    t.call(
        "POST",
        "/api/unity/browse",
        Some(json!({"path": p, "value": "3276800", "copies": false})),
    )
    .await;
    assert_eq!(raw(data(&copy, 4) + 0x50).await, 75 << 16);
    assert_eq!(raw(data(&mine, 4) + 0x50).await, 50 << 16);
}

#[tokio::test]
async fn quantum_collections_browse_and_copies() {
    let g = crate::il2cpp::fake_quantum::game();
    let (wu, items) = (g.weapon_user, g.items);
    let t = setup_with(g.mem);
    t.attach().await;
    let w = "Runner::Frame.WeaponUser[PlayerInfo]";
    let browse = async |p: &str| {
        let (s, v) = t
            .call(
                "GET",
                &format!("/api/unity/browse?path={}", urlencode(p)),
                None,
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{p}: {v}");
        v
    };
    let v = browse(w).await;
    let member = |n: &str| {
        v["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == n)
            .cloned()
            .unwrap()
    };
    assert_eq!(member("weapons")["points"], "4 elements", "{v}");
    assert_eq!(member("items")["points"], "3 items");
    assert_eq!(member("empty")["open"], false);
    assert_eq!(member("_weapons_")["points"], "16 elements");
    // Named by what it holds, not the compiler's `<_weapons_>e__FixedBuffer`.
    assert_eq!(member("_weapons_")["type"], "byte[16]");
    let v = browse(&format!("{w}.items")).await;
    assert_eq!(
        (
            v["kind"].as_str(),
            v["length"].as_u64(),
            v["capacity"].as_u64()
        ),
        (Some("list"), Some(3), Some(4))
    );
    let values: Vec<(&str, &str)> = v["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (f["name"].as_str().unwrap(), f["value"].as_str().unwrap()))
        .collect();
    assert_eq!(values, [("[0]", "11"), ("[1]", "22"), ("[2]", "33")]);
    let v = browse(&format!("{w}.weapons")).await;
    assert_eq!(v["fields"][3]["value"], "4", "{v}");
    assert_eq!(v["kind"], "array", "a fixed buffer has a fixed length");

    // Every copy: the same element in the other frame, through its own heap.
    let read32 = async |a: u64| {
        let (_, v) = t
            .call("GET", &format!("/api/memory?address={a:#x}&length=4"), None)
            .await;
        let h = v["data"].as_str().unwrap().to_string();
        let b: Vec<u8> = (0..4)
            .map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap())
            .collect();
        u32::from_le_bytes(b.try_into().unwrap())
    };
    for (p, at) in [
        ("items[1]", items.map(|a| a + 4)),
        ("weapons[2]", wu.map(|a| a + 8)),
    ] {
        let path = format!("{w}.{p}");
        let (s, v) = t
            .call(
                "GET",
                &format!("/api/unity/copies?path={}", urlencode(&path)),
                None,
            )
            .await;
        assert_eq!(
            (s, v["count"].as_u64()),
            (StatusCode::OK, Some(2)),
            "{p}: {v}"
        );
        let (s, v) = t
            .call(
                "POST",
                "/api/unity/browse",
                Some(json!({"path": path, "value": "99", "copies": true})),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{p}: {v}");
        assert_eq!(v["changed"], 2, "{p}: {v}");
        assert_eq!(read32(at[0]).await, 99, "{p}");
        assert_eq!(read32(at[1]).await, 99, "{p} in the copy");
    }
    assert_eq!(read32(items[1]).await, 11, "other elements untouched");
    let (s, _) = t
        .call(
            "GET",
            &format!(
                "/api/unity/browse?path={}",
                urlencode(&format!("{w}.items[3]"))
            ),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn quantum_list_edits() {
    let g = crate::il2cpp::fake_quantum::game();
    let items = g.items;
    let t = setup_with(g.mem);
    t.attach().await;
    let w = "Runner::Frame.WeaponUser[PlayerInfo]";
    let path = format!("{w}.items");
    let read32 = async |a: u64| {
        let (_, v) = t
            .call("GET", &format!("/api/memory?address={a:#x}&length=4"), None)
            .await;
        let h = v["data"].as_str().unwrap().to_string();
        let b: Vec<u8> = (0..4)
            .map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap())
            .collect();
        u32::from_le_bytes(b.try_into().unwrap())
    };
    // The `QListInternal`'s `_count` sits 0x30 before its elements in the fake heap.
    let list = async |at: u64| {
        let n = read32(at - 0x30).await;
        let mut out = Vec::new();
        for i in 0..4 {
            out.push(read32(at + 4 * i).await);
        }
        (n, out)
    };
    let edit = async |action: &str, index: u64, to: u64, copies: bool| {
        t.call(
            "POST",
            "/api/unity/list",
            Some(
                json!({"path": path, "action": action, "index": index, "to": to, "copies": copies}),
            ),
        )
        .await
    };
    let (s, v) = t
        .call(
            "GET",
            &format!("/api/unity/copies?path={}", urlencode(&path)),
            None,
        )
        .await;
    assert_eq!((s, v["count"].as_u64()), (StatusCode::OK, Some(2)), "{v}");

    // Duplicate [0] at the end, in both frames' heaps.
    let (s, v) = edit("add", 0, 0, true).await;
    assert_eq!((s, v["changed"].as_u64()), (StatusCode::OK, Some(2)), "{v}");
    for at in items {
        assert_eq!(list(at).await, (4, vec![11, 22, 33, 11]));
    }
    // Full: the game would have to grow it.
    let (s, v) = edit("add", 1, 0, true).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("full"), "{v}");
    let (s, v) = edit("move", 1, 3, true).await;
    assert_eq!((s, v["changed"].as_u64()), (StatusCode::OK, Some(2)), "{v}");
    assert_eq!(list(items[1]).await, (4, vec![11, 33, 11, 22]));
    // Remove: later elements move up, the freed place is cleared.
    let (s, v) = edit("remove", 0, 0, true).await;
    assert_eq!((s, v["changed"].as_u64()), (StatusCode::OK, Some(2)), "{v}");
    for at in items {
        assert_eq!(list(at).await, (3, vec![33, 11, 22, 0]));
    }
    let (s, _) = edit("remove", 3, 0, false).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "past the count");

    // Without copies only the frame the path names; then the copy no longer matches.
    edit("remove", 0, 0, false).await;
    assert_eq!(list(items[0]).await, (2, vec![11, 22, 0, 0]));
    assert_eq!(list(items[1]).await, (3, vec![33, 11, 22, 0]));
    let (s, v) = edit("add", 1, 0, true).await;
    assert_eq!((s, v["changed"].as_u64()), (StatusCode::OK, Some(1)), "{v}");
    assert_eq!(list(items[0]).await, (3, vec![11, 22, 22, 0]));
    assert_eq!(list(items[1]).await, (3, vec![33, 11, 22, 0]));

    // A fixed array and a null `Ptr` are not lists to edit.
    for p in ["weapons", "empty"] {
        let (s, v) = t
            .call(
                "POST",
                "/api/unity/list",
                Some(json!({"path": format!("{w}.{p}"), "action": "add", "index": 0})),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{p}: {v}");
    }
}

#[tokio::test]
async fn saved_results_files() {
    let dir = TempDir::new("scans");
    let t = setup_data(
        FakeMemory::new().with_region(BASE, heap(0x1000, &[(0x10, 77), (0x20, 77)])),
        Some(dir.to_path_buf()),
    );
    t.attach().await;
    let (s, v) = t
        .call("POST", "/api/files/scans", Some(json!({"name": "hp"})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let st = t
        .scan(json!({"type": "int32", "op": "eq", "value": "77"}))
        .await;
    assert_eq!(st["count"], 2);
    let (s, v) = t
        .call(
            "POST",
            "/api/files/scans?tab=1",
            Some(json!({"name": "hp"})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let (_, files) = t.call("GET", "/api/files/scans", None).await;
    assert_eq!(files[0]["name"], "hp");
    // The tab still has its results after saving.
    let (_, st) = t.call("GET", "/api/status?tab=1", None).await;
    assert_eq!(
        (st["count"].clone(), st["job"].clone()),
        (json!(2), Value::Null)
    );

    // Loaded into another tab: previous values from the file, then a next scan.
    let (_, tab) = t.call("POST", "/api/tabs", None).await;
    let tab = tab["id"].as_u64().unwrap();
    t.mem.write_at(BASE + 0x10, &5i32.to_le_bytes()).unwrap();
    let (s, v) = t
        .call(
            "POST",
            &format!("/api/files/scans/load?tab={tab}"),
            Some(json!({"name": "hp"})),
        )
        .await;
    assert_eq!((s, v), (StatusCode::OK, json!({"kept": 2, "dropped": 0})));
    let (_, st) = t.call("GET", &format!("/api/status?tab={tab}"), None).await;
    assert_eq!(
        (st["count"].clone(), st["type"].clone()),
        (json!(2), json!("int32"))
    );
    let (_, r) = t
        .call("GET", &format!("/api/results?tab={tab}"), None)
        .await;
    assert_eq!(r["items"][0]["previous"], "77");
    assert_eq!(r["items"][0]["value"], "5");
    let (s, _) = t
        .call(
            "POST",
            &format!("/api/scan?tab={tab}"),
            Some(json!({"type": "int32", "op": "changed"})),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let (_, st) = {
        t.wait_idle().await;
        t.call("GET", &format!("/api/status?tab={tab}"), None).await
    };
    assert_eq!(st["count"], 1);

    // Download and upload, streamed.
    let raw = |method: &str, path: &str, body: Vec<u8>| {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {PASS}"))
            .body(HttpBody::from(body))
            .unwrap();
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([10, 0, 0, 2], 50000))));
        t.router.clone().oneshot(req)
    };
    let res = raw("GET", "/api/files/scans/hp/content", Vec::new())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()["content-disposition"],
        "attachment; filename=\"Game.exe hp.scan\""
    );
    assert_eq!(res.headers()["content-type"], "application/octet-stream");
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
        .await
        .unwrap()
        .to_vec();
    assert!(bytes.starts_with(b"DOWSCAN\0"));
    let res = raw("PUT", "/api/files/scans/copy/content", bytes.clone())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    for bad in [b"not results".to_vec(), bytes[..bytes.len() - 1].to_vec()] {
        let res = raw("PUT", "/api/files/scans/bad/content", bad)
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    }
    let res = raw("GET", "/api/files/scans/none/content", Vec::new())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let (_, files) = t.call("GET", "/api/files/scans", None).await;
    let names: Vec<&str> = files
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["copy", "hp"]);

    // One job at a time: saving and loading wait for a running scan.
    t.mem.set_read_delay(Duration::from_millis(300));
    let (s, _) = t
        .call(
            "POST",
            "/api/scan?tab=1",
            Some(json!({"type": "int32", "op": "unchanged"})),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    for (path, name) in [
        (format!("/api/files/scans/load?tab={tab}"), "copy"),
        (format!("/api/files/scans?tab={tab}"), "other"),
        ("/api/files/scans?tab=1".to_string(), "other"),
    ] {
        let (s, v) = t.call("POST", &path, Some(json!({"name": name}))).await;
        assert_eq!(s, StatusCode::CONFLICT, "{path}: {v}");
    }
    t.call("POST", "/api/stop", None).await;
    t.mem.set_read_delay(Duration::ZERO);
    t.wait_idle().await;

    let (s, _) = t.call("DELETE", "/api/files/scans/copy", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = t.call("DELETE", "/api/files/scans/copy", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}
