//! Saved address lists, pointer lists and results files.

use super::*;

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
        // Pointer paths never start at a variable or a named path.
        (
            "/api/files/pointers/bad/content",
            "$hub 0x10",
            StatusCode::BAD_REQUEST,
        ),
        (
            "/api/files/pointers/bad/content",
            "Player::hp 0x10",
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
    assert_eq!(st["tabs"][0]["count"], 2);
    let (s, v) = t
        .call(
            "POST",
            "/api/files/scans?tab=1",
            Some(json!({"name": "hp"})),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    t.wait_idle().await;
    let (_, files) = t.call("GET", "/api/files/scans", None).await;
    assert_eq!(files[0]["name"], "hp");
    // The tab still has its results after saving.
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(
        (st["tabs"][0]["count"].clone(), st["job"].clone()),
        (json!(2), Value::Null)
    );
    assert_eq!(
        (
            &st["tabs"][0]["file"]["op"],
            &st["tabs"][0]["file"]["name"],
            &st["tabs"][0]["file"]["error"]
        ),
        (&json!("save"), &json!("hp"), &Value::Null)
    );
    // A missing file is refused before a job starts.
    let (s, _) = t
        .call(
            "POST",
            "/api/files/scans/load?tab=1",
            Some(json!({"name": "none"})),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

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
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    t.wait_idle().await;
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(
        (
            st["tabs"][1]["count"].clone(),
            st["tabs"][1]["type"].clone()
        ),
        (json!(2), json!("int32"))
    );
    assert_eq!(
        (
            &st["tabs"][1]["file"]["op"],
            &st["tabs"][1]["file"]["kept"],
            &st["tabs"][1]["file"]["dropped"]
        ),
        (&json!("load"), &json!(2), &json!(0))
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
        t.call("GET", "/api/status", None).await
    };
    assert_eq!(st["tabs"][1]["count"], 1);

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
