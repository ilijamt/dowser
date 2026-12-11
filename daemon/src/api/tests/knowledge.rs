//! The knowledge base: notes, and the shared repository against a fake GitHub.

use super::*;

/// A PE header page linked at `stamp`.
fn pe(stamp: u32) -> Vec<u8> {
    let mut h = vec![0u8; 0x1000];
    h[..2].copy_from_slice(b"MZ");
    h[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
    h[0x80..0x84].copy_from_slice(b"PE\0\0");
    h[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
    h[0x88..0x8c].copy_from_slice(&stamp.to_le_bytes());
    h
}

const EXE: u64 = 0x40000;

fn game() -> FakeMemory {
    FakeMemory::new()
        .with_region(BASE, vec![0u8; 0x1000])
        .with_file(EXE, pe(0x5f00_0001), "/g/Game.exe")
}

#[tokio::test]
async fn notes_remember_the_game_version() {
    let dir = TempDir::new("notes");
    let t = setup_data(game(), Some(dir.to_path_buf()));
    let (s, _) = t.call("GET", "/api/notes", None).await;
    assert_eq!(s, StatusCode::CONFLICT, "nothing attached");
    t.attach().await;
    let (s, v) = t.call("GET", "/api/notes", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["text"], "");
    assert_eq!(v["game"], "Game.exe");
    assert_eq!(v["fingerprint"], "Game.exe 5f000001 1000");
    assert_eq!(v["stale"], false);

    let (s, v) = t.call("PUT", "/api/notes", Some(json!({"text": 5}))).await;
    assert_eq!(
        (s, &v["code"]),
        (StatusCode::BAD_REQUEST, &json!("bad_request")),
        "{v}"
    );
    let (s, v) = t
        .call(
            "PUT",
            "/api/notes",
            Some(json!({"text": "# HP\nfixed at +0x50"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["written"], "Game.exe 5f000001 1000");
    assert!(v["updated"].as_u64().unwrap() > 0);
    let file = dir.join("Game.exe").join("notes.md");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "# HP\nfixed at +0x50"
    );

    // The game updates: the notes are marked as written for another version.
    t.mem
        .write_at(EXE + 0x88, &0x6000_0000u32.to_le_bytes())
        .unwrap();
    t.attach().await;
    let (_, v) = t.call("GET", "/api/notes", None).await;
    assert_eq!(v["stale"], true, "{v}");
    assert_eq!(v["text"], "# HP\nfixed at +0x50");

    let big = "x".repeat(crate::knowledge::NOTES_MAX + 1);
    let (s, _) = t
        .call("PUT", "/api/notes", Some(json!({"text": big})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, v) = t
        .call("PUT", "/api/notes", Some(json!({"text": "  "})))
        .await;
    assert_eq!((s, &v["text"]), (StatusCode::OK, &json!("")));
    assert!(!file.exists(), "empty notes remove the file");
}

#[cfg(feature = "repo")]
mod repo {
    use super::*;
    use crate::features::Feature;
    use crate::knowledge::blob_sha;
    use crate::knowledge::repo::Remote;
    use axum::Json;
    use axum::extract::{Path as UrlPath, State as St};
    use axum::routing::{get, post};
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    /// The fake GitHub: one repository's `main`, and what uploads sent.
    #[derive(Default)]
    struct Hub {
        files: BTreeMap<String, String>,
        push: bool,
        /// Paths and contents of the last tree posted, and where.
        posted: Vec<(String, String)>,
        tree_repo: String,
        refs: Vec<String>,
        pulls: Vec<Value>,
        forked: bool,
    }

    type Shared = Arc<Mutex<Hub>>;

    async fn serve(hub: Shared) -> String {
        let app = axum::Router::new()
            .route(
                "/repos/{o}/{n}",
                get(|St(h): St<Shared>| async move {
                    let push = h.lock().unwrap().push;
                    Json(json!({"permissions": {"push": push}}))
                }),
            )
            .route(
                "/repos/{o}/{n}/branches/{b}",
                get(|| async {
                    Json(json!({"commit": {"sha": "c1", "commit": {"tree": {"sha": "t1"}}}}))
                }),
            )
            .route(
                "/repos/{o}/{n}/git/trees/{t}",
                get(|St(h): St<Shared>| async move {
                    let h = h.lock().unwrap();
                    let tree: Vec<Value> = h
                        .files
                        .iter()
                        .map(|(p, c)| json!({"path": p, "type": "blob", "sha": blob_sha(c.as_bytes()), "size": c.len()}))
                        .chain([json!({"path": "games", "type": "tree", "sha": "x"})])
                        .collect();
                    Json(json!({"tree": tree, "truncated": false}))
                }),
            )
            .route(
                "/raw/{o}/{n}/{c}/{*path}",
                get(|St(h): St<Shared>, UrlPath((_, _, _, path)): UrlPath<(String, String, String, String)>| async move {
                    match h.lock().unwrap().files.get(&path) {
                        Some(c) => (StatusCode::OK, c.clone()),
                        None => (StatusCode::NOT_FOUND, String::new()),
                    }
                }),
            )
            .route(
                "/repos/{o}/{n}/forks",
                post(|St(h): St<Shared>| async move {
                    h.lock().unwrap().forked = true;
                    Json(json!({"full_name": "me/packs"}))
                }),
            )
            .route("/repos/{o}/{n}/merge-upstream", post(|| async { Json(json!({})) }))
            .route(
                "/repos/{o}/{n}/git/trees",
                post(|St(h): St<Shared>, UrlPath((o, n)): UrlPath<(String, String)>, Json(b): Json<Value>| async move {
                    let mut h = h.lock().unwrap();
                    assert_eq!(b["base_tree"], "t1");
                    h.tree_repo = format!("{o}/{n}");
                    h.posted = b["tree"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|e| (e["path"].as_str().unwrap().into(), e["content"].as_str().unwrap().into()))
                        .collect();
                    Json(json!({"sha": "t2"}))
                }),
            )
            .route(
                "/repos/{o}/{n}/git/commits",
                post(|Json(b): Json<Value>| async move {
                    assert_eq!((&b["tree"], &b["parents"][0]), (&json!("t2"), &json!("c1")));
                    Json(json!({"sha": "c2"}))
                }),
            )
            .route(
                "/repos/{o}/{n}/git/refs",
                post(|St(h): St<Shared>, Json(b): Json<Value>| async move {
                    assert_eq!(b["sha"], "c2");
                    h.lock().unwrap().refs.push(b["ref"].as_str().unwrap().into());
                    Json(json!({}))
                }),
            )
            .route(
                "/repos/{o}/{n}/pulls",
                post(|St(h): St<Shared>, Json(b): Json<Value>| async move {
                    h.lock().unwrap().pulls.push(b);
                    Json(json!({"html_url": "https://github.com/owner/packs/pull/7"}))
                }),
            )
            .with_state(hub);
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        format!("http://{addr}")
    }

    async fn setup(hub: Shared, token: Option<&str>, dir: &TempDir) -> T {
        let url = serve(hub).await;
        let mem = Arc::new(game());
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
            features: Features::with(&[Feature::Repo], &[], true),
            data: Some(dir.to_path_buf()),
        };
        let engine = Engine::with_meminfo(Arc::new(host), config, || None);
        let remote = Remote::parse("owner/packs", token.map(Into::into))
            .unwrap()
            .with_hosts(&url, &format!("{url}/raw"));
        let other = Remote::parse("someone/more-packs", None)
            .unwrap()
            .with_hosts(&url, &format!("{url}/raw"));
        engine.set_repos(vec![remote, other]);
        T {
            router: router(engine.clone(), Some(PASS), None),
            mem,
            engine,
        }
    }

    const WATCH: &str =
        r#"[{"base":"Game.exe+0x10","offsets":["0x54"],"type":"int32","length":4,"label":"HP"}]"#;

    #[tokio::test]
    async fn download_status_and_upload() {
        let dir = TempDir::new("repo");
        let hub = Shared::default();
        {
            let mut h = hub.lock().unwrap();
            h.push = true;
            for (p, c) in [
                ("games/Game.exe/notes.md", "HP is at $hp+0x50"),
                (
                    "games/Game.exe/pack.json",
                    r#"{"game":"Game.exe","fingerprint":"Game.exe 1 1000"}"#,
                ),
                ("games/Game.exe/watch/run.json", WATCH),
                ("games/Game.exe/watch/bad.json", "not json"),
                ("games/Game.exe/scans/x.scan", "never shared"),
                ("games/Other.exe/notes.md", "other"),
                ("README.md", "packs"),
            ] {
                h.files.insert(p.into(), c.into());
            }
        }
        let t = setup(hub.clone(), Some("tok"), &dir).await;
        let (_, r) = t.call("GET", "/api/repos", None).await;
        assert_eq!(r[0]["repo"], "owner/packs");
        assert_eq!(
            (&r[1]["repo"], &r[1]["canUpload"]),
            (&json!("someone/more-packs"), &json!(false))
        );
        let (s, _) = t.call("GET", "/api/repo/games?repo=nobody/x", None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (s, _) = t
            .call("GET", "/api/repo/games?repo=Someone/More-Packs", None)
            .await;
        assert_eq!(s, StatusCode::OK);
        let (_, g) = t.call("GET", "/api/repo/games", None).await;
        assert_eq!(
            g,
            json!([{"game": "Game.exe", "files": 3}, {"game": "Other.exe", "files": 1}])
        );

        t.attach().await;
        let (s, v) = t.call("GET", "/api/repo", None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["canUpload"], true);
        assert_eq!(v["stale"], true, "the pack is for another build");
        let states: Vec<_> = v["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| (f["path"].as_str().unwrap(), f["state"].as_str().unwrap()))
            .collect();
        assert_eq!(
            states,
            [
                ("notes.md", "remote"),
                ("watch/bad.json", "remote"),
                ("watch/run.json", "remote")
            ]
        );

        // Local notes differ: kept unless overwriting; a broken list is refused.
        t.call("PUT", "/api/notes", Some(json!({"text": "mine"})))
            .await;
        let (s, v) = t.call("POST", "/api/repo/download", Some(json!({}))).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let results: Vec<_> = v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| (f["path"].as_str().unwrap(), f["result"].as_str().unwrap()))
            .collect();
        assert_eq!(
            results,
            [
                ("notes.md", "kept"),
                ("watch/bad.json", "failed"),
                ("watch/run.json", "downloaded")
            ]
        );
        let (_, files) = t.call("GET", "/api/files/watch", None).await;
        assert_eq!(files.as_array().unwrap().len(), 1);
        let (s, v) = t
            .call(
                "POST",
                "/api/repo/download",
                Some(json!({"files": ["notes.md"], "overwrite": true})),
            )
            .await;
        assert_eq!(
            (s, &v["items"][0]["result"]),
            (StatusCode::OK, &json!("downloaded"))
        );
        let (_, n) = t.call("GET", "/api/notes", None).await;
        assert_eq!(
            (&n["text"], &n["stale"]),
            (&json!("HP is at $hp+0x50"), &json!(true))
        );
        let (s, _) = t
            .call(
                "POST",
                "/api/repo/download",
                Some(json!({"files": ["watch/none.json"]})),
            )
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND);

        // Nothing differs yet; then a new list goes up, without a pack (no notes).
        let (s, v) = t.call("POST", "/api/repo/upload", Some(json!({}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        t.call(
            "POST",
            "/api/watch",
            Some(json!({"base": "0x10010", "type": "int32", "label": "gold"})),
        )
        .await;
        t.call("POST", "/api/files/watch", Some(json!({"name": "gold"})))
            .await;
        let (s, v) = t
            .call(
                "POST",
                "/api/repo/upload",
                Some(json!({"message": "Gold for Game"})),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["url"], "https://github.com/owner/packs/pull/7");
        assert_eq!(v["files"], json!(["watch/gold.json"]));
        {
            let h = hub.lock().unwrap();
            assert_eq!(h.tree_repo, "owner/packs");
            let paths: Vec<_> = h.posted.iter().map(|(p, _)| p.as_str()).collect();
            assert_eq!(paths, ["games/Game.exe/watch/gold.json"]);
            assert!(h.refs[0].starts_with("refs/heads/dowser/Game-exe-"));
            let pr = &h.pulls[0];
            assert_eq!(
                (&pr["title"], &pr["base"]),
                (&json!("Gold for Game"), &json!("main"))
            );
            assert!(pr["head"].as_str().unwrap().starts_with("dowser/Game-exe-"));
            assert!(!h.forked);
        }

        // Notes go up with the pack they were written for, not the running build's.
        std::fs::write(dir.join("Game.exe/notes.md"), "HP moved").unwrap();
        let (s, v) = t
            .call(
                "POST",
                "/api/repo/upload",
                Some(json!({"files": ["notes.md"]})),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let h = hub.lock().unwrap();
        let paths: Vec<_> = h.posted.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            paths,
            ["games/Game.exe/notes.md", "games/Game.exe/pack.json"]
        );
        assert!(
            h.posted[1].1.contains("Game.exe 1 1000"),
            "{}",
            h.posted[1].1
        );
    }

    #[tokio::test]
    async fn uploads_through_a_fork_and_needs_a_token() {
        let dir = TempDir::new("repo-fork");
        let hub = Shared::default();
        let t = setup(hub.clone(), Some("tok"), &dir).await;
        t.attach().await;
        t.call("PUT", "/api/notes", Some(json!({"text": "notes"})))
            .await;
        let (s, v) = t.call("POST", "/api/repo/upload", Some(json!({}))).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        {
            let h = hub.lock().unwrap();
            assert!(h.forked);
            assert_eq!(h.tree_repo, "me/packs");
            assert!(
                h.pulls[0]["head"]
                    .as_str()
                    .unwrap()
                    .starts_with("me:dowser/")
            );
            assert_eq!(h.pulls[0]["title"], "Game.exe: notes and saved lists");
        }
        // A file over the limit is listed but never read or sent.
        let big = dir.join("Game.exe/watch/big.json");
        std::fs::create_dir_all(big.parent().unwrap()).unwrap();
        std::fs::write(&big, vec![b' '; (1 << 20) + 1]).unwrap();
        let (s, v) = t
            .call(
                "POST",
                "/api/repo/upload",
                Some(json!({"files": ["watch/big.json"]})),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        assert!(v["error"].as_str().unwrap().contains("larger than"), "{v}");

        let dir = TempDir::new("repo-anon");
        let t = setup(Shared::default(), None, &dir).await;
        t.attach().await;
        let (_, v) = t.call("GET", "/api/repo", None).await;
        assert_eq!(v["canUpload"], false);
        let (s, _) = t.call("POST", "/api/repo/upload", Some(json!({}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }
}
