//! Value scans: lifecycle, conflicts, undo, saved scans, search tabs.

use super::*;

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
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(v["error"].as_str().unwrap().contains("attach"));
    assert_eq!(v["code"], "not_attached");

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
    assert_eq!(st["tabs"][0]["count"], 1);
    assert_eq!(st["tabs"][0]["scans"], 1);
    assert_eq!(st["tabs"][0]["type"], "int32");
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
    assert_eq!(st["tabs"][0]["count"], 1);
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
    assert_eq!(st["tabs"][0]["type"], Value::Null);
    let st = t
        .scan(json!({"type": "float32", "op": "eq", "value": "87.5"}))
        .await;
    assert_eq!(st["tabs"][0]["count"], 1);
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
        let (s, v) = t.call(m, p, b).await;
        assert_eq!(s, StatusCode::CONFLICT, "{m} {p}");
        assert_eq!(v["code"], "busy", "{m} {p}");
    }
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["job"]["kind"], "scan");
    let (s, _) = t.call("POST", "/api/stop", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    t.mem.set_read_delay(Duration::ZERO);
    let st = t.wait_idle().await;
    assert_eq!(st["tabs"][0]["error"], "stopped");
    assert_eq!(st["tabs"][0]["type"], Value::Null);
    let st = t.scan(json!({"type": "int32", "op": "any"})).await;
    assert_eq!(st["tabs"][0]["error"], Value::Null);
    assert_eq!(st["tabs"][0]["count"], (1 << 16) / 4);
}

#[tokio::test]
async fn undo_restores_the_previous_results() {
    let t = setup();
    t.attach().await;
    let (s, _) = t.call("POST", "/api/undo", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    let st = t.scan(json!({"type": "int32", "op": "any"})).await;
    assert_eq!(st["tabs"][0]["canUndo"], false); // a first scan is undone with Reset
    let all = st["tabs"][0]["count"].clone();

    t.mem.write_at(BASE + 0x40, &5i32.to_le_bytes()).unwrap();
    let st = t.scan(json!({"type": "int32", "op": "changed"})).await;
    assert_eq!(st["tabs"][0]["count"], 1);
    assert_eq!(st["tabs"][0]["scans"], 2);
    assert_eq!(st["tabs"][0]["canUndo"], true);

    let (s, _) = t.call("POST", "/api/undo", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["tabs"][0]["count"], all);
    assert_eq!(st["tabs"][0]["scans"], 1);
    assert_eq!(st["tabs"][0]["canUndo"], false);
    // Previous values are the snapshot's, so the same search finds the change again.
    let (_, page) = t.call("GET", "/api/results?offset=16&limit=1", None).await;
    assert_eq!(page["offset"], 16);
    assert_eq!(page["items"][0]["address"], format!("0x{:x}", BASE + 0x40));
    assert_eq!(page["items"][0]["previous"], "123456");
    let (s, _) = t.call("POST", "/api/undo", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let st = t.scan(json!({"type": "int32", "op": "changed"})).await;
    assert_eq!(st["tabs"][0]["count"], 1);

    // Reset drops the copy.
    t.call("POST", "/api/reset", None).await;
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["tabs"][0]["canUndo"], false);
}

#[tokio::test]
async fn compare_to_first_scan_over_the_api() {
    let t = setup();
    t.attach().await;
    let st = t
        .scan(json!({"type": "int32", "op": "eq", "value": "123456"}))
        .await;
    assert_eq!(st["tabs"][0]["canCompareFirst"], true);
    t.mem.write_at(BASE + 0x40, &7i32.to_le_bytes()).unwrap();
    t.scan(json!({"type": "int32", "op": "changed"})).await;
    t.mem
        .write_at(BASE + 0x40, &123456i32.to_le_bytes())
        .unwrap();
    let st = t
        .scan(json!({"type": "int32", "op": "unchanged", "compareFirst": true}))
        .await;
    assert_eq!(st["tabs"][0]["count"], 1);
    assert_eq!(st["tabs"][0]["error"], Value::Null);
    t.call("POST", "/api/reset", None).await;
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["tabs"][0]["canCompareFirst"], false);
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
    assert_eq!(st["tabs"][0]["count"], 1);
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
    assert_eq!(st["tabs"][0]["count"], 1);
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
    assert_eq!(st["tabs"][0]["type"], "all");
    assert!(st["tabs"][0]["count"].as_u64().unwrap() >= 2); // int32 and int64 views at least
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
    assert_eq!(st["tabs"][0]["saved"], json!(["start"]));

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
    assert!(st["tabs"][0]["count"].as_u64().unwrap() >= 1);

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
    assert_eq!(st["tabs"][0]["saved"], json!([]));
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
    // Status lists every tab in full.
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["tabs"].as_array().unwrap().len(), 2);
    assert_eq!(
        (st["tabs"][1]["id"].as_u64(), st["tabs"][1]["type"].as_str()),
        (Some(tab2), Some("float32"))
    );
    assert_eq!(st["tabs"][0]["type"], "int32");
    assert_eq!(st["tabs"][1]["scans"], 1);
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
    assert_eq!(
        (&st["job"]["kind"], &st["job"]["tab"]),
        (&json!("scan"), &json!(1))
    );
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
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["tabs"][0]["type"], "int32");
    assert_eq!(st["tabs"][1]["type"], Value::Null);
    let (s, _) = t.call("DELETE", &format!("/api/tabs/{tab2}"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = t.call("DELETE", "/api/tabs/1", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, v) = t.call("GET", "/api/results?tab=9", None).await;
    assert_eq!(
        (s, &v["code"]),
        (StatusCode::NOT_FOUND, &json!("not_found"))
    );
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
