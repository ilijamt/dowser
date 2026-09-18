//! The address list: locations and variables.

use super::*;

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
    assert_eq!(st["tabs"][0]["count"], 1);
    let (_, page) = t.call("GET", "/api/results", None).await;
    assert_eq!(page["items"][0]["static"], "Game.exe+0x100");
    t.call("POST", "/api/reset", None).await;
    t.scan(json!({"type": "int32", "op": "eq", "value": "60"}))
        .await;
    let (_, page) = t.call("GET", "/api/results", None).await;
    assert_eq!(page["items"][0].get("static"), None);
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
