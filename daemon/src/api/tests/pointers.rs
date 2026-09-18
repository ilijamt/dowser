//! Pointer scans, rescans, targets and pointer tabs.

use super::*;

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
    assert_eq!(s, StatusCode::CONFLICT, "needs a process");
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
    assert_eq!(st["job"]["kind"], "pointers");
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
    assert_eq!(st["job"]["phase"], "rescan");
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
        json!({"total": 1, "offset": 0, "paths": 2, "resolved": 2, "unresolved": 0,
            "items": [{"address": "0x20008", "count": 2}]})
    );

    t.mem.write_at(0x1020, &0x20800u64.to_le_bytes()).unwrap();
    let (_, v) = t.call("GET", "/api/pointers/targets?tab=1", None).await;
    assert_eq!(
        v["items"],
        json!([{"address": "0x20008", "count": 1}, {"address": "0x20808", "count": 1}])
    );
    let (_, v) = t
        .call("GET", "/api/pointers/targets?offset=1&limit=1", None)
        .await;
    assert_eq!(
        (&v["total"], &v["offset"], &v["items"]),
        (
            &json!(2),
            &json!(1),
            &json!([{"address": "0x20808", "count": 1}])
        )
    );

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
    assert_eq!((&v["total"], &v["paths"]), (&json!(0), &json!(0)));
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
        StatusCode::CONFLICT,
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
