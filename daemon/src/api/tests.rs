use std::sync::Arc;
use std::time::Duration;

use axum::body::Body as HttpBody;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;
use crate::engine::Config;
use crate::features::Features;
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
    // Only the catcher and script tests (debugger) shut the engine down.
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
    let config = Config {
        workers: 2,
        reserve: 0,
        features: Features::new(disabled, data.is_some()),
        data,
    };
    let engine = Engine::with_meminfo(Arc::new(host), config, || None);
    engine.start_freezer();
    T {
        router: router(engine.clone(), Some(PASS), None),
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
        let run = format!("/api/unity/presets/{name}/run");
        let (s, v) = self.call("GET", &run, None).await;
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

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(feature = "debugger")]
mod catchers;
mod ct;
mod features;
mod files;
mod knowledge;
#[cfg(feature = "mcp")]
mod mcp;
mod memory;
mod pointers;
mod presets;
mod process;
mod quantum;
mod scan;
#[cfg(feature = "debugger")]
mod scripts;
mod security;
mod settings;
#[cfg(feature = "debugger")]
mod speedhack;
#[cfg(feature = "debugger")]
mod trace;
mod unity;
#[cfg(feature = "debugger")]
mod unrandom;
mod watch;
