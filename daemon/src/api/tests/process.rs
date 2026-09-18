//! The attached process: detach, modules, kill, pause.

use super::*;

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
    assert_eq!(st["tabs"][0]["count"], 0);
    let (_, list) = t.call("GET", "/api/watch", None).await;
    assert_eq!(list, json!([]));
    t.mem.write_at(BASE + 0x40, &1i32.to_le_bytes()).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(t.read_i32(BASE + 0x40), 1);
}

#[tokio::test]
async fn modules_need_a_process() {
    let t = setup();
    let (s, _) = t.call("GET", "/api/modules", None).await;
    assert_eq!(s, StatusCode::CONFLICT);
    t.attach().await;
    let (s, v) = t.call("GET", "/api/modules", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v, json!([])); // fake regions are anonymous
}

#[tokio::test]
async fn kill_ends_the_process() {
    let t = setup();
    let (s, _) = t.call("POST", "/api/kill", None).await;
    assert_eq!(s, StatusCode::CONFLICT, "needs a process");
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
    assert_eq!(s, StatusCode::CONFLICT, "needs a process");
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
