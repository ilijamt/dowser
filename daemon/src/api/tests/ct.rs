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
    assert_eq!(s, StatusCode::CONFLICT, "attach first");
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
    assert_eq!(r["unresolved"], json!([]));
    assert_eq!(
        r["symbols"],
        json!([{"entry": "Ammo", "symbol": "playerBase", "script": "Infinite_health"}])
    );
    assert_eq!(
        r["renamed"],
        json!([{"from": "Infinite health", "to": "Infinite_health"}])
    );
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
    // The entry on the script's symbol: unresolved until the script is enabled.
    let ammo = list.iter().find(|w| w["label"] == "Ammo").unwrap();
    assert_eq!(
        (&ammo["base"], &ammo["address"]),
        (&json!("$playerBase+0x10"), &Value::Null)
    );

    let (_, scripts) = t.call("GET", "/api/ct/scripts", None).await;
    assert_eq!(scripts[0]["name"], "Infinite_health");
    let original = scripts.clone();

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
    // A script's symbol goes out as Cheat Engine writes it.
    assert!(
        content.contains("<Address>playerBase+10</Address>"),
        "{content}"
    );
    assert!(content.contains("<Description>\"Infinite_health\"</Description>"));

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
    let ammo = list.iter().find(|w| w["label"] == "Ammo").unwrap();
    assert_eq!(ammo["base"], "$playerBase+0x10");
    // The script's name and text come back byte for byte, with nothing to rename.
    let (_, scripts) = t.call("GET", "/api/ct/scripts", None).await;
    assert_eq!(scripts, original);
    assert_eq!(r["renamed"], json!([]));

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

/// A table of scripts, each `(description, text)`, and one entry on `symbol`.
fn table(scripts: &[(&str, &str)], symbol: &str) -> String {
    let mut x = String::from("<CheatTable><CheatEntries>");
    for (name, text) in scripts {
        x += &format!(
            "<CheatEntry><Description>\"{name}\"</Description>\
             <VariableType>Auto Assembler Script</VariableType>\
             <AssemblerScript>{text}</AssemblerScript></CheatEntry>"
        );
    }
    x += &format!(
        "<CheatEntry><Description>\"on {symbol}\"</Description>\
         <VariableType>4 Bytes</VariableType><Address>{symbol}+8</Address></CheatEntry>\
         </CheatEntries></CheatTable>"
    );
    x
}

#[tokio::test]
async fn imported_scripts_get_valid_unique_names() {
    let dir = TempDir::new("ct-names");
    let t = setup_data(
        FakeMemory::new().with_region(BASE, vec![0u8; 0x1000]),
        Some(dir.to_path_buf()),
    );
    t.attach().await;
    let one = table(
        &[
            ("God mode", "[ENABLE]\nregistersymbol(Hero)\n"),
            ("God_mode", "[ENABLE]\n"),
            ("God mode", "[ENABLE]\n"),
        ],
        "HERO",
    );
    let (s, r) = raw(&t, "POST", "/api/ct/import", one.clone().into()).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(
        r["renamed"],
        json!([
            {"from": "God mode", "to": "God_mode"},
            {"from": "God_mode", "to": "God_mode_2"},
            {"from": "God mode", "to": "God_mode_3"},
        ])
    );
    // The entry's symbol is spelled as the script registers it.
    assert_eq!(
        r["symbols"],
        json!([{"entry": "on HERO", "symbol": "Hero", "script": "God_mode"}])
    );
    // Appending again: unique against the list's scripts too, case ignored.
    let (_, r) = raw(&t, "POST", "/api/ct/import?mode=append", one.into()).await;
    assert_eq!(
        r["renamed"][0],
        json!({"from": "God mode", "to": "God_mode_4"})
    );
    let (_, scripts) = t.call("GET", "/api/ct/scripts", None).await;
    let names: Vec<&str> = scripts
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "God_mode",
            "God_mode_2",
            "God_mode_3",
            "God_mode_4",
            "God_mode_5",
            "God_mode_6"
        ]
    );
    // A symbol no script registers stays a name that never resolves.
    let (_, r) = raw(&t, "POST", "/api/ct/import", table(&[], "nobody").into()).await;
    assert_eq!(r["unresolved"], json!(["on nobody"]));
    assert_eq!(r["symbols"], json!([]));
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(
        (&w[0]["base"], &w[0]["address"]),
        (&json!("nobody+0x8"), &Value::Null)
    );
}

#[tokio::test]
async fn script_text_survives_export_and_import_byte_for_byte() {
    let dir = TempDir::new("ct-text");
    let t = setup_data(
        FakeMemory::new().with_region(BASE, vec![0u8; 0x1000]),
        Some(dir.to_path_buf()),
    );
    t.attach().await;
    let text = "\r\n  [ENABLE]\r\n// a <comment> & \"quotes\"\r\nnop\t \r\n[DISABLE]\r\n\r\n  ";
    // A literal CR in XML reads as LF; a CR kept in a script needs `&#13;`.
    let xml = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('\r', "&#13;");
    let (_, r) = raw(
        &t,
        "POST",
        "/api/ct/import",
        table(&[("s", &xml)], "x").into(),
    )
    .await;
    assert_eq!(r["scripts"], 1, "{r}");
    let (_, before) = t.call("GET", "/api/ct/scripts", None).await;
    assert_eq!(before[0]["script"], text);
    let (_, x) = t.call("GET", "/api/ct/export", None).await;
    let content = x["content"].as_str().unwrap().to_string();
    raw(&t, "POST", "/api/ct/import", content.into_bytes()).await;
    let (_, after) = t.call("GET", "/api/ct/scripts", None).await;
    assert_eq!(after, before);
}

#[cfg(feature = "debugger")]
mod scripts {
    use super::*;

    const GAME: u64 = 0x40000;
    const PAGE: u64 = 0x80000;
    /// What the sample table's script hooks: `mov [rsi+44h],eax; mov eax,[rbp+10h]`.
    const CODE: [u8; 6] = [0x89, 0x46, 0x44, 0x8b, 0x45, 0x10];

    /// The game, and the data folder the `files` feature (the `/api/ct` routes) needs.
    fn game() -> (T, TempDir) {
        let dir = TempDir::new("ct-scripts");
        let mut image = pe_image(0x1000, &[]);
        image[0x200..0x206].copy_from_slice(&CODE);
        let t = setup_data(
            FakeMemory::new()
                .with_file(GAME, image, "/games/Game.exe")
                .with_spare_page(PAGE),
            Some(dir.to_path_buf()),
        );
        (t, dir)
    }

    async fn ammo(t: &T) -> Value {
        let (_, w) = t.call("GET", "/api/watch", None).await;
        w.as_array()
            .unwrap()
            .iter()
            .find(|w| w["label"] == "Ammo")
            .unwrap()["address"]
            .clone()
    }

    #[tokio::test]
    async fn the_sample_tables_script_enables_and_its_symbol_resolves() {
        let (t, _dir) = game();
        t.attach().await;
        let (s, r) = raw(&t, "POST", "/api/ct/import", SAMPLE.into()).await;
        assert_eq!(s, StatusCode::OK, "{r}");
        let (_, list) = t.call("GET", "/api/scripts", None).await;
        assert_eq!(list[0]["enabled"], false, "import enables nothing");
        assert_eq!(ammo(&t).await, Value::Null);

        let (s, v) = t
            .call("POST", "/api/scripts/Infinite_health/check", None)
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["symbols"], json!(["playerBase"]));
        let (s, v) = t
            .call("POST", "/api/scripts/Infinite_health/enable", None)
            .await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        let mut hook = [0u8; 6];
        t.mem.read_at(GAME + 0x200, &mut hook);
        assert_eq!((hook[0], hook[5]), (0xe9, 0x90), "jmp newmem; nop");

        // $playerBase+0x10: inside the page the script allocated.
        let a = ammo(&t).await;
        let a = a.as_str().expect("resolved").trim_start_matches("0x");
        let a = u64::from_str_radix(a, 16).unwrap();
        assert!((PAGE + 0x10..PAGE + 0x1000).contains(&a), "{a:#x}");

        let (s, v) = t
            .call("POST", "/api/scripts/Infinite_health/disable", None)
            .await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
        t.mem.read_at(GAME + 0x200, &mut hook);
        assert_eq!(hook, CODE);
        assert_eq!(ammo(&t).await, Value::Null);
    }

    #[tokio::test]
    async fn a_lua_script_imports_and_its_check_says_why_it_cannot_run() {
        let (t, _dir) = game();
        t.attach().await;
        let lua = "[ENABLE]\n{$lua}\nprint(1)\n{$asm}\n[DISABLE]\n";
        let (s, r) = raw(
            &t,
            "POST",
            "/api/ct/import",
            table(&[("Lua one", lua)], "x").into(),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{r}");
        assert_eq!(r["scripts"], 1);
        let (s, v) = t.call("POST", "/api/scripts/Lua_one/check", None).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert_eq!(
            v["error"],
            "line 2: Lua blocks ({$lua}) are not supported: dowser does not run Lua"
        );
        let (_, list) = t.call("GET", "/api/scripts", None).await;
        assert!(list[0]["error"].as_str().unwrap().contains("Lua"));
    }
}
