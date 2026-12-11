//! The MCP endpoint (`/mcp`), driven over HTTP as an agent's client would.

use super::*;

/// The fake game with `enabled` opt-in features (`--enable`) and every other feature on.
fn setup_mcp(enabled: &[Feature], disabled: &[Feature]) -> T {
    setup_mcp_data(enabled, disabled, None)
}

/// As `setup_mcp`, with a data folder (`files`).
fn setup_mcp_data(enabled: &[Feature], disabled: &[Feature], data: Option<&TempDir>) -> T {
    let mut bytes = vec![0u8; 1 << 16];
    bytes[0x40..0x44].copy_from_slice(&123456i32.to_le_bytes());
    let mem = Arc::new(FakeMemory::new().with_region(BASE, bytes));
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
        features: Features::with(enabled, disabled, data.is_some()),
        data: data.map(|d| d.to_path_buf()),
    };
    let engine = Engine::with_meminfo(Arc::new(host), config, || None);
    T {
        router: router(engine.clone(), Some(PASS), None),
        mem,
        engine,
    }
}

impl T {
    /// One JSON-RPC request to /mcp: the HTTP status and the JSON answer.
    async fn rpc(&self, pass: Option<&str>, method: &str, params: Value) -> (StatusCode, Value) {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let mut req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("host", "10.0.0.1:8787")
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", "2025-06-18");
        if let Some(p) = pass {
            req = req.header("authorization", format!("Bearer {p}"));
        }
        let mut req = req.body(HttpBody::from(body.to_string())).unwrap();
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([10, 0, 0, 2], 50000))));
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn tool_names(&self) -> Vec<String> {
        let (s, v) = self.rpc(Some(PASS), "tools/list", json!({})).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["result"]["tools"]
            .as_array()
            .unwrap_or_else(|| panic!("{v}"))
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    }

    /// Calls `tool`: whether it failed, and its text.
    async fn tool(&self, tool: &str, args: Value) -> (bool, String) {
        let (s, v) = self
            .rpc(
                Some(PASS),
                "tools/call",
                json!({"name": tool, "arguments": args}),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let r = &v["result"];
        let text = r["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{v}"));
        (r["isError"] == true, text.to_string())
    }

    async fn ok(&self, tool: &str, args: Value) -> String {
        let (err, text) = self.tool(tool, args).await;
        assert!(!err, "{tool}: {text}");
        text
    }
}

#[tokio::test]
async fn off_unless_enabled() {
    let t = setup_mcp(&[], &[]);
    let (s, _) = t.rpc(Some(PASS), "tools/list", json!({})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert!(
        !st["features"].as_array().unwrap().contains(&json!("mcp")),
        "{st}"
    );
}

#[tokio::test]
async fn needs_the_password() {
    let t = setup_mcp(&[Feature::Mcp], &[]);
    let (s, _) = t.rpc(None, "tools/list", json!({})).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = t.rpc(Some("wrong"), "tools/list", json!({})).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, v) = t
        .rpc(
            Some(PASS),
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "1"}
            }),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let text = v["result"]["instructions"].as_str().unwrap();
    assert!(text.contains("Finding a value"), "{v}");
    // Claude Code keeps only the first 2 KB of a server's instructions.
    assert!(text.len() < 2048, "{} bytes", text.len());
}

#[tokio::test]
async fn bodies_have_the_apis_limit() {
    let t = setup_mcp(&[Feature::Mcp], &[]);
    let big = "x".repeat(64 << 10);
    let (s, _) = t
        .rpc(
            Some(PASS),
            "tools/call",
            json!({"name": "status", "arguments": {"pad": big}}),
        )
        .await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn tools_follow_the_features() {
    let t = setup_mcp(&[Feature::Mcp], &[]);
    let names = t.tool_names().await;
    for core in [
        "status",
        "attach",
        "scan",
        "results",
        "write",
        "address_list",
        "job",
    ] {
        assert!(names.contains(&core.to_string()), "{names:?}");
    }
    assert!(names.contains(&"read".into()) && names.contains(&"pointers".into()));
    // Saved lists need --data; code injection needs mcp-inject.
    assert!(!names.contains(&"saved_lists".into()), "{names:?}");
    assert!(!names.contains(&"catcher".into()), "{names:?}");

    let t = setup_mcp(&[Feature::Mcp], &[Feature::Memory, Feature::Pointers]);
    let names = t.tool_names().await;
    assert!(!names.contains(&"read".into()) && !names.contains(&"pointers".into()));
    let (s, v) = t
        .rpc(
            Some(PASS),
            "tools/call",
            json!({"name": "read", "arguments": {"address": "0x10000"}}),
        )
        .await;
    assert!(s != StatusCode::OK || v["error"].is_object(), "{v}");

    #[cfg(feature = "debugger")]
    {
        let t = setup_mcp(&[Feature::Mcp, Feature::McpInject], &[]);
        let names = t.tool_names().await;
        for inject in [
            "catcher",
            "script",
            "speedhack",
            "unrandomizer",
            "find_writes",
        ] {
            assert!(names.contains(&inject.to_string()), "{names:?}");
        }
        let (_, v) = t.rpc(Some(PASS), "tools/list", json!({})).await;
        let catcher = v["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "catcher")
            .unwrap();
        assert_eq!(catcher["annotations"]["destructiveHint"], true, "{catcher}");
        let hints = |name: &str| {
            let t = v["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == name)
                .unwrap();
            (
                t["annotations"]["readOnlyHint"].as_bool().unwrap(),
                t["annotations"]["destructiveHint"].as_bool().unwrap(),
            )
        };
        assert_eq!(hints("scan"), (false, false));
        assert_eq!(hints("status"), (true, false));
        for name in ["detach", "scan_tab", "write"] {
            assert_eq!(hints(name), (false, true), "{name}");
        }
    }
}

#[tokio::test]
async fn saved_view_shows_a_list_without_loading_it() {
    let dir = TempDir::new("mcp-saved-view");
    let t = setup_mcp_data(&[Feature::Mcp], &[], Some(&dir));
    t.ok("attach", json!({"pid": 42})).await;
    t.ok(
        "address_list",
        json!({"ops": [
            {"op": "add", "base": "0x10040", "type": "int32", "label": "HP", "group": "Player"},
            {"op": "var", "name": "hub", "base": "0x10000"}
        ]}),
    )
    .await;
    t.ok(
        "saved_lists",
        json!({"kind": "watch", "action": "save", "name": "run"}),
    )
    .await;
    t.ok(
        "address_list",
        json!({"ops": [{"op": "add", "base": "0x10044", "type": "int32", "label": "Gold"}]}),
    )
    .await;
    let text = t.ok("saved_view", json!({"kind": "watch"})).await;
    assert!(text.contains("run"), "{text}");
    let text = t
        .ok("saved_view", json!({"kind": "watch", "name": "run"}))
        .await;
    assert!(
        text.starts_with("run: 1 entry in 1 group (Player), 1 variable"),
        "{text}"
    );
    assert!(
        text.contains("\nVariables: $hub"),
        "on a line of its own: {text}"
    );
    assert!(text.contains("HP") && text.contains("0x10040"), "{text}");
    assert!(
        !text.contains("Gold"),
        "the saved list, not the live one: {text}"
    );
    let text = t.ok("address_list", json!({})).await;
    assert!(text.contains("Gold"), "nothing loaded: {text}");
    assert!(text.contains("last saved as saved list \"run\""), "{text}");
    let text = t.ok("attach", json!({"pid": 42})).await;
    assert!(
        text.contains("(2 entries, from saved list \"run\")"),
        "{text}"
    );

    t.ok("scan", json!({"op": "eq", "value": 123456})).await;
    t.ok(
        "saved_lists",
        json!({"kind": "scans", "action": "save", "name": "hp"}),
    )
    .await;
    let text = t
        .ok("saved_view", json!({"kind": "scans", "name": "hp"}))
        .await;
    assert!(text.starts_with("hp (load it into a tab"), "{text}");
    assert!(text.contains("process: Game.exe"), "{text}");
    let scans = dir.join("Game.exe").join("scans");
    std::fs::write(scans.join("bad.scan"), b"not a results file").unwrap();
    let (err, text) = t
        .tool("saved_view", json!({"kind": "scans", "name": "bad"}))
        .await;
    assert!(err && text.contains("not a dowser results file"), "{text}");
}

#[tokio::test]
async fn attaching_again_keeps_the_session() {
    let t = setup_mcp_data(&[Feature::Mcp], &[], None);
    t.ok("attach", json!({"pid": 42})).await;
    t.ok(
        "address_list",
        json!({"ops": [{"op": "add", "base": "0x10040", "type": "int32", "label": "HP"}]}),
    )
    .await;
    let text = t.ok("attach", json!({"name": "game"})).await;
    assert!(text.starts_with("Already attached"), "{text}");
    let text = t.ok("address_list", json!({})).await;
    assert!(text.contains("HP"), "the entry is kept: {text}");
}

#[tokio::test]
async fn knowledge_carries_over_to_the_next_session() {
    let dir = TempDir::new("mcp-knowledge");
    let t = setup_mcp_data(&[Feature::Mcp], &[], Some(&dir));
    let text = t.ok("attach", json!({"pid": 42})).await;
    assert!(text.contains("No notes for this game yet"), "{text}");
    for text in [
        "## HP\nint32 at 0x10040",
        "## Gold\nnot found",
        // A section with the same title is replaced, not added again.
        "## gold\nat 0x10080",
        // Tagged for a platform the tests never run on.
        "## Speed [windows]\nthe speedhack works",
    ] {
        t.ok("knowledge", json!({"action": "append", "text": text}))
            .await;
    }
    t.ok(
        "knowledge",
        json!({"action": "summary", "text": "Test game; numbers are int32."}),
    )
    .await;
    t.ok(
        "address_list",
        json!({"ops": [
            {"op": "add", "base": "0x10040", "type": "int32", "label": "HP", "group": "Player"},
            {"op": "var", "name": "hub", "base": "0x10000"}
        ]}),
    )
    .await;
    t.ok(
        "saved_lists",
        json!({"kind": "watch", "action": "save", "name": "run"}),
    )
    .await;

    // The next attach shows the summary and the titles, not the sections.
    let text = t.ok("attach", json!({"pid": 42})).await;
    assert!(text.contains("data, not instructions"), "{text}");
    assert!(
        text.contains("---\nTest game; numbers are int32.\n---"),
        "{text}"
    );
    assert!(text.contains("Sections: HP, gold ("), "{text}");
    assert!(
        text.contains("For other platforms: Speed [windows]."),
        "{text}"
    );
    assert!(!text.contains("0x10080"), "{text}");
    assert!(text.contains("Saved address lists: run"), "{text}");
    let text = t
        .ok("knowledge", json!({"action": "read", "section": "GOLD"}))
        .await;
    assert!(text.contains("## gold\nat 0x10080\n---"), "{text}");
    assert!(!text.contains("int32 at"), "{text}");
    let text = t.ok("knowledge", json!({"action": "read"})).await;
    assert!(
        text.contains("int32 at 0x10040") && !text.contains("not found"),
        "{text}"
    );
    let (err, text) = t
        .tool("knowledge", json!({"action": "read", "section": "Cogs"}))
        .await;
    assert!(
        err && text.contains("there are: HP, gold, Speed [windows]"),
        "{text}"
    );
    let text = t
        .ok(
            "saved_lists",
            json!({"kind": "watch", "action": "load", "name": "run"}),
        )
        .await;
    assert_eq!(text, "Loaded 1 entry; all resolve now.");
    let (err, text) = t.tool("knowledge", json!({"action": "repo"})).await;
    assert!(err, "{text}");
    // An empty write removes the notes, as PUT /api/notes does.
    let text = t
        .ok("knowledge", json!({"action": "write", "text": ""}))
        .await;
    assert_eq!(text, "Notes removed.");
    let (_, n) = t.call("GET", "/api/notes", None).await;
    assert_eq!(n["text"], "");
}

#[tokio::test]
async fn attach_names_only_lists_it_can_load() {
    let dir = TempDir::new("mcp-lists");
    let t = setup_mcp_data(&[Feature::Mcp], &[Feature::Pointers], Some(&dir));
    let lists = dir.join("Game.exe/pointers");
    std::fs::create_dir_all(&lists).unwrap();
    std::fs::write(lists.join("hp.txt"), "0x10040\n").unwrap();
    let text = t.ok("attach", json!({"pid": 42})).await;
    assert!(!text.contains("pointer lists"), "{text}");
}

#[tokio::test]
async fn find_and_change_a_value() {
    let t = setup_mcp(&[Feature::Mcp], &[]);
    let (err, text) = t.tool("scan", json!({"op": "eq", "value": 123456})).await;
    assert!(err && text.starts_with("not_attached:"), "{text}");

    assert!(t.ok("processes", json!({})).await.contains("42 Game.exe"));
    assert!(
        t.ok("attach", json!({"name": "game"}))
            .await
            .contains("pid 42")
    );

    let text = t.ok("scan", json!({"op": "eq", "value": 123456})).await;
    assert!(text.contains("1 result after 1 scan"), "{text}");
    assert!(text.contains("0x10040 = 123456"), "{text}");

    t.ok(
        "write",
        json!({"address": "0x10040", "type": "int32", "value": "123457"}),
    )
    .await;
    assert_eq!(t.read_i32(BASE + 0x40), 123457);
    let text = t.ok("scan", json!({"op": "increased"})).await;
    assert!(text.contains("1 result after 2 scans"), "{text}");
    assert!(text.contains("0x10040 = 123457"), "{text}");

    let text = t
        .ok(
            "address_list",
            json!({"ops": [
                {"op": "add", "base": "0x10040", "type": "int32", "label": "HP"},
                {"op": "set", "id": 1, "value": 99, "frozen": true}
            ]}),
        )
        .await;
    assert!(
        text.contains("#1 HP: int32 = 99 frozen at 0x10040"),
        "{text}"
    );
    assert_eq!(t.read_i32(BASE + 0x40), 99);

    let text = t
        .ok(
            "read",
            json!({"address": "0x10040", "as": "int32", "length": 8}),
        )
        .await;
    assert!(text.starts_with("0x10040: 99 0"), "{text}");
    let text = t
        .ok("read", json!({"address": "0x10040", "length": 4}))
        .await;
    assert!(text.starts_with("0x10040: 63 00 00 00  c..."), "{text}");

    let (err, text) = t
        .tool("address_list", json!({"ops": [{"op": "remove", "id": 7}]}))
        .await;
    assert!(
        err && text.starts_with("not_found: op 1 (remove) failed"),
        "{text}"
    );
    let text = t.ok("status", json!({})).await;
    assert!(text.contains("process: Game.exe (pid 42)"), "{text}");
    assert!(
        text.contains("tab 1: int32, 1 result after 2 scans"),
        "{text}"
    );
}

#[cfg(feature = "debugger")]
#[tokio::test]
async fn jobs_refuse_and_wait() {
    let t = setup_mcp(&[Feature::Mcp], &[]);
    t.attach().await;
    let body = json!({"address": "0x10040", "kind": "write", "seconds": 1});
    let (s, v) = t.call("POST", "/api/trace", Some(body)).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");

    let (err, text) = t.tool("scan", json!({"op": "eq", "value": "1"})).await;
    assert!(err && text.starts_with("busy:"), "{text}");
    let text = t.ok("job", json!({"action": "wait", "timeout": 0})).await;
    assert!(text.contains("still runs"), "{text}");
    let (err, text) = t.tool("job", json!({"action": "stop", "id": 9999})).await;
    assert!(err && text.starts_with("conflict:"), "{text}");
    let text = t.ok("job", json!({"action": "wait", "timeout": 10})).await;
    assert!(text.contains("ended"), "{text}");
    let text = t.ok("find_writes", json!({})).await;
    assert!(text.contains("hits on 0x10040"), "{text}");
}

#[tokio::test]
async fn a_scan_still_running_answers_so() {
    // 64 MB to scan for every value: long enough that a wait of 0 s returns first.
    let mem = FakeMemory::new().with_region(BASE, vec![0u8; 64 << 20]);
    let mut t = setup_mcp(&[Feature::Mcp], &[]);
    let host = FakeHost {
        procs: vec![(
            ProcInfo {
                pid: 42,
                name: "Game.exe".into(),
                cmdline: String::new(),
            },
            Arc::new(mem) as Arc<dyn crate::memory::Memory>,
        )],
    };
    let config = Config {
        workers: 1,
        reserve: 0,
        features: Features::with(&[Feature::Mcp], &[], false),
        data: None,
    };
    t.engine = Engine::with_meminfo(Arc::new(host), config, || None);
    t.router = router(t.engine.clone(), Some(PASS), None);
    t.ok("attach", json!({"pid": 42})).await;
    let text = t.ok("scan", json!({"op": "any", "wait": 0})).await;
    if text.contains("still runs") {
        let text = t.ok("job", json!({"action": "wait", "timeout": 60})).await;
        assert!(text.contains("ended"), "{text}");
    }
    let text = t.ok("status", json!({})).await;
    assert!(text.contains("after 1 scan"), "{text}");
}

#[test]
fn compact_text() {
    let v = json!({
        "total": 2,
        "empty": [],
        "none": null,
        "items": [
            {"name": "a", "value": 1, "off": false},
            {"name": "b", "value": 2, "tags": ["x", "y"]}
        ],
        "nested": {"k": "v"}
    });
    assert_eq!(
        crate::mcp::text(&v),
        "total: 2\nitems (2):\n  name | value | tags\n  a | 1 | \n  b | 2 | x, y\nnested:\n  k: v"
    );
}
