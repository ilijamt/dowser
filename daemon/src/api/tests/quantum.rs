//! Photon Quantum components and collections.

use super::*;

#[tokio::test]
async fn quantum_component_copies() {
    let g = crate::il2cpp::fake_quantum::game();
    let (copy, mine) = (g.copy.clone(), g.hittable.clone());
    let data = |v: &[(u64, u64)], e: u64| v.iter().find(|h| h.0 == e).unwrap().1;
    let t = setup_with(g.mem);
    t.attach().await;
    // FP is a struct here (no asset engine to read it as a number): its raw value.
    let p = "Runner::Frame.Hittable[PlayerInfo].currentHealth.RawValue";
    let (s, v) = t
        .call(
            "GET",
            &format!("/api/unity/copies?path={}", urlencode(p)),
            None,
        )
        .await;
    assert_eq!((s, v["count"].as_u64()), (StatusCode::OK, Some(2)), "{v}");
    let (s, v) = t
        .call(
            "POST",
            "/api/unity/browse",
            Some(json!({"path": p, "value": "4915200", "copies": true})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["changed"], 2, "the frame and its copy: {v}");
    let raw = async |a: u64| {
        let (_, v) = t
            .call("GET", &format!("/api/memory?address={a:#x}&length=8"), None)
            .await;
        let h = v["data"].as_str().unwrap().to_string();
        i64::from_str_radix(
            &h.as_bytes()
                .chunks(2)
                .rev()
                .map(|c| std::str::from_utf8(c).unwrap())
                .collect::<String>(),
            16,
        )
        .unwrap()
    };
    assert_eq!(raw(data(&mine, 4) + 0x50).await, 75 << 16);
    assert_eq!(raw(data(&copy, 4) + 0x50).await, 75 << 16);
    assert_eq!(
        raw(data(&copy, 7) + 0x50).await,
        70 << 16,
        "other entities untouched"
    );
    // Without copies only the frame the path names.
    t.call(
        "POST",
        "/api/unity/browse",
        Some(json!({"path": p, "value": "3276800", "copies": false})),
    )
    .await;
    assert_eq!(raw(data(&copy, 4) + 0x50).await, 75 << 16);
    assert_eq!(raw(data(&mine, 4) + 0x50).await, 50 << 16);
}

#[tokio::test]
async fn quantum_collections_browse_and_copies() {
    let g = crate::il2cpp::fake_quantum::game();
    let (wu, items) = (g.weapon_user, g.items);
    let t = setup_with(g.mem);
    t.attach().await;
    let w = "Runner::Frame.WeaponUser[PlayerInfo]";
    let browse = async |p: &str| {
        let (s, v) = t
            .call(
                "GET",
                &format!("/api/unity/browse?path={}", urlencode(p)),
                None,
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{p}: {v}");
        v
    };
    let v = browse(w).await;
    let member = |n: &str| {
        v["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == n)
            .cloned()
            .unwrap()
    };
    assert_eq!(member("weapons")["points"], "4 elements", "{v}");
    assert_eq!(member("items")["points"], "3 items");
    assert_eq!(member("empty")["open"], false);
    assert_eq!(member("_weapons_")["points"], "16 elements");
    // Named by what it holds, not the compiler's `<_weapons_>e__FixedBuffer`.
    assert_eq!(member("_weapons_")["type"], "byte[16]");
    let v = browse(&format!("{w}.items")).await;
    assert_eq!(
        (
            v["kind"].as_str(),
            v["length"].as_u64(),
            v["capacity"].as_u64()
        ),
        (Some("list"), Some(3), Some(4))
    );
    let values: Vec<(&str, &str)> = v["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (f["name"].as_str().unwrap(), f["value"].as_str().unwrap()))
        .collect();
    assert_eq!(values, [("[0]", "11"), ("[1]", "22"), ("[2]", "33")]);
    let v = browse(&format!("{w}.weapons")).await;
    assert_eq!(v["fields"][3]["value"], "4", "{v}");
    assert_eq!(v["kind"], "array", "a fixed buffer has a fixed length");

    // Every copy: the same element in the other frame, through its own heap.
    let read32 = async |a: u64| {
        let (_, v) = t
            .call("GET", &format!("/api/memory?address={a:#x}&length=4"), None)
            .await;
        let h = v["data"].as_str().unwrap().to_string();
        let b: Vec<u8> = (0..4)
            .map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap())
            .collect();
        u32::from_le_bytes(b.try_into().unwrap())
    };
    for (p, at) in [
        ("items[1]", items.map(|a| a + 4)),
        ("weapons[2]", wu.map(|a| a + 8)),
    ] {
        let path = format!("{w}.{p}");
        let (s, v) = t
            .call(
                "GET",
                &format!("/api/unity/copies?path={}", urlencode(&path)),
                None,
            )
            .await;
        assert_eq!(
            (s, v["count"].as_u64()),
            (StatusCode::OK, Some(2)),
            "{p}: {v}"
        );
        let (s, v) = t
            .call(
                "POST",
                "/api/unity/browse",
                Some(json!({"path": path, "value": "99", "copies": true})),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{p}: {v}");
        assert_eq!(v["changed"], 2, "{p}: {v}");
        assert_eq!(read32(at[0]).await, 99, "{p}");
        assert_eq!(read32(at[1]).await, 99, "{p} in the copy");
    }
    assert_eq!(read32(items[1]).await, 11, "other elements untouched");
    let (s, _) = t
        .call(
            "GET",
            &format!(
                "/api/unity/browse?path={}",
                urlencode(&format!("{w}.items[3]"))
            ),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn quantum_list_edits() {
    let g = crate::il2cpp::fake_quantum::game();
    let items = g.items;
    let t = setup_with(g.mem);
    t.attach().await;
    let w = "Runner::Frame.WeaponUser[PlayerInfo]";
    let path = format!("{w}.items");
    let read32 = async |a: u64| {
        let (_, v) = t
            .call("GET", &format!("/api/memory?address={a:#x}&length=4"), None)
            .await;
        let h = v["data"].as_str().unwrap().to_string();
        let b: Vec<u8> = (0..4)
            .map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap())
            .collect();
        u32::from_le_bytes(b.try_into().unwrap())
    };
    // The `QListInternal`'s `_count` sits 0x30 before its elements in the fake heap.
    let list = async |at: u64| {
        let n = read32(at - 0x30).await;
        let mut out = Vec::new();
        for i in 0..4 {
            out.push(read32(at + 4 * i).await);
        }
        (n, out)
    };
    let edit = async |action: &str, index: u64, to: u64, copies: bool| {
        t.call(
            "POST",
            "/api/unity/list",
            Some(
                json!({"path": path, "action": action, "index": index, "to": to, "copies": copies}),
            ),
        )
        .await
    };
    let (s, v) = t
        .call(
            "GET",
            &format!("/api/unity/copies?path={}", urlencode(&path)),
            None,
        )
        .await;
    assert_eq!((s, v["count"].as_u64()), (StatusCode::OK, Some(2)), "{v}");

    // Duplicate [0] at the end, in both frames' heaps.
    let (s, v) = edit("add", 0, 0, true).await;
    assert_eq!((s, v["changed"].as_u64()), (StatusCode::OK, Some(2)), "{v}");
    for at in items {
        assert_eq!(list(at).await, (4, vec![11, 22, 33, 11]));
    }
    // Full: the game would have to grow it.
    let (s, v) = edit("add", 1, 0, true).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("full"), "{v}");
    let (s, v) = edit("move", 1, 3, true).await;
    assert_eq!((s, v["changed"].as_u64()), (StatusCode::OK, Some(2)), "{v}");
    assert_eq!(list(items[1]).await, (4, vec![11, 33, 11, 22]));
    // Remove: later elements move up, the freed place is cleared.
    let (s, v) = edit("remove", 0, 0, true).await;
    assert_eq!((s, v["changed"].as_u64()), (StatusCode::OK, Some(2)), "{v}");
    for at in items {
        assert_eq!(list(at).await, (3, vec![33, 11, 22, 0]));
    }
    let (s, _) = edit("remove", 3, 0, false).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "past the count");

    // Without copies only the frame the path names; then the copy no longer matches.
    edit("remove", 0, 0, false).await;
    assert_eq!(list(items[0]).await, (2, vec![11, 22, 0, 0]));
    assert_eq!(list(items[1]).await, (3, vec![33, 11, 22, 0]));
    let (s, v) = edit("add", 1, 0, true).await;
    assert_eq!((s, v["changed"].as_u64()), (StatusCode::OK, Some(1)), "{v}");
    assert_eq!(list(items[0]).await, (3, vec![11, 22, 22, 0]));
    assert_eq!(list(items[1]).await, (3, vec![33, 11, 22, 0]));

    // A fixed array and a null `Ptr` are not lists to edit.
    for p in ["weapons", "empty"] {
        let (s, v) = t
            .call(
                "POST",
                "/api/unity/list",
                Some(json!({"path": format!("{w}.{p}"), "action": "add", "index": 0})),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{p}: {v}");
    }
}

#[tokio::test]
async fn set_by_a_reference_key() {
    let t = setup_with(crate::il2cpp::fake_quantum::game().mem);
    t.attach().await;
    let p = "ComponentTypeId::_reverseStringLookup";
    let read = async || {
        let (s, v) = t
            .call(
                "GET",
                &format!("/api/unity/dict?path={}", urlencode(p)),
                None,
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["items"][0].clone()
    };
    let e = read().await;
    // A string key has no parts: the editor names it by its bytes in hex.
    assert_eq!(e["key"].as_array().unwrap().len(), 1, "{e}");
    let (s, v) = t
        .call(
            "POST",
            "/api/unity/dict",
            Some(json!({"path": p, "action": "set", "key": e["key"], "value": ["7"]})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["previous"], json!(["1"]), "{v}");
    assert_eq!(read().await["value"], json!(["7"]));
    let (s, _) = t
        .call(
            "POST",
            "/api/unity/dict",
            Some(json!({"path": p, "action": "set", "key": ["00 01"], "value": ["7"]})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "a key of the wrong size");
}
