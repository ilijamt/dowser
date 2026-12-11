//! Feature `scripts`: stored script text.

use std::net::SocketAddr;

use axum::extract::ConnectInfo;

use super::*;

/// `method` on script `name` with a plain-text body; the answer's status and body.
async fn raw(t: &T, method: &str, name: &str, body: String) -> (StatusCode, Vec<u8>) {
    let mut req = Request::builder()
        .method(method)
        .uri(format!("/api/scripts/{name}"))
        .header("authorization", format!("Bearer {PASS}"))
        .header("content-type", "text/plain")
        .body(HttpBody::from(body))
        .unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([10, 0, 0, 2], 50000))));
    let res = t.router.clone().oneshot(req).await.unwrap();
    let s = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
        .await
        .unwrap();
    (s, bytes.to_vec())
}

async fn put(t: &T, name: &str, body: String) -> (StatusCode, Value) {
    let (s, bytes) = raw(t, "PUT", name, body).await;
    (s, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn scripts_are_put_listed_replaced_and_deleted() {
    let dir = TempDir::new("scripts");
    let t = setup_data(
        FakeMemory::new().with_region(BASE, vec![0; 0x1000]),
        Some(dir.to_path_buf()),
    );
    let (s, _) = put(&t, "god", "[ENABLE]\n".into()).await;
    assert_eq!(s, StatusCode::CONFLICT, "nothing attached");
    t.attach().await;

    let (s, v) = put(&t, "god", "[ENABLE]\n".into()).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    put(&t, "_other1", "x".into()).await;
    let (_, list) = t.call("GET", "/api/scripts", None).await;
    assert_eq!(
        list,
        json!([
            {"name": "god", "enabled": false, "error": null, "writes": [], "symbols": []},
            {"name": "_other1", "enabled": false, "error": null, "writes": [], "symbols": []},
        ])
    );

    // Replacing keeps the place; the CT routes see the same list.
    put(&t, "god", "[DISABLE]\n".into()).await;
    let (_, ct) = t.call("GET", "/api/ct/scripts", None).await;
    assert_eq!(ct[0], json!({"name": "god", "script": "[DISABLE]\n"}));
    assert_eq!(ct.as_array().unwrap().len(), 2);
    // The editor reads one script's text.
    let (s, text) = raw(&t, "GET", "god", String::new()).await;
    assert_eq!((s, &text[..]), (StatusCode::OK, &b"[DISABLE]\n"[..]));
    let (s, _) = raw(&t, "GET", "none", String::new()).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // Saved lists keep them.
    t.call("POST", "/api/files/watch", Some(json!({"name": "s"})))
        .await;
    t.call("DELETE", "/api/ct/scripts", None).await;
    let (_, list) = t.call("GET", "/api/scripts", None).await;
    assert_eq!(list, json!([]));
    t.call("POST", "/api/files/watch/load", Some(json!({"name": "s"})))
        .await;
    let (_, list) = t.call("GET", "/api/scripts", None).await;
    assert_eq!(list.as_array().unwrap().len(), 2);

    let (s, _) = t.call("DELETE", "/api/scripts/god", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, v) = t.call("DELETE", "/api/scripts/god", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");

    // Detach clears them.
    t.call("POST", "/api/detach", None).await;
    t.attach().await;
    let (_, list) = t.call("GET", "/api/scripts", None).await;
    assert_eq!(list, json!([]));
}

#[tokio::test]
async fn a_loaded_list_gets_valid_script_names() {
    let dir = TempDir::new("scriptnames");
    let t = setup_data(
        FakeMemory::new().with_region(BASE, vec![0; 0x1000]),
        Some(dir.to_path_buf()),
    );
    t.attach().await;
    // Saved before scripts had to have variable names, or edited by hand.
    let list = json!({"entries": [], "scripts": [
        {"name": "Infinite health", "script": "[ENABLE]\n"},
        {"name": "god", "script": "[ENABLE]\n"},
        {"name": "GOD", "script": "[ENABLE]\n"},
    ]});
    let (s, v) = t
        .call("PUT", "/api/files/watch/old/content", Some(list))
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
    let (_, list) = t.call("GET", "/api/scripts", None).await;
    let names: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Infinite_health", "god", "GOD_2"]);
    let (s, _) = t.call("GET", "/api/scripts/Infinite_health", None).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn scripts_refuse_bad_names_and_limits() {
    let t = setup_data(FakeMemory::new().with_region(BASE, vec![0; 0x1000]), None);
    t.attach().await;
    for bad in ["1abc", "a-b", "a%20b", &"n".repeat(33)] {
        let (s, v) = put(&t, bad, "x".into()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}: {v}");
    }
    let (s, _) = put(&t, "big", "x".repeat(32 << 10)).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = put(&t, "big", "x".repeat((32 << 10) + 1)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    for i in 1..64 {
        let (s, v) = put(&t, &format!("s{i}"), "x".into()).await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    }
    let (s, _) = put(&t, "one_more", "x".into()).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Replacing one at the limit still works.
    let (s, _) = put(&t, "s1", "y".into()).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn scripts_off_has_no_routes_but_definitions_stay() {
    let t = setup_features(
        FakeMemory::new().with_region(BASE, vec![0; 0x1000]),
        None,
        &[Feature::Scripts],
    );
    t.attach().await;
    let (s, _) = t.call("GET", "/api/scripts", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert!(!st["features"].to_string().contains("scripts"));
}

#[cfg(feature = "debugger")]
mod check {
    use super::*;

    const GOOD: &str = "[ENABLE]\naobscan(hook, 89 68 44 89 d8)\nalloc(newmem, 128)\nlabel(ret)\n\
                        newmem:\nmov [rax+44], ebp\njmp ret\nhook:\njmp newmem\nret:\n";

    fn game() -> T {
        let mut image = pe_image(0x1000, &[]);
        image[0x200..0x206].copy_from_slice(&[0x89, 0x68, 0x44, 0x89, 0xd8, 0xc3]);
        setup_data(
            FakeMemory::new().with_file(0x40000, image, "/games/Game.exe"),
            None,
        )
    }

    fn snapshot(t: &T) -> Vec<u8> {
        let mut b = vec![0; 0x1000];
        t.mem.read_at(0x40000, &mut b);
        b
    }

    #[tokio::test]
    async fn good_script_plan_and_no_writes() {
        let t = game();
        let (s, _) = t.call("POST", "/api/scripts/god/check", None).await;
        assert_eq!(s, StatusCode::CONFLICT, "not attached");
        t.attach().await;
        let (s, _) = t.call("POST", "/api/scripts/god/check", None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        put(&t, "god", GOOD.into()).await;
        let before = snapshot(&t);
        let (s, v) = t.call("POST", "/api/scripts/god/check", None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["allocs"][0]["name"], "newmem");
        assert!(v["allocs"][0]["size"].as_u64().unwrap() >= 128);
        assert!(
            v["allocs"][0]["address"]
                .as_str()
                .unwrap()
                .starts_with("0x")
        );
        let hook = v["writes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["address"] == "0x40200")
            .expect("hook write");
        assert_eq!(hook["static"], "Game.exe+0x200");
        assert_eq!(hook["original"], "89 68 44 89 d8");
        assert!(hook["new"].as_str().unwrap().starts_with("e9 "));
        assert!(!hook["before"].as_array().unwrap().is_empty());
        assert!(
            hook["before"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("mov")
        );
        assert!(
            hook["after"][0]["text"]
                .as_str()
                .unwrap()
                .starts_with("jmp")
        );
        assert_eq!(snapshot(&t), before, "a check writes nothing");
        let (_, list) = t.call("GET", "/api/scripts", None).await;
        assert_eq!(list[0]["error"], Value::Null);
    }

    #[tokio::test]
    async fn errors_are_kept_until_the_text_changes() {
        let t = game();
        t.attach().await;
        for text in [
            "[ENABLE]\nbogus!!\n",
            "[ENABLE]\naobscan(h, de ad be ef)\nh:\nnop 1\n",
            "[ENABLE]\naobscanmodule(h, Nope.dll, 89)\nh:\nnop 1\n",
        ] {
            put(&t, "bad", text.into()).await;
            let (s, v) = t.call("POST", "/api/scripts/bad/check", None).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{text}: {v}");
            assert!(v["error"].as_str().unwrap().starts_with("line "), "{v}");
            let (_, list) = t.call("GET", "/api/scripts", None).await;
            assert_eq!(list[0]["error"], v["error"]);
        }
        put(&t, "bad", GOOD.into()).await;
        let (_, list) = t.call("GET", "/api/scripts", None).await;
        assert_eq!(list[0]["error"], Value::Null, "new text clears it");
    }
}

/// Enable and disable against the fake tracee: `alloc_near` hands out spare pages,
/// `patch_code` checks and writes.
#[cfg(feature = "debugger")]
mod run {
    use super::*;

    const GAME: u64 = 0x40000;
    const PAGE: u64 = 0x80000;
    const CODE: [u8; 6] = [0x89, 0x68, 0x44, 0x89, 0xd8, 0xc3];
    /// The classic code cave, with a symbol for the hook and a `[DISABLE]` that puts the
    /// original instructions back.
    const CAVE: &str = "[ENABLE]\naobscan(hook, 89 68 44 89 d8)\nalloc(newmem, 128)\nlabel(ret)\n\
                        registersymbol(hook)\nnewmem:\nmov [rax+44], ebp\njmp ret\n\
                        hook:\njmp newmem\nret:\n\
                        [DISABLE]\nhook:\ndb 89 68 44 89 d8\nunregistersymbol(hook)\ndealloc(newmem)\n";

    fn game(data: Option<std::path::PathBuf>) -> T {
        let mut image = pe_image(0x1000, &[]);
        image[0x200..0x206].copy_from_slice(&CODE);
        setup_data(
            FakeMemory::new()
                .with_file(GAME, image, "/games/Game.exe")
                .with_spare_page(PAGE),
            data,
        )
    }

    fn read(t: &T, a: u64, n: usize) -> Vec<u8> {
        let mut b = vec![0u8; n];
        t.mem.read_at(a, &mut b);
        b
    }

    async fn post(t: &T, path: &str) -> (StatusCode, Value) {
        t.call("POST", path, None).await
    }

    #[tokio::test]
    async fn enable_writes_the_plan_and_disable_runs_its_section() {
        let dir = TempDir::new("scripts-run");
        let t = game(Some(dir.to_path_buf()));
        t.attach().await;
        put(&t, "cave", CAVE.into()).await;
        let watch = json!({"base": "$hook", "type": "uint8"});
        let (s, _) = t.call("POST", "/api/watch", Some(watch.clone())).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "no $hook before enabling");

        let (s, v) = post(&t, "/api/scripts/cave/enable").await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        // The hook jumps to the spare page, linked again there (it was planned elsewhere).
        let hook = read(&t, GAME + 0x200, 5);
        assert_eq!(hook[0], 0xe9);
        let rel = i32::from_le_bytes(hook[1..5].try_into().unwrap());
        assert_eq!((GAME + 0x205) as i64 + rel as i64, PAGE as i64);
        let cave = read(&t, PAGE, 8);
        assert_eq!(cave[..3], CODE[..3], "mov [rax+44h],ebp");
        assert_eq!(cave[3], 0xe9);
        let rel = i32::from_le_bytes(cave[4..8].try_into().unwrap());
        assert_eq!((PAGE + 8) as i64 + rel as i64, (GAME + 0x205) as i64);
        let (_, list) = t.call("GET", "/api/scripts", None).await;
        assert_eq!(
            list[0],
            json!({"name": "cave", "enabled": true, "error": null, "symbols": ["hook"],
                   "writes": [{"address": "0x80000", "length": 8},
                              {"address": "0x40200", "length": 5}]})
        );

        // $hook resolves while enabled, but is no variable to list, edit or save.
        let (s, _) = t.call("POST", "/api/watch", Some(watch)).await;
        assert_eq!(s, StatusCode::CREATED);
        let (_, w) = t.call("GET", "/api/watch", None).await;
        assert_eq!(
            (&w[0]["address"], &w[0]["value"]),
            (&json!("0x40200"), &json!("233"))
        );
        let (_, vars) = t.call("GET", "/api/vars", None).await;
        assert_eq!(vars, json!([]));
        let (s, _) = t
            .call("PUT", "/api/vars/hook", Some(json!({"base": "0x1"})))
            .await;
        assert_eq!(s, StatusCode::CONFLICT);
        let (s, _) = t.call("DELETE", "/api/vars/hook", None).await;
        assert_eq!(s, StatusCode::CONFLICT);
        t.call("POST", "/api/files/watch", Some(json!({"name": "s"})))
            .await;
        let (_, file) = t.call("GET", "/api/files/watch/s/content", None).await;
        assert_eq!(file["vars"], json!([]), "{file}");
        assert_eq!(file["entries"][0]["base"], "$hook");

        // Enabling again does nothing; the script and the list are not to be replaced.
        let (s, _) = post(&t, "/api/scripts/cave/enable").await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        let (s, _) = put(&t, "cave", "[ENABLE]\n".into()).await;
        assert_eq!(s, StatusCode::CONFLICT);
        let (s, _) = t.call("DELETE", "/api/scripts/cave", None).await;
        assert_eq!(s, StatusCode::CONFLICT);
        let (s, _) = t.call("DELETE", "/api/ct/scripts", None).await;
        assert_eq!(s, StatusCode::CONFLICT);
        let (s, _) = t
            .call("POST", "/api/files/watch/load", Some(json!({"name": "s"})))
            .await;
        assert_eq!(s, StatusCode::CONFLICT);

        let (s, v) = post(&t, "/api/scripts/cave/disable").await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        assert_eq!(read(&t, GAME + 0x200, 6), CODE);
        let (_, w) = t.call("GET", "/api/watch", None).await;
        assert_eq!(w[0]["address"], Value::Null, "$hook is gone");
        let (_, list) = t.call("GET", "/api/scripts", None).await;
        assert_eq!(
            list[0],
            json!({"name": "cave", "enabled": false, "error": null, "writes": [], "symbols": []})
        );
        let (s, _) = post(&t, "/api/scripts/cave/disable").await;
        assert_eq!(s, StatusCode::NO_CONTENT, "disabling again does nothing");
        // A saved entry on a script's symbol loads.
        let (s, v) = t
            .call("POST", "/api/files/watch/load", Some(json!({"name": "s"})))
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
    }

    #[tokio::test]
    async fn readmem_keeps_the_original_code_in_the_cave() {
        let t = game(None);
        t.attach().await;
        // `[DISABLE]` copies the originals back from the cave, which exists by then.
        let text = "[ENABLE]\naobscan(INJECT, 89 68 44 89 d8)\nalloc(newmem, 100)\n\
                    label(originalcode)\nlabel(returnhere)\nregistersymbol(INJECT)\n\
                    newmem:\noriginalcode:\nreadmem(INJECT, 5)\njmp returnhere\n\
                    INJECT:\njmp newmem\nreturnhere:\n\
                    [DISABLE]\nINJECT:\nreadmem(newmem, 5)\nunregistersymbol(INJECT)\n";
        put(&t, "cave", text.into()).await;
        let (s, v) = post(&t, "/api/scripts/cave/check").await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let cave = v["writes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["original"] == "")
            .expect("the cave");
        assert!(
            cave["new"]
                .as_str()
                .unwrap()
                .starts_with("89 68 44 89 d8 e9 "),
            "{cave}"
        );

        let (s, v) = post(&t, "/api/scripts/cave/enable").await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        assert_eq!(read(&t, PAGE, 5), CODE[..5]);
        assert_eq!(read(&t, GAME + 0x200, 1), [0xe9]);
        let rel = i32::from_le_bytes(read(&t, PAGE + 6, 4).try_into().unwrap());
        assert_eq!((PAGE + 10) as i64 + rel as i64, (GAME + 0x205) as i64);

        let (s, v) = post(&t, "/api/scripts/cave/disable").await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        let (_, list) = t.call("GET", "/api/scripts", None).await;
        assert_eq!(list[0]["error"], Value::Null, "{list}");
        assert_eq!(read(&t, GAME + 0x200, 6), CODE);
    }

    #[tokio::test]
    async fn a_large_alloc_is_mapped_as_one_run() {
        let mut image = pe_image(0x1000, &[]);
        image[0x200..0x206].copy_from_slice(&CODE);
        let t = setup_with(
            FakeMemory::new()
                .with_file(GAME, image, "/games/Game.exe")
                .with_spare_page(PAGE + 0x10000)
                .with_spare_pages(PAGE, 2),
        );
        t.attach().await;
        // Code at the far end of two pages, and a small alloc that still gets one page.
        let text = "[ENABLE]\naobscan(hook, 89 68 44 89 d8)\nalloc(big, 2000)\nalloc(small, 10)\n\
                    label(ret)\nbig+1ff0:\nmov [rax+44], ebp\njmp ret\nsmall:\ndd 1\n\
                    hook:\njmp big+1ff0\nret:\n";
        put(&t, "big", text.into()).await;
        let (s, v) = post(&t, "/api/scripts/big/check").await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["allocs"][0]["size"], 0x2000);

        let (s, v) = post(&t, "/api/scripts/big/enable").await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        let rel = i32::from_le_bytes(read(&t, GAME + 0x201, 4).try_into().unwrap());
        assert_eq!((GAME + 0x205) as i64 + rel as i64, (PAGE + 0x1ff0) as i64);
        assert_eq!(read(&t, PAGE + 0x1ff0, 3), CODE[..3]);
        assert_eq!(read(&t, PAGE + 0x10000, 4), [1, 0, 0, 0]);
    }

    #[tokio::test]
    async fn an_enabled_scripts_code_is_disassembled() {
        let t = game(None);
        t.attach().await;
        put(&t, "cave", CAVE.into()).await;
        let (s, _) = t.call("GET", "/api/scripts/cave/code", None).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "not enabled yet");
        let (s, _) = t.call("GET", "/api/scripts/none/code", None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);

        post(&t, "/api/scripts/cave/enable").await;
        let (s, v) = t.call("GET", "/api/scripts/cave/code", None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let texts = |rows: &Value| -> Vec<String> {
            rows.as_array()
                .unwrap()
                .iter()
                .map(|r| r["text"].as_str().unwrap().to_string())
                .collect()
        };
        // The cave in its own page: nothing was there before.
        assert_eq!(v[0]["address"], "0x80000");
        assert_eq!(v[0].get("static"), None);
        assert_eq!(v[0]["original"], json!([]));
        assert_eq!(texts(&v[0]["new"])[0], "mov [rax+44h],ebp");
        // The hook in the game's code, at its module+offset.
        assert_eq!(v[1]["address"], "0x40200");
        assert_eq!(v[1]["static"], "Game.exe+0x200");
        assert_eq!(
            texts(&v[1]["original"]),
            ["mov [rax+44h],ebp", "mov eax,ebx"]
        );
        assert_eq!(v[1]["new"][0]["bytes"].as_str().unwrap().len(), 14);

        post(&t, "/api/scripts/cave/disable").await;
        let (s, _) = t.call("GET", "/api/scripts/cave/code", None).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "gone once disabled");
    }

    #[tokio::test]
    async fn without_a_disable_section_the_originals_go_back() {
        let t = game(None);
        t.attach().await;
        let text =
            CAVE.split("[DISABLE]").next().unwrap().to_string() + "Game.exe+210:\ndb 01 02\n";
        put(&t, "cave", text).await;
        let before = read(&t, GAME, 0x1000);
        let (s, v) = post(&t, "/api/scripts/cave/enable").await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        assert_eq!(read(&t, GAME + 0x210, 2), [1, 2]);
        let (s, _) = post(&t, "/api/scripts/cave/disable").await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        assert_eq!(read(&t, GAME, 0x1000), before);
        let (_, list) = t.call("GET", "/api/scripts", None).await;
        assert_eq!(list[0]["error"], Value::Null);
    }

    #[tokio::test]
    async fn a_failing_disable_section_restores_the_originals() {
        let t = game(None);
        t.attach().await;
        let text = CAVE.replace("[DISABLE]\n", "[DISABLE]\nassert(hook, de ad)\n");
        put(&t, "cave", text).await;
        let before = read(&t, GAME, 0x1000);
        post(&t, "/api/scripts/cave/enable").await;
        assert_ne!(read(&t, GAME, 0x1000), before);
        let (s, v) = post(&t, "/api/scripts/cave/disable").await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        assert_eq!(read(&t, GAME, 0x1000), before);
        let (_, list) = t.call("GET", "/api/scripts", None).await;
        assert_eq!(list[0]["enabled"], false);
        let e = list[0]["error"].as_str().unwrap();
        assert!(
            e.contains("[DISABLE] failed") && e.contains("assert"),
            "{e}"
        );
    }

    #[tokio::test]
    async fn a_resolve_failure_changes_nothing() {
        let t = game(None);
        t.attach().await;
        put(
            &t,
            "bad",
            "[ENABLE]\nalloc(m, 16)\nm:\nnop 1\nGame.exe+200:\njmp nowhere\n".into(),
        )
        .await;
        let before = (read(&t, GAME, 0x1000), read(&t, PAGE, 0x100));
        let (s, v) = post(&t, "/api/scripts/bad/enable").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(v["error"].as_str().unwrap().starts_with("line 6:"), "{v}");
        assert_eq!((read(&t, GAME, 0x1000), read(&t, PAGE, 0x100)), before);
        let (_, list) = t.call("GET", "/api/scripts", None).await;
        assert_eq!(
            (&list[0]["enabled"], &list[0]["error"]),
            (&json!(false), &v["error"])
        );
        // No page was taken: the only spare one is there for the next script.
        put(&t, "cave", CAVE.into()).await;
        let (s, v) = post(&t, "/api/scripts/cave/enable").await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    }

    #[tokio::test]
    async fn refused_while_tracing_or_paused_and_symbols_clash() {
        let t = game(None);
        t.attach().await;
        put(&t, "cave", CAVE.into()).await;
        let body = json!({"address": "0x40300", "kind": "write", "seconds": 10});
        let (s, _) = t.call("POST", "/api/trace", Some(body)).await;
        assert_eq!(s, StatusCode::ACCEPTED);
        let (s, v) = post(&t, "/api/scripts/cave/enable").await;
        assert_eq!((s, &v["code"]), (StatusCode::CONFLICT, &json!("busy")));
        post(&t, "/api/stop").await;
        t.wait_idle().await;

        t.call("POST", "/api/pause", Some(json!({"paused": true})))
            .await;
        let (s, v) = post(&t, "/api/scripts/cave/enable").await;
        assert_eq!((s, &v["code"]), (StatusCode::CONFLICT, &json!("conflict")));
        t.call("POST", "/api/pause", Some(json!({"paused": false})))
            .await;
        let (s, _) = post(&t, "/api/scripts/cave/enable").await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        t.call("POST", "/api/pause", Some(json!({"paused": true})))
            .await;
        let (s, v) = post(&t, "/api/scripts/cave/disable").await;
        assert_eq!((s, &v["code"]), (StatusCode::CONFLICT, &json!("conflict")));
        assert_eq!(read(&t, GAME + 0x200, 1), [0xe9], "still enabled");
        t.call("POST", "/api/pause", Some(json!({"paused": false})))
            .await;
        post(&t, "/api/scripts/cave/disable").await;

        // A symbol may not be a variable's name, case ignored.
        t.call("PUT", "/api/vars/HOOK", Some(json!({"base": "0x1"})))
            .await;
        let (s, v) = post(&t, "/api/scripts/cave/enable").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(v["error"].as_str().unwrap().contains("variable"), "{v}");
        assert_eq!(read(&t, GAME + 0x200, 6), CODE);
    }

    #[tokio::test]
    async fn limits() {
        let t = game(None);
        t.attach().await;
        let allocs: String = (0..9).map(|i| format!("alloc(a{i}, 16)\n")).collect();
        put(
            &t,
            "many",
            format!("[ENABLE]\n{allocs}Game.exe+300:\nnop 1\n"),
        )
        .await;
        let (s, v) = post(&t, "/api/scripts/many/enable").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(v["error"].as_str().unwrap().contains("at most 8"), "{v}");
        for i in 0..17 {
            put(
                &t,
                &format!("s{i}"),
                format!("[ENABLE]\nGame.exe+{:x}:\ndb 01\n", 0x300 + i),
            )
            .await;
            let (s, v) = post(&t, &format!("/api/scripts/s{i}/enable")).await;
            if i < 16 {
                assert_eq!(s, StatusCode::NO_CONTENT, "{i}: {v}");
            } else {
                assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
                assert!(v["error"].as_str().unwrap().contains("16"), "{v}");
            }
        }
        // Another script may not write over one that is enabled.
        post(&t, "/api/scripts/s15/disable").await;
        put(&t, "over", "[ENABLE]\nGame.exe+300:\ndb 02\n".into()).await;
        let (s, v) = post(&t, "/api/scripts/over/enable").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(v["error"].as_str().unwrap().contains("overlaps"), "{v}");
    }

    /// The game with `pages` spare pages for `alloc_near`.
    fn game_pages(pages: u64) -> T {
        let mut image = pe_image(0x1000, &[]);
        image[0x200..0x206].copy_from_slice(&CODE);
        let mut mem = FakeMemory::new().with_file(GAME, image, "/games/Game.exe");
        for i in 0..pages {
            mem = mem.with_spare_page(PAGE + i * 0x1000);
        }
        setup_with(mem)
    }

    async fn attach_and_enable_cave(t: &T) {
        t.attach().await;
        put(t, "cave", CAVE.into()).await;
        let (s, v) = post(t, "/api/scripts/cave/enable").await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        assert_eq!(read(t, GAME + 0x200, 1), [0xe9]);
    }

    #[tokio::test]
    async fn letting_the_game_go_restores_the_originals() {
        let t = game_pages(3);
        let before = read(&t, GAME, 0x1000);
        attach_and_enable_cave(&t).await;
        post(&t, "/api/detach").await;
        assert_eq!(read(&t, GAME, 0x1000), before, "detach");

        attach_and_enable_cave(&t).await;
        t.attach().await;
        assert_eq!(read(&t, GAME, 0x1000), before, "attaching again");

        // dowserd stopping (SIGTERM), also while the game is paused.
        attach_and_enable_cave(&t).await;
        t.call("POST", "/api/pause", Some(json!({"paused": true})))
            .await;
        let e = t.engine.clone();
        tokio::task::spawn_blocking(move || e.shutdown())
            .await
            .unwrap();
        assert_eq!(read(&t, GAME, 0x1000), before, "shutdown");
        assert!(!t.mem.is_paused());
    }

    #[tokio::test]
    async fn a_failed_restore_does_not_stop_the_rest() {
        let t = game(None);
        t.attach().await;
        let before = read(&t, GAME, 0x1000);
        put(&t, "a", "[ENABLE]\nGame.exe+210:\ndb 01 02\n".into()).await;
        put(&t, "b", "[ENABLE]\nGame.exe+220:\ndb 03 04\n".into()).await;
        post(&t, "/api/scripts/a/enable").await;
        post(&t, "/api/scripts/b/enable").await;
        assert_eq!(read(&t, GAME + 0x220, 2), [3, 4]);
        // The game wrote over a's bytes since: not a's to put back (logged).
        t.mem.write_at(GAME + 0x210, &[7, 7]).unwrap();
        post(&t, "/api/detach").await;
        assert_eq!(read(&t, GAME + 0x210, 2), [7, 7]);
        assert_eq!(read(&t, GAME + 0x220, 2), before[0x220..0x222]);
    }

    #[tokio::test]
    async fn a_write_the_game_changed_is_left_and_the_rest_restored() {
        let t = game(None);
        t.attach().await;
        let before = read(&t, GAME, 0x1000);
        let text = "[ENABLE]\nGame.exe+210:\ndb 01 02\nGame.exe+220:\ndb 03 04\n";
        put(&t, "a", text.into()).await;
        post(&t, "/api/scripts/a/enable").await;
        t.mem.write_at(GAME + 0x210, &[7, 7]).unwrap();
        let (s, v) = post(&t, "/api/scripts/a/disable").await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        assert_eq!(read(&t, GAME + 0x210, 2), [7, 7]);
        assert_eq!(read(&t, GAME + 0x220, 2), before[0x220..0x222]);
        let (_, list) = t.call("GET", "/api/scripts", None).await;
        assert_eq!(list[0]["enabled"], false);
        let e = list[0]["error"].as_str().unwrap();
        assert!(e.contains("0x40210") && e.contains("left as it is"), "{e}");

        // Released in one go: the same rule.
        post(&t, "/api/scripts/a/enable").await;
        t.mem.write_at(GAME + 0x220, &[9, 9]).unwrap();
        post(&t, "/api/detach").await;
        assert_eq!(read(&t, GAME + 0x210, 2), [7, 7]);
        assert_eq!(read(&t, GAME + 0x220, 2), [9, 9]);
    }

    /// Pages come from `alloc_near` (under Proton an `mmap` run from a Linux library's
    /// `syscall`); `enable_writes_the_plan_and_disable_runs_its_section` checks the cave
    /// lands on the page it hands out.
    #[tokio::test]
    async fn no_page_near_refuses_enable() {
        let t = game_pages(0);
        t.attach().await;
        put(&t, "cave", CAVE.into()).await;
        let (s, v) = post(&t, "/api/scripts/cave/enable").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let e = v["error"].as_str().unwrap();
        assert!(e.contains("allocating memory in the game"), "{e}");
        assert_eq!(read(&t, GAME + 0x200, 6), CODE);
    }

    #[tokio::test]
    async fn a_32_bit_game_is_refused() {
        let mut image = pe_image(0x1000, &[]);
        image[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        image[0x80..0x84].copy_from_slice(b"PE\0\0");
        image[0x84..0x86].copy_from_slice(&0x14cu16.to_le_bytes());
        image[0x200..0x206].copy_from_slice(&CODE);
        let t = setup_with(
            FakeMemory::new()
                .with_file(GAME, image, "/games/Game.exe")
                .with_spare_page(PAGE),
        );
        t.attach().await;
        put(&t, "cave", CAVE.into()).await;
        for op in ["check", "enable"] {
            let (s, v) = post(&t, &format!("/api/scripts/cave/{op}")).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{op}");
            assert_eq!(
                v["error"], "32-bit games are not supported by scripts yet",
                "{op}"
            );
        }
        let (s, v) = t
            .call("GET", "/api/scripts/template?address=0x40200", None)
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert_eq!(v["error"], "32-bit games are not supported by scripts yet");
        assert_eq!(read(&t, GAME + 0x200, 6), CODE);
    }

    /// A game with the two short instructions at +0x200, `mov rax,[rip+0x100]` at
    /// +0x300 and a jump to itself at +0x400.
    fn template_game() -> T {
        let mut image = pe_image(0x1000, &[]);
        image[0x200..0x206].copy_from_slice(&CODE);
        image[0x300..0x308].copy_from_slice(&[0x48, 0x8b, 0x05, 0, 1, 0, 0, 0xc3]);
        image[0x400..0x406].copy_from_slice(&[0xeb, 0xfe, 0x90, 0x90, 0x90, 0x90]);
        setup_with(
            FakeMemory::new()
                .with_file(GAME, image, "/games/Game.exe")
                .with_spare_page(PAGE),
        )
    }

    async fn template(t: &T, address: &str) -> (StatusCode, Value) {
        t.call(
            "GET",
            &format!("/api/scripts/template?address={address}"),
            None,
        )
        .await
    }

    #[tokio::test]
    async fn a_template_checks_unchanged() {
        let t = template_game();
        let (s, _) = template(&t, "0x40200").await;
        assert_eq!(s, StatusCode::CONFLICT, "not attached");
        t.attach().await;
        for (address, at, stolen) in [
            ("Game.exe%2B0x200", "0x40200", "89 68 44 89 d8"),
            ("0x40300", "0x40300", "48 8b 05 00 01 00 00"),
        ] {
            let (s, v) = template(&t, address).await;
            assert_eq!(s, StatusCode::OK, "{v}");
            let name = v["name"].as_str().unwrap().to_string();
            let text = v["script"].as_str().unwrap().to_string();
            let (s, _) = put(&t, &name, text.clone()).await;
            assert_eq!(s, StatusCode::NO_CONTENT, "{name}");
            let (s, v) = post(&t, &format!("/api/scripts/{name}/check")).await;
            assert_eq!(s, StatusCode::OK, "{text}\n{v}");
            let hook = v["writes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|w| w["address"] == at)
                .unwrap_or_else(|| panic!("{v}"));
            assert_eq!(hook["original"], stolen);
            let new = hook["new"].as_str().unwrap();
            assert!(new.starts_with("e9 "), "{new}");
            assert_eq!(hook["after"][0]["len"], 5, "a 5-byte jmp: {v}");
            assert_eq!(new.len(), stolen.len(), "NOPs fill the rest");
        }
        let (_, list) = t.call("GET", "/api/scripts", None).await;
        assert_eq!(list[0]["name"], "Game_exe_200");
        assert_eq!(list[1]["name"], "Game_exe_300");
        // The RIP-relative load is written against the module, so it moves with it.
        let (_, v) = template(&t, "0x40300").await;
        assert_eq!(v["name"], "Game_exe_300_2", "a free name");
        assert!(
            v["script"]
                .as_str()
                .unwrap()
                .contains("mov rax, [Game.exe+0x407]"),
            "{v}"
        );
    }

    #[tokio::test]
    async fn a_template_enables_and_disables() {
        let t = template_game();
        t.attach().await;
        let (_, v) = template(&t, "0x40200").await;
        put(&t, "cave", v["script"].as_str().unwrap().into()).await;
        let (s, v) = post(&t, "/api/scripts/cave/enable").await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        let hook = read(&t, GAME + 0x200, 5);
        assert_eq!(hook[0], 0xe9);
        let rel = i32::from_le_bytes(hook[1..5].try_into().unwrap());
        assert_eq!((GAME + 0x205) as i64 + rel as i64, PAGE as i64);
        // The cave runs the original code, then jumps back.
        let cave = read(&t, PAGE, 10);
        assert_eq!(cave[..5], CODE[..5]);
        assert_eq!(cave[5], 0xe9);
        let rel = i32::from_le_bytes(cave[6..10].try_into().unwrap());
        assert_eq!((PAGE + 10) as i64 + rel as i64, (GAME + 0x205) as i64);
        // No template over code a script patched.
        let (s, v) = template(&t, "0x40200").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(
            v["error"].as_str().unwrap().contains("already patched"),
            "{v}"
        );
        let (s, v) = post(&t, "/api/scripts/cave/disable").await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        assert_eq!(read(&t, GAME + 0x200, 6), CODE);
        let (_, list) = t.call("GET", "/api/scripts", None).await;
        assert_eq!(list[0]["error"], Value::Null);
    }

    #[tokio::test]
    async fn a_template_is_refused_where_a_catcher_could_not_hook() {
        let t = template_game();
        t.attach().await;
        let (s, v) = template(&t, "0x40400").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert_eq!(
            v["error"],
            "the instruction at 0x40400 branches into the bytes the hook replaces"
        );
        let (s, v) = template(&t, "Nope.dll%2B0x10").await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    }
}
