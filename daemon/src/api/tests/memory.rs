//! Memory viewer, disassembly and the structure dissector.

use super::*;

#[tokio::test]
async fn memory_view_reads_around_holes() {
    let mut image = pe_image(0x1000, &[]);
    image[0x10] = 0xab;
    // Two regions with an unmapped page between them.
    let t = setup_with(
        FakeMemory::new()
            .with_file(0x1000, image, "/games/Game.exe")
            .with_region(0x3000, vec![0x11; 0x1000]),
    );
    let (s, _) = t.call("GET", "/api/memory?address=0x1000", None).await;
    assert_eq!(s, StatusCode::CONFLICT, "nothing attached");
    t.attach().await;

    let (s, v) = t
        .call(
            "GET",
            "/api/memory?address=Game.exe%2B0xffe&length=8196",
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["address"], "0x1ffe");
    assert_eq!(v["pointerSize"], 8);
    let data = v["data"].as_str().unwrap();
    assert_eq!(data.len(), 8196 * 2);
    assert_eq!(&data[..4], "0000");
    assert!(data[4..4 + 0x1000 * 2].chars().all(|c| c == '?'));
    assert_eq!(&data[4 + 0x1000 * 2..][..4], "1111");
    let regions = v["regions"].as_array().unwrap();
    assert_eq!(regions.len(), 2);
    assert_eq!(regions[0]["path"], "/games/Game.exe");

    let (_, v) = t
        .call("GET", "/api/memory?address=0x1010&length=1", None)
        .await;
    assert_eq!(v["data"], "ab");
    let (s, _) = t
        .call(
            "POST",
            "/api/write",
            Some(json!({"address": "0x1010", "type": "bytes", "value": "cd"})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, v) = t
        .call("GET", "/api/memory?address=0x1010&length=1", None)
        .await;
    assert_eq!(v["data"], "cd");
    // Writes take the same expressions as the viewer.
    let (s, _) = t
        .call(
            "POST",
            "/api/write",
            Some(json!({"address": "Game.exe+0x10", "type": "bytes", "value": "ef"})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, v) = t
        .call("GET", "/api/memory?address=0x1010&length=1", None)
        .await;
    assert_eq!(v["data"], "ef");
    let (s, _) = t
        .call("GET", "/api/memory?address=0x1000&length=70000", None)
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn dissects_structures() {
    let dir = TempDir::new("structs");
    // Two records on the heap, the first pointing at the second and into the image.
    let image = pe_image(0x1000, &[]);
    let mut h = vec![0u8; 0x1000];
    let rec = |h: &mut [u8], at: usize, hp: i32, next: u64| {
        h[at..at + 8].copy_from_slice(&0x10010u64.to_le_bytes());
        h[at + 8..at + 16].copy_from_slice(&next.to_le_bytes());
        h[at + 16..at + 20].copy_from_slice(&hp.to_le_bytes());
        h[at + 20..at + 24].copy_from_slice(&2.5f32.to_le_bytes());
    };
    rec(&mut h, 0x100, 90, 0x20200);
    rec(&mut h, 0x200, 40, 0);
    let t = setup_data(
        FakeMemory::new()
            .with_file(0x10000, image, "/games/Game.exe")
            .executable()
            .with_region(0x20000, h),
        Some(dir.to_path_buf()),
    );
    t.attach().await;

    let (s, v) = t
        .call("GET", "/api/memory/struct?address=0x20100&length=32", None)
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["length"], 32);
    assert_eq!(v["columns"], json!([{"address": "0x20100"}]));
    let f = &v["fields"];
    let types: Vec<&str> = f
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        types,
        ["pointer", "pointer", "int32", "float32", "int32", "int32"]
    );
    let target = &f[0]["cells"][0]["target"];
    assert_eq!(target["static"], "Game.exe+0x10");
    assert_eq!(target["kind"], "code");
    assert_eq!(f[1]["cells"][0]["target"]["kind"], "data");
    assert_eq!(f[2]["cells"][0]["text"], "90");
    assert!(
        f[3]["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["type"] == "int32" && c["text"] == "1075838976")
    );

    // Compare: the two records side by side; only hp and the next pointer differ.
    let (s, v) = t
        .call(
            "POST",
            "/api/memory/struct",
            Some(json!({"addresses": ["0x20100", "0x20200", "0x90000"], "length": 24})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // An address with nothing mapped resolves, but reads as nothing.
    assert_eq!(v["columns"][2], json!({"address": "0x90000"}));
    let differs: Vec<bool> = v["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["differs"].as_bool().unwrap())
        .collect();
    assert_eq!(differs, [false, true, true, false]);
    assert_eq!(v["fields"][2]["cells"][1]["text"], "40");
    assert_eq!(v["fields"][2]["cells"][2]["text"], Value::Null);

    // Nested: follow the next pointer at +8.
    let (_, v) = t
        .call(
            "GET",
            "/api/memory/struct?address=0x20100&offsets=0x8&length=24",
            None,
        )
        .await;
    assert_eq!(v["columns"][0]["address"], "0x20200");
    // Its next pointer is null, so +8 is guessed as two zero ints: hp is the fourth field.
    assert_eq!(v["fields"][3]["offset"], "0x10");
    assert_eq!(v["fields"][3]["cells"][0]["text"], "40");
    // The second record's next is null: nothing there.
    let (_, v) = t
        .call(
            "GET",
            "/api/memory/struct?address=0x20200&offsets=0x8",
            None,
        )
        .await;
    assert_eq!(v["columns"][0]["address"], Value::Null);

    // A structure fixes hp as uint16 and names it; the rest is still guessed.
    for bad in [
        json!({"fields": [{"offset": "0x0", "type": "int64"}, {"offset": "0x4", "type": "int32"}]}),
        json!({"fields": [{"offset": "0x0", "type": "all"}]}),
        json!({"fields": [{"offset": "0x0", "type": "utf8"}]}),
    ] {
        let (s, _) = t.call("PUT", "/api/structs/Rec", Some(bad)).await;
        assert!(s.is_client_error(), "{s}");
    }
    let def = json!({"fields": [
        {"offset": "0x10", "name": "hp", "type": "uint16"},
        {"offset": "0x8", "name": "next", "type": "pointer", "struct": "Rec"},
    ]});
    let (s, v) = t.call("PUT", "/api/structs/Rec", Some(def)).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let (_, v) = t.call("GET", "/api/structs", None).await;
    assert_eq!(v[0]["fields"][0]["name"], "next", "sorted by offset");
    let (s, v) = t
        .call(
            "GET",
            "/api/memory/struct?address=0x20100&length=24&struct=Rec",
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let f = &v["fields"];
    assert_eq!(f[1]["name"], "next");
    assert_eq!(f[1]["struct"], "Rec");
    assert_eq!(f[1]["defined"], true);
    assert_eq!(f[2]["name"], "hp");
    assert_eq!(f[2]["type"], "uint16");
    assert_eq!(f[2]["cells"][0]["text"], "90");
    assert_eq!(f[3]["offset"], "0x12");
    assert_eq!(f[3]["defined"], false);
    let (s, _) = t
        .call(
            "GET",
            "/api/memory/struct?address=0x20100&struct=Nope",
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // Saved with the address list and back; attach clears them.
    let (s, _) = t
        .call("POST", "/api/files/watch", Some(json!({"name": "s"})))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    t.attach().await;
    let (_, v) = t.call("GET", "/api/structs", None).await;
    assert_eq!(v, json!([]));
    let (s, v) = t
        .call("POST", "/api/files/watch/load", Some(json!({"name": "s"})))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (_, v) = t.call("GET", "/api/structs", None).await;
    assert_eq!(v[0]["name"], "Rec");
    assert_eq!(v[0]["fields"][1]["name"], "hp");
    // An older list without structures loads and leaves none.
    let (s, v) = t
        .call(
            "PUT",
            "/api/files/watch/old/content",
            Some(json!([{"base": "0x20110", "type": "int32", "length": 4}])),
        )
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
    let (_, v) = t.call("GET", "/api/structs", None).await;
    assert_eq!(v, json!([]));
    t.call("POST", "/api/files/watch/load", Some(json!({"name": "s"})))
        .await;
    let (s, _) = t.call("DELETE", "/api/structs/Rec", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = t.call("DELETE", "/api/structs/Rec", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn disassembles_by_module_offset() {
    let mut image = pe_image(0x1000, &[]);
    // 0x1100: nop; call 0x1200; ret
    image[0x100..0x107].copy_from_slice(&[0x90, 0xe8, 0xfa, 0x00, 0x00, 0x00, 0xc3]);
    let t = setup_with(FakeMemory::new().with_file(0x1000, image, "/games/Game.exe"));
    t.attach().await;

    let (s, v) = t
        .call(
            "GET",
            "/api/memory/disasm?address=Game.exe%2B0x101&count=2",
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        (&v["address"], &v["next"]),
        (&json!("0x1101"), &json!("0x1107"))
    );
    let call = &v["items"][0];
    assert_eq!(call["static"], "Game.exe+0x101");
    assert_eq!(call["bytes"], "e8 fa 00 00 00");
    assert_eq!(
        (&call["target"], &call["targetStatic"]),
        (&json!("0x1200"), &json!("Game.exe+0x200"))
    );
    assert_eq!(v["items"][1]["text"], "ret");

    // One row back from the call: the nop.
    let (_, v) = t
        .call(
            "GET",
            "/api/memory/disasm?address=0x1101&count=2&before=1",
            None,
        )
        .await;
    assert_eq!(v["address"], "0x1100");
    assert_eq!(v["items"][0]["text"], "nop");

    for bad in ["count=0", "count=257", "count=2&before=3"] {
        let (s, _) = t
            .call(
                "GET",
                &format!("/api/memory/disasm?address=0x1100&{bad}"),
                None,
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
    }
}
