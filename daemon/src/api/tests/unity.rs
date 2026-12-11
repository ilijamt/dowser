//! Unity IL2CPP: classes, dictionaries, named paths, the browser, roots.

use super::*;

#[tokio::test]
async fn unity_classes() {
    let (mem, _, _) = crate::il2cpp::fake::game();
    let t = setup_with(mem);
    t.attach().await;
    let (s, v) = t.call("GET", "/api/unity", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v,
        json!({"version": 39, "classes": 3, "loaded": 2, "platform": "windows",
               "firstArg": "rcx"})
    );

    let (_, v) = t.call("GET", "/api/unity/classes?q=PLAY", None).await;
    assert_eq!(
        (v["total"].as_u64(), v["offset"].as_u64()),
        (Some(1), Some(0))
    );
    assert_eq!(v["items"][0]["name"], "Player");
    assert_eq!(v["items"][0]["namespace"], "Game");
    // Not loaded: listed only with all.
    let (_, v) = t.call("GET", "/api/unity/classes?q=unused", None).await;
    assert_eq!(v["total"], 0);
    let (_, v) = t
        .call("GET", "/api/unity/classes?q=unused&all=true", None)
        .await;
    assert_eq!(v["items"][0]["address"], Value::Null);
    let (s, _) = t.call("GET", "/api/unity/classes/1", None).await;
    assert_eq!(s, StatusCode::CONFLICT, "not loaded yet");
    let (s, _) = t.call("GET", "/api/unity/classes/99", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, c) = t.call("GET", "/api/unity/classes/Game.Player", None).await;
    assert_eq!(
        (s, c["index"].as_u64()),
        (StatusCode::OK, Some(0)),
        "by name"
    );

    let (s, c) = t.call("GET", "/api/unity/classes/0", None).await;
    assert_eq!(s, StatusCode::OK, "{c}");
    assert_eq!(c["parent"]["name"], "Int32");
    assert_eq!(
        c["fields"][0],
        json!({"name": "hp", "type": "int", "valueType": "int32", "offset": "0x50",
               "static": false, "literal": false, "address": null})
    );
    assert_eq!(c["fields"][1]["address"], "0x800808");
    assert_eq!(c["methods"][0]["code"], "GameAssembly.dll+0x1800");
    assert_eq!(c["methods"][0]["returns"], "int");
}

#[tokio::test]
async fn unity_native_linux_build() {
    let (mem, _, _) = crate::il2cpp::fake::game_on(true);
    let t = setup_with(mem);
    t.attach().await;
    let (s, v) = t.call("GET", "/api/unity", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        (v["platform"].as_str(), v["firstArg"].as_str()),
        (Some("linux"), Some("rdi"))
    );
    let (_, c) = t.call("GET", "/api/unity/classes/0", None).await;
    assert_eq!(c["methods"][0]["code"], "GameAssembly.so+0x1800");
    assert_eq!(c["fields"][1]["address"], "0x800808");

    let (mem, _) = crate::il2cpp::fake_dict::game_on(true);
    let t = setup_with(mem);
    t.attach().await;
    let (s, v) = t
        .call(
            "POST",
            "/api/watch",
            Some(json!({"base": "Holder::Instance.bag[C]", "type": "uint32", "label": "C"})),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(w[0]["value"], "3");
}

#[tokio::test]
async fn unity_dictionary() {
    use crate::il2cpp::fake_dict::{COPY, game};
    let (mem, _) = game();
    let t = setup_with(mem);
    t.attach().await;
    let at = "/api/unity/dict?path=0x801800";
    let (s, v) = t.call("GET", at, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["name"], "Dictionary<Kind, uint>");
    assert_eq!(
        (v["count"].clone(), v["capacity"].clone()),
        (json!(2), json!(7))
    );
    assert_eq!(
        v["key"]["parts"][0]["choices"],
        json!([{"name": "A", "value": "0"}, {"name": "B", "value": "5"},
               {"name": "C", "value": "7"}])
    );
    assert_eq!(
        v["items"][1],
        json!({"index": 1, "key": ["7"], "text": "C", "value": ["3"], "valueText": "3",
               "offsets": ["0x18", "0x3c"]})
    );
    assert_eq!(
        (v["total"].as_u64(), v["offset"].as_u64()),
        (Some(2), Some(0))
    );
    assert_eq!(v["missing"], json!([{"name": "B", "value": "5"}]));
    // A page, and a filter: entries keep their index among all of them.
    let (_, p) = t.call("GET", &format!("{at}&offset=1&limit=5"), None).await;
    assert_eq!(
        (p["total"].clone(), p["items"].as_array().unwrap().len()),
        (json!(2), 1)
    );
    assert_eq!(
        (p["items"][0]["index"].as_u64(), p["offset"].as_u64()),
        (Some(1), Some(1))
    );
    let (_, p) = t.call("GET", &format!("{at}&q=c"), None).await;
    assert_eq!(p["total"], 1);
    assert_eq!(p["items"][0]["text"], "C");
    assert_eq!(p["missing"], json!([]));
    let (_, p) = t.call("GET", &format!("{at}&q=b&limit=0"), None).await;
    assert_eq!(
        (p["total"].clone(), p["items"].clone()),
        (json!(0), json!([]))
    );
    assert_eq!(p["missing"], json!([{"name": "B", "value": "5"}]));
    // The value of entry 1, through the address list's location rules.
    let (s, _) = t
        .call(
            "POST",
            "/api/watch",
            Some(
                json!({"base": "0x801800", "offsets": ["0x18", "0x3c"], "type": "uint32",
                        "label": "C"}),
            ),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED);
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(w[0]["value"], "3");

    let edit = |action: &str, key: &str, value: Option<&str>, copies: bool| {
        json!({"path": "0x801800", "action": action, "key": [key],
               "value": value.map(|v| [v]), "copies": copies})
    };
    let (s, v) = t
        .call(
            "POST",
            "/api/unity/dict",
            Some(edit("add", "B", Some("1"), true)),
        )
        .await;
    assert_eq!(
        (s, v),
        (StatusCode::OK, json!({"changed": 2})),
        "the copy too"
    );
    let (s, v) = t
        .call(
            "POST",
            "/api/unity/dict",
            Some(edit("set", "C", Some("4"), false)),
        )
        .await;
    assert_eq!(
        (s, v),
        (StatusCode::OK, json!({"changed": 1, "previous": ["3"]}))
    );
    let (_, v) = t.call("GET", at, None).await;
    assert_eq!(v["count"], 3);
    assert_eq!(v["items"][2]["text"], "B");
    assert_eq!(v["items"][0]["value"], json!(["10"]));
    assert_eq!(v["items"][1]["value"], json!(["4"]));
    // The copy holds B as well, and still C = 3 (set did not reach it).
    let copy = t
        .call(
            "GET",
            &format!("/api/memory?address=0x{:x}&length=4", COPY + 0x20),
            None,
        )
        .await
        .1;
    assert_eq!(copy["data"], "03000000");
    assert!(!t.mem.is_paused(), "resumed after the writes");
    // The copy is freed (its header cleared) while the last scan's hits are still used.
    t.mem.write_at(COPY, &0u64.to_le_bytes()).unwrap();
    let (s, v) = t
        .call(
            "POST",
            "/api/unity/dict",
            Some(edit("set", "C", Some("10"), true)),
        )
        .await;
    assert_eq!(
        (s, v),
        (StatusCode::OK, json!({"changed": 1, "previous": ["4"]})),
        "a stale hit is checked again"
    );

    let (s, _) = t
        .call(
            "POST",
            "/api/unity/dict",
            Some(edit("add", "C", Some("1"), false)),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "already there");
    let (s, _) = t
        .call(
            "POST",
            "/api/unity/dict",
            Some(edit("set", "Z", Some("1"), false)),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "no such name");
    let (s, v) = t
        .call(
            "POST",
            "/api/unity/dict",
            Some(edit("remove", "A", None, false)),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["previous"], json!(["10"]), "what Undo puts back");
    let (_, v) = t.call("GET", at, None).await;
    assert_eq!(v["count"], 2);
    assert_eq!(v["items"][0]["text"], "C");
    assert_eq!(v["items"][1]["text"], "B");
    // `at`, the older name of the parameter, still works.
    let (s, _) = t.call("GET", "/api/unity/dict?at=0x801800", None).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = t.call("GET", "/api/unity/dict?path=0x800000", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "not a dictionary");
}

#[tokio::test]
async fn named_locations() {
    let (mem, _) = crate::il2cpp::fake_dict::game();
    let t = setup_with(mem);
    t.attach().await;
    // The UI lists the modules right after attaching; named paths must still resolve.
    let (s, _) = t.call("GET", "/api/modules", None).await;
    assert_eq!(s, StatusCode::OK);
    let (s, v) = t
        .call(
            "PUT",
            "/api/vars/h",
            Some(json!({"base": "Holder::Instance"})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let (_, v) = t.call("GET", "/api/vars", None).await;
    assert_eq!(v[0]["base"], "Holder::Instance");
    assert_eq!(v[0]["address"], "0x801c00");
    for (base, ty, want) in [
        ("$h.bag[C]", "uint32", "3"),
        ("Game.Holder::Instance.Pos.y", "int32", "4"),
        ("$h.list[0].bag[A]", "uint32", "10"),
    ] {
        let (s, v) = t
            .call(
                "POST",
                "/api/watch",
                Some(json!({"base": base, "type": ty, "label": base})),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{base}: {v}");
        let (_, w) = t.call("GET", "/api/watch", None).await;
        let e = w.as_array().unwrap().last().unwrap();
        assert_eq!(
            (e["base"].as_str(), e["value"].as_str()),
            (Some(base), Some(want))
        );
    }
    // A missing link: no address, no value.
    t.call(
        "POST",
        "/api/watch",
        Some(json!({"base": "Holder::Instance.bag[B]", "type": "uint32", "label": "B"})),
    )
    .await;
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(w[3]["address"], Value::Null);
    let (s, _) = t
        .call(
            "POST",
            "/api/watch",
            Some(json!({"base": "$nope.bag[A]", "type": "uint32", "label": ""})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "an unknown variable");
    let (s, _) = t
        .call("PUT", "/api/vars/g", Some(json!({"base": "$h.bag"})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "variables do not nest");

    // The browser: what a path leads to.
    let browse = |p: &str| format!("/api/unity/browse?path={}", urlencode(p));
    let (s, v) = t.call("GET", &browse("$h"), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        (v["kind"].as_str(), v["class"].as_str()),
        (Some("object"), Some("Game.Holder"))
    );
    assert_eq!(v["object"], "0x801900");
    let names: Vec<&str> = v["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["bag", "arr", "Pos", "list", "vecs"]);
    assert_eq!(v["fields"][0]["points"], "2 entries");
    assert_eq!(v["fields"][3]["points"], "1 item");
    let (_, v) = t.call("GET", &browse("Holder::Instance.Pos"), None).await;
    assert_eq!(v["kind"], "struct");
    assert_eq!(
        (
            v["fields"][1]["name"].as_str(),
            v["fields"][1]["value"].as_str()
        ),
        (Some("y"), Some("4"))
    );
    let (_, v) = t.call("GET", &browse("Holder::Instance.arr"), None).await;
    assert_eq!(
        (v["kind"].as_str(), v["length"].as_u64()),
        (Some("array"), Some(1))
    );
    assert_eq!(v["elements"][0]["text"], "Holder");
    let (_, v) = t.call("GET", &browse("$h.list"), None).await;
    assert_eq!(
        (v["kind"].as_str(), v["length"].as_u64()),
        (Some("list"), Some(1))
    );
    let (_, v) = t.call("GET", &browse("$h.bag"), None).await;
    assert_eq!(
        (v["kind"].as_str(), v["length"].as_u64()),
        (Some("dictionary"), Some(2))
    );
    let (_, v) = t.call("GET", &browse("$h.bag[C]"), None).await;
    assert_eq!(
        (v["kind"].as_str(), v["value"].as_str()),
        (Some("value"), Some("3"))
    );
    let (s, v) = t.call("GET", &browse("$h.nope"), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains(".nope"), "{v}");

    // Find owners: what points at the holder object, and at its dictionary.
    let (s, v) = t.call("GET", "/api/unity/owners?path=0x801900", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["items"][0]["kind"], "static");
    assert_eq!(v["items"][0]["path"], "Game.Holder::Instance");
    assert_eq!(
        v["total"].as_u64(),
        Some(v["items"].as_array().unwrap().len() as u64)
    );
    assert!(
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["kind"] == "element" && o["step"] == "[0]"),
        "{v}"
    );
    // By the path to it; `address` is the older name of the parameter.
    let (_, by_path) = t
        .call(
            "GET",
            &format!(
                "/api/unity/owners?path={}",
                urlencode("Holder::Instance.bag")
            ),
            None,
        )
        .await;
    let (_, v) = t
        .call("GET", "/api/unity/owners?address=0x801000", None)
        .await;
    assert_eq!(by_path, v);
    assert!(
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["kind"] == "field" && o["step"] == ".bag" && o["object"] == "0x801900"),
        "{v}"
    );
}

#[tokio::test]
async fn unity_browser_edits() {
    let (mem, _) = crate::il2cpp::fake_dict::game();
    let t = setup_with(mem);
    t.attach().await;
    let get = |p: &str| format!("/api/unity/browse?path={}", urlencode(p));
    let set = |path: &str, value: &str, copies: bool| json!({"path": path, "value": value, "copies": copies});

    // A struct field, with copies in the holder and its copy, then in the holder only.
    let (s, v) = t
        .call(
            "POST",
            "/api/unity/browse",
            Some(set("Holder::Instance.Pos.y", "40", true)),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["changed"], 2, "the copy has the same y: {v}");
    assert_eq!(v["previous"], "4", "what it replaced, for Undo");
    let (_, v) = t
        .call(
            "POST",
            "/api/unity/browse",
            Some(set("Holder::Instance.Pos.x", "30", false)),
        )
        .await;
    assert_eq!(v["changed"], 1);
    let (_, v) = t.call("GET", &get("Holder::Instance.Pos.x"), None).await;
    assert_eq!(v["value"], "30");
    let (_, v) = t.call("GET", &get("Holder::Instance.Pos.y"), None).await;
    assert_eq!(v["value"], "40", "writing x leaves its neighbour y alone");
    let (s, _) = t
        .call(
            "POST",
            "/api/unity/browse",
            Some(set("Holder::Instance.Pos", "1", false)),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "a struct is not a number");

    // A list of structs: summaries, add a copy of an element, move, remove; with copies.
    let (_, v) = t.call("GET", &get("Holder::Instance.vecs"), None).await;
    assert_eq!(
        (v["length"].as_u64(), v["capacity"].as_u64()),
        (Some(2), Some(4))
    );
    assert_eq!(v["elements"][1]["text"], "x 5 · y 6");
    // The list and its copy (their `_version`s differ), counted before an edit.
    let (s, v) = t
        .call("GET", "/api/unity/copies?path=Holder::Instance.vecs", None)
        .await;
    assert_eq!((s, v["count"].as_u64()), (StatusCode::OK, Some(2)), "{v}");
    let list = |action: &str, index: u64, to: u64| json!({"path": "Holder::Instance.vecs", "action": action, "index": index, "to": to, "copies": true});
    let (s, v) = t
        .call("POST", "/api/unity/list", Some(list("add", 0, 0)))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["changed"], 2);
    t.call("POST", "/api/unity/list", Some(list("move", 2, 0)))
        .await;
    let (_, v) = t.call("GET", &get("Holder::Instance.vecs"), None).await;
    let texts: Vec<&str> = v["elements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, ["x 1 · y 2", "x 1 · y 2", "x 5 · y 6"]);
    t.call("POST", "/api/unity/list", Some(list("remove", 0, 0)))
        .await;
    t.call("POST", "/api/unity/list", Some(list("add", 1, 0)))
        .await;
    t.call("POST", "/api/unity/list", Some(list("add", 1, 0)))
        .await;
    let (s, v) = t
        .call("POST", "/api/unity/list", Some(list("add", 1, 0)))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("full"), "{v}");
    let (s, _) = t
        .call(
            "POST",
            "/api/unity/list",
            Some(json!({"path": "Holder::Instance.arr", "action": "add", "index": 0})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "an array has a fixed length");

    // No asset engine recognises the fake game.
    let (s, v) = t
        .call("GET", "/api/unity/assets?kind=WeaponData", None)
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("quantum"), "{v}");
}

/// An asset engine for the fake game: asset 5 ("Hero") is the object held at
/// `Holder::Instance`, assets 6 and 7 are both named "Twin".
fn fake_assets(g: &crate::engines::Game) -> Result<crate::engines::Assets, String> {
    let k = (g.class)("Holder")
        .and_then(|i| g.il.class_ptr(g.mem, i))
        .ok_or("no Holder")?;
    let slot =
        g.il.static_slot(g.mem, k, "Instance")
            .ok_or("no Instance")?;
    let asset = |id: i64, name: &str, slot| crate::engines::Asset {
        id,
        name: name.into(),
        path: format!("DB/{name}"),
        class: "Holder".into(),
        kinds: vec!["Holder".into()],
        title: None,
        text: None,
        slot,
    };
    Ok(crate::engines::Assets::new(
        Arc::new(crate::engines::quantum::Quantum),
        vec![
            asset(5, "Hero", Some((slot.addr, slot.ty))),
            asset(6, "Twin", None),
            asset(7, "Twin", None),
        ],
    ))
}

static FAKE_ASSETS: crate::engines::AssetEngine = crate::engines::AssetEngine {
    feature: Feature::Quantum,
    classes: &[],
    detect: fake_assets,
};

/// An asset engine that finds its assets only once Holder's Pos.x reads 99.
static LATE_ASSETS: crate::engines::AssetEngine = crate::engines::AssetEngine {
    feature: Feature::Quantum,
    classes: &[],
    detect: |g| {
        use crate::il2cpp::MemExt;
        if g.mem.u32_at(crate::il2cpp::fake_dict::HOLDER + 0x20) != Some(99) {
            return Err("no assets yet".into());
        }
        fake_assets(g)
    },
};

#[tokio::test]
async fn asset_detection_is_tried_again() {
    use crate::il2cpp::fake_dict::{HOLDER, game};
    let (mem, _) = game();
    let t = setup_with(mem);
    t.engine.set_asset_engines(vec![&LATE_ASSETS]);
    t.attach().await;
    let kinds = async || t.call("GET", "/api/unity/assets/kinds", None).await;
    let (s, v) = kinds().await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    t.mem.write_at(HOLDER + 0x20, &99u32.to_le_bytes()).unwrap();
    assert_eq!(kinds().await.0, StatusCode::BAD_REQUEST, "kept for a while");
    t.engine.age_asset_detection();
    let (s, v) = kinds().await;
    assert_eq!((s, &v["total"]), (StatusCode::OK, &json!(3)), "{v}");
}

#[tokio::test]
async fn unity_asset_and_object_roots() {
    use crate::il2cpp::fake_dict::{BOSS, HOLDER, HOLDER_COPY, game};
    let (mem, _) = game();
    let t = setup_with(mem);
    t.engine.set_asset_engines(vec![&FAKE_ASSETS]);
    t.attach().await;
    let get = |p: &str| format!("/api/unity/browse?path={}", urlencode(p));

    // An object: its fields, as from a static field holding it.
    let (s, v) = t.call("GET", &get("@0x801900"), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        (v["kind"].as_str(), v["object"].as_str(), v["type"].as_str()),
        (Some("object"), Some("0x801900"), Some("Holder"))
    );
    assert_eq!(v["path"], "@0x801900");
    let (_, v) = t.call("GET", &get("@0x804800.Pos.y"), None).await;
    assert_eq!(v["value"], "8");
    let (s, v) = t.call("GET", &get("@0x801904"), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "not an object: {v}");

    // An asset by id or name, in the browser, the address list and a variable.
    let (_, v) = t.call("GET", &get("@hero.Pos.x"), None).await;
    assert_eq!(v["value"], "3", "{v}");
    let (s, v) = t.call("GET", &get("@Twin.Pos"), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("2 assets"), "{v}");
    let (s, _) = t
        .call(
            "POST",
            "/api/watch",
            Some(json!({"base": "@5.Pos.y", "type": "int32", "label": "y"})),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED);
    let (s, _) = t
        .call("PUT", "/api/vars/hero", Some(json!({"base": "@Hero"})))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    t.call(
        "POST",
        "/api/watch",
        Some(json!({"base": "$hero.Pos.x", "type": "int32", "label": "x"})),
    )
    .await;
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(
        (w[0]["value"].as_str(), w[1]["value"].as_str()),
        (Some("4"), Some("3"))
    );
    // A write with every copy through an asset root reaches the holder's copy.
    let (s, v) = t
        .call(
            "POST",
            "/api/unity/browse",
            Some(json!({"path": "@Hero.Pos.x", "value": "9", "copies": true})),
        )
        .await;
    assert_eq!((s, v["changed"].as_u64()), (StatusCode::OK, Some(2)), "{v}");

    // The game reloads the asset: the path follows it.
    t.mem
        .write_at(0x801c00, &HOLDER_COPY.to_le_bytes())
        .unwrap();
    t.mem
        .write_at(HOLDER_COPY + 0x24, &44i32.to_le_bytes())
        .unwrap();
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(w[0]["address"], format!("0x{:x}", HOLDER_COPY + 0x24));
    assert_eq!(w[0]["value"], "44");

    // Instances of Holder (index 4): the holder, its copy and, with sub, the Boss; never
    // the decoy or the class's own words.
    let (s, v) = t
        .call(
            "GET",
            "/api/unity/instances?class=4&fields=Pos,bag,%3CPos%3Ek__BackingField",
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["total"], 2, "{v}");
    assert_eq!(v["columns"], json!(["Pos", "bag", "<Pos>k__BackingField"]));
    let items = v["items"].as_array().unwrap();
    assert_eq!(items[0]["address"], format!("0x{HOLDER:x}"));
    assert_eq!(items[0]["class"], "Game.Holder");
    assert_eq!(items[0]["values"]["Pos"], "x 9 · y 4");
    assert_eq!(items[0]["values"]["bag"], "2 entries");
    assert_eq!(
        items[0]["asset"],
        Value::Null,
        "reloaded: no longer the asset"
    );
    assert_eq!(items[1]["asset"]["id"], "5");
    assert_eq!(items[1]["asset"]["name"], "Hero");
    let (_, v) = t
        .call("GET", "/api/unity/instances?class=4&sub=true&limit=1", None)
        .await;
    assert_eq!(v["total"], 3);
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    let (_, v) = t
        .call("GET", "/api/unity/instances?class=9&fields=Pos", None)
        .await;
    assert_eq!(v["items"][0]["address"], format!("0x{BOSS:x}"));
    assert_eq!(v["items"][0]["class"], "Game.Boss");
    assert_eq!(v["items"][0]["values"]["Pos"], "x 7 · y 8");
    let (s, _) = t.call("GET", "/api/unity/instances?class=99", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (_, v) = t
        .call(
            "GET",
            "/api/unity/instances?class=Game.Holder&offset=1",
            None,
        )
        .await;
    assert_eq!(
        (v["total"].as_u64(), v["offset"].as_u64()),
        (Some(2), Some(1))
    );
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
}

/// The fake asset engine with the fake game's `Vec` taken for an engine boolean whose
/// integer is `x`, as Photon Quantum's `QBoolean` is.
struct Bools;

impl crate::engines::Hints for Bools {
    fn engine(&self) -> &'static str {
        "Photon Quantum"
    }
    fn reference(&self, t: &str) -> Option<crate::engines::Reference> {
        crate::engines::Hints::reference(&crate::engines::quantum::Quantum, t)
    }
    fn boolean(&self, t: &str) -> Option<&'static str> {
        (t == "Vec").then_some(".x")
    }
}

static BOOL_ASSETS: crate::engines::AssetEngine = crate::engines::AssetEngine {
    feature: Feature::Quantum,
    classes: &[],
    detect: |g| {
        let mut a = fake_assets(g)?;
        a.hints = Arc::new(Bools);
        Ok(a)
    },
};

#[tokio::test]
async fn unity_engine_booleans() {
    use crate::il2cpp::fake_dict::game;
    let (mem, _) = game();
    let t = setup_with(mem);
    t.engine.set_asset_engines(vec![&BOOL_ASSETS]);
    t.attach().await;
    let pos = async || {
        let (s, v) = t
            .call(
                "GET",
                &format!("/api/unity/browse?path={}", urlencode("@0x801900")),
                None,
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == "Pos")
            .cloned()
            .unwrap()
    };
    let f = pos().await;
    assert_eq!(f["value"], "true", "x is 3: {f}");
    assert_eq!(f["boolean"], ".x");
    assert_eq!(f["valueType"], "int32", "the integer sits at the field");
    assert_eq!(f["choices"][0]["name"], "false");
    let (s, v) = t
        .call(
            "POST",
            "/api/unity/browse",
            Some(json!({"path": "@0x801900.Pos.x", "value": "0"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(pos().await["value"], "false");
    // The struct itself takes false or true, as the browser shows it.
    let (s, v) = t
        .call(
            "POST",
            "/api/unity/browse",
            Some(json!({"path": "@0x801900.Pos", "value": "true"})),
        )
        .await;
    assert_eq!(
        (s, &v["previous"]),
        (StatusCode::OK, &json!("false")),
        "{v}"
    );
    assert_eq!(pos().await["value"], "true");
    let (s, v) = t
        .call(
            "POST",
            "/api/unity/browse",
            Some(json!({"path": "@0x801900.Pos", "value": "maybe"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
}

/// The fake game's `Vec` taken for an engine fixed-point number with 4 fraction bits in `x`.
struct Fixeds;

impl crate::engines::Hints for Fixeds {
    fn engine(&self) -> &'static str {
        "Photon Quantum"
    }
    fn reference(&self, t: &str) -> Option<crate::engines::Reference> {
        crate::engines::Hints::reference(&crate::engines::quantum::Quantum, t)
    }
    fn fixed(&self, t: &str) -> Option<crate::engines::Fixed> {
        (t == "Vec").then_some(crate::engines::Fixed {
            steps: ".x",
            bits: 4,
        })
    }
}

static FIXED_ASSETS: crate::engines::AssetEngine = crate::engines::AssetEngine {
    feature: Feature::Quantum,
    classes: &[],
    detect: |g| {
        let mut a = fake_assets(g)?;
        a.hints = Arc::new(Fixeds);
        Ok(a)
    },
};

#[tokio::test]
async fn unity_engine_fixed_written_as_shown() {
    use crate::il2cpp::fake_dict::game;
    let (mem, _) = game();
    let t = setup_with(mem);
    t.engine.set_asset_engines(vec![&FIXED_ASSETS]);
    t.attach().await;
    // The path as typed, with a space after it.
    let write = async |value: &str| {
        t.call(
            "POST",
            "/api/unity/browse",
            Some(json!({"path": "@0x801900.Pos ", "value": value})),
        )
        .await
    };
    // x is 3 (raw): 0.1875, shown at the precision of 4 fraction bits.
    let (s, v) = write("2.5").await;
    assert_eq!((s, &v["previous"]), (StatusCode::OK, &json!("0.19")), "{v}");
    let (_, v) = t
        .call(
            "GET",
            &format!("/api/unity/browse?path={}", urlencode("@0x801900.Pos.x")),
            None,
        )
        .await;
    assert_eq!(v["value"], "40", "2.5 × 16: {v}");
    let (s, v) = write("ten").await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
}

#[tokio::test]
async fn dict_copies_overwrite_differing_values() {
    use crate::il2cpp::fake_dict::{COPY, game};
    let (mem, _) = game();
    // An unrelated dictionary of the same type and keys (a price table): C = 50.
    mem.write_at(COPY + 0x100 + 0x20 + 16 + 12, &50u32.to_le_bytes())
        .unwrap();
    let t = setup_with(mem);
    t.attach().await;
    let edit = json!({"path": "0x801800", "action": "set", "key": ["C"], "value": ["7"],
                      "copies": true});
    let (s, v) = t.call("POST", "/api/unity/dict", Some(edit)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let copy = t
        .call(
            "GET",
            &format!(
                "/api/memory?address=0x{:x}&length=4",
                COPY + 0x100 + 0x20 + 16 + 12
            ),
            None,
        )
        .await
        .1;
    assert_eq!(
        copy["data"], "32000000",
        "a dictionary holding another value is no copy"
    );
    // Adding takes every entry alike: C is 7 here, 50 there.
    let add = json!({"path": "0x801800", "action": "add", "key": ["B"], "value": ["1"],
                     "copies": true});
    let (s, v) = t.call("POST", "/api/unity/dict", Some(add)).await;
    assert_eq!((s, &v["changed"]), (StatusCode::OK, &json!(1)), "{v}");
}

#[tokio::test]
async fn copies_count_only_those_holding_the_value() {
    use crate::il2cpp::fake::HEAP;
    use crate::il2cpp::fake_dict::{HOLDER, HOLDER_COPY, game};
    let (mem, _) = game();
    // Pos reads as a pointer in both objects, so they are copies; its x differs.
    mem.write_at(HOLDER + 0x20, &(HEAP + 0x100).to_le_bytes())
        .unwrap();
    mem.write_at(HOLDER_COPY + 0x20, &(HEAP + 0x200).to_le_bytes())
        .unwrap();
    let t = setup_with(mem);
    t.attach().await;
    let count = async |p: &str| {
        let (s, v) = t
            .call("GET", &format!("/api/unity/copies?path={p}"), None)
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["count"].as_u64()
    };
    assert_eq!(
        count("Holder::Instance.Pos.x").await,
        Some(1),
        "as a write picks"
    );
    assert_eq!(count("Holder::Instance.Pos.y").await, Some(2), "the same y");
}

#[tokio::test]
async fn copies_are_objects() {
    use crate::il2cpp::fake_dict::{DECOY, HOLDER, game};
    let (mem, _) = game();
    // The holder's bytes again, where the monitor word holds a class: no object.
    let mut b = crate::il2cpp::MemExt::bytes(&mem, HOLDER, 0x38).unwrap();
    b.copy_within(..8, 8);
    mem.write_at(DECOY, &b).unwrap();
    let t = setup_with(mem);
    t.attach().await;
    let (s, v) = t
        .call("GET", "/api/unity/copies?path=Holder::Instance.Pos.y", None)
        .await;
    assert_eq!((s, v["count"].as_u64()), (StatusCode::OK, Some(2)), "{v}");
}

#[tokio::test]
async fn a_class_not_loaded_yet_is_a_conflict() {
    use crate::il2cpp::fake::HEAP;
    let (mem, _) = crate::il2cpp::fake_dict::game();
    let t = setup_with(mem);
    t.attach().await;
    // Holder's place in the class table, as before the game first uses it.
    t.mem.write_at(HEAP + 8 * 4, &0u64.to_le_bytes()).unwrap();
    let (s, v) = t
        .call("GET", "/api/unity/browse?path=Holder::Instance", None)
        .await;
    assert_eq!(
        (s, &v["code"]),
        (StatusCode::CONFLICT, &json!("conflict")),
        "{v}"
    );
    let (s, _) = t.call("GET", "/api/unity/classes/Holder", None).await;
    assert_eq!(s, StatusCode::CONFLICT);
}
