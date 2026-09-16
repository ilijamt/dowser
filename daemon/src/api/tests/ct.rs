//! Cheat Engine tables: import, export, kept scripts.

use std::net::SocketAddr;

use axum::extract::ConnectInfo;

use super::*;

const SAMPLE: &str = include_str!("../../ct/sample.CT");

/// A request with a raw body: (status, JSON or Null).
async fn raw(t: &T, method: &str, path: &str, body: Vec<u8>) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {PASS}"))
        .body(HttpBody::from(body))
        .unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([10, 0, 0, 2], 50000))));
    let res = t.router.clone().oneshot(req).await.unwrap();
    let s = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
        .await
        .unwrap();
    (s, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn imports_and_exports_cheat_engine_tables() {
    let dir = TempDir::new("ct");
    let t = setup_data(
        FakeMemory::new().with_region(BASE, vec![0u8; 0x1000]),
        Some(dir.to_path_buf()),
    );
    let (s, _) = raw(&t, "POST", "/api/ct/import", SAMPLE.into()).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "attach first");
    t.attach().await;

    // An entry from a variable, frozen.
    let (s, v) = t
        .call("PUT", "/api/vars/hub", Some(json!({"base": "0x10000"})))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let (_, v) = t
        .call(
            "POST",
            "/api/watch",
            Some(json!({"base": "$hub+0x40", "type": "int32", "label": "hub value"})),
        )
        .await;
    let id = v["id"].as_u64().unwrap();
    t.call(
        "PATCH",
        &format!("/api/watch/{id}"),
        Some(json!({"frozen": true})),
    )
    .await;

    let (s, r) = raw(&t, "POST", "/api/ct/import?mode=append", SAMPLE.into()).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["imported"], 11);
    assert_eq!(r["scripts"], 1);
    assert_eq!(r["skipped"].as_array().unwrap().len(), 3);
    assert_eq!(r["unresolved"], json!(["Ammo"]));
    assert!(r["notes"][0].as_str().unwrap().contains("Lua"));

    let (_, list) = t.call("GET", "/api/watch", None).await;
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 12);
    let hp = list.iter().find(|w| w["label"] == "Health").unwrap();
    assert_eq!(hp["base"], "UnityPlayer.dll+0x1a2b3c");
    assert_eq!(hp["offsets"], json!(["0x30", "0x20", "0x10"]));
    assert_eq!(
        (&hp["type"], &hp["group"]),
        (&json!("float32"), &json!("Player / Stats"))
    );
    assert!(
        list.iter()
            .all(|w| w["label"] == "hub value" || w["frozen"] == false)
    );

    let (_, scripts) = t.call("GET", "/api/ct/scripts", None).await;
    assert_eq!(scripts[0]["name"], "Infinite health");

    // Export: the variable's entry at its address now, the freeze and variable reported.
    let (s, x) = t.call("GET", "/api/ct/export", None).await;
    assert_eq!(s, StatusCode::OK, "{x}");
    assert_eq!(x["name"], "Game.exe.CT");
    assert_eq!(x["report"]["exported"], 12);
    assert_eq!(x["report"]["scripts"], 1);
    let notes = x["report"]["notes"].to_string();
    assert!(notes.contains("1 freeze was not exported"), "{notes}");
    assert!(notes.contains("1 variable was not exported"), "{notes}");
    let content = x["content"].as_str().unwrap().to_string();
    assert!(!content.contains("<Active>"));

    // Saved lists keep the scripts.
    t.call("POST", "/api/files/watch", Some(json!({"name": "ct"})))
        .await;
    let (s, _) = t.call("DELETE", "/api/ct/scripts", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    t.call("POST", "/api/files/watch/load", Some(json!({"name": "ct"})))
        .await;
    let (_, scripts) = t.call("GET", "/api/ct/scripts", None).await;
    assert_eq!(scripts.as_array().unwrap().len(), 1);

    // The export imported again replaces the list and the scripts.
    let (s, r) = raw(&t, "POST", "/api/ct/import", content.into_bytes()).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!((&r["imported"], &r["scripts"]), (&json!(12), &json!(1)));
    let (_, list) = t.call("GET", "/api/watch", None).await;
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 12);
    let hub = list
        .iter()
        .find(|w| w["label"] == "hub value (at export: $hub+0x40)")
        .unwrap();
    assert_eq!(hub["base"], "0x10040");
    let hp = list.iter().find(|w| w["label"] == "Health").unwrap();
    assert_eq!(hp["offsets"], json!(["0x30", "0x20", "0x10"]));
    let (_, scripts) = t.call("GET", "/api/ct/scripts", None).await;
    assert_eq!(scripts.as_array().unwrap().len(), 1);

    // Entities, a DTD and an oversize body are refused, and the list stays.
    let xxe = r#"<?xml version="1.0"?><!DOCTYPE CheatTable [<!ENTITY x SYSTEM "file:///etc/passwd">]><CheatTable><CheatEntries><CheatEntry><Description>&x;</Description><Address>10</Address></CheatEntry></CheatEntries></CheatTable>"#;
    let (s, v) = raw(&t, "POST", "/api/ct/import", xxe.into()).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, _) = raw(
        &t,
        "POST",
        "/api/ct/import",
        vec![b' '; crate::ct::MAX_SIZE + 1],
    )
    .await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
    let (_, list) = t.call("GET", "/api/watch", None).await;
    assert_eq!(list.as_array().unwrap().len(), 12);
}
