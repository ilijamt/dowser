//! The unrandomizer: targets found by name, hooks in and out, the value, release.

use super::*;
use crate::il2cpp::fake_random::{self, CODE, INTERNAL_SAMPLE, Opts, RANGE_INT, VALUE};
use crate::unrandom::{self, CALLS, Conv, STUB, Setting, Shape};

/// Spare pages `alloc_near` hands out, after the fake game's heap.
const PAGES: u64 = 0x100_0000;

fn game(o: Opts, pages: u64) -> T {
    let (mut mem, _) = fake_random::game(o);
    for i in 0..pages {
        mem = mem.with_spare_page(PAGES + i * 0x1000);
    }
    setup_with(mem)
}

fn bytes(t: &T, at: u64, n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    t.mem.read_at(at, &mut b);
    b
}

fn url(id: &str, what: &str) -> String {
    format!("/api/unrandomizer/{}/{what}", urlencode(id))
}

const RANGE: &str = "UnityEngine.Random::Range(int,int)";

#[tokio::test]
async fn targets_hooks_and_the_value() {
    let t = game(Opts::default(), 3);
    let (s, _) = t.call("GET", "/api/unrandomizer", None).await;
    assert_eq!(s, StatusCode::CONFLICT, "nothing attached");
    t.attach().await;
    let (s, v) = t.call("GET", "/api/unrandomizer", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        (&v["mode"], &v["fraction"], &v["unityError"]),
        (&json!("fraction"), &json!(0.0), &Value::Null)
    );
    let ids: Vec<&str> = v["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            RANGE,
            "UnityEngine.Random::RandomRangeInt(int,int)",
            "UnityEngine.Random::Range(float,float)",
            "UnityEngine.Random::get_value()",
            "System.Random::InternalSample()",
        ]
    );
    assert_eq!(
        v["targets"][0],
        json!({"id": RANGE, "kind": "unity", "name": "Random.Range(int, int)",
               "range": "an int in [min, max)", "address": "0x401840",
               "static": "GameAssembly.dll+0x1840", "installed": false, "calls": 0})
    );
    // The float overload is told apart by its parameter types.
    assert_eq!(v["targets"][2]["static"], "GameAssembly.dll+0x1800");

    let (s, _) = t
        .call(
            "PUT",
            "/api/unrandomizer",
            Some(json!({"mode": "fraction", "fraction": 2})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = t.call("POST", &url("Nope::rand()", "install"), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = t
        .call(
            "PUT",
            "/api/unrandomizer",
            Some(json!({"mode": "fraction", "fraction": 1})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    let (s, v) = t.call("POST", &url(RANGE, "install"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let page = PAGES;
    assert_eq!(
        bytes(&t, RANGE_INT, 5),
        [0xe9, 0xfb, 0xe7, 0xbf, 0x00],
        "jmp stub"
    );
    assert_eq!(bytes(&t, RANGE_INT + 5, 1), [0xc3], "the rest untouched");
    let stub = unrandom::stub(Shape::IntRange, Conv::Win64, page).unwrap();
    assert_eq!(bytes(&t, page + STUB, stub.len()), stub);
    let one = Setting {
        mode: unrandom::Mode::Fraction,
        fraction: 1.0,
    };
    assert_eq!(bytes(&t, page, 12), one.config());
    // Installing again does nothing.
    let (s, _) = t.call("POST", &url(RANGE, "install"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    // Calls the game made, as the stub counts them.
    t.mem.write_at(page + CALLS, &7u64.to_le_bytes()).unwrap();
    let (_, v) = t.call("GET", "/api/unrandomizer", None).await;
    assert_eq!(
        (&v["targets"][0]["installed"], &v["targets"][0]["calls"]),
        (&json!(true), &json!(7))
    );
    assert_eq!(v["fraction"], 1.0);

    // A value change is a write to the page; the code stays as it is.
    let patched = bytes(&t, RANGE_INT, 6);
    let (s, _) = t
        .call(
            "PUT",
            "/api/unrandomizer",
            Some(json!({"mode": "count", "fraction": 0.25})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let count = Setting {
        mode: unrandom::Mode::Count,
        fraction: 0.25,
    };
    assert_eq!(bytes(&t, page, 12), count.config());
    assert_eq!(bytes(&t, RANGE_INT, 6), patched);

    // Catchers and scripts leave the hooked code alone.
    t.call(
        "PUT",
        "/api/vars/obj",
        Some(json!({"catch": {"code": "GameAssembly.dll+0x1842", "register": "rax"}})),
    )
    .await;
    let (s, v) = t.call("POST", "/api/vars/obj/install", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("unrandomizer"), "{v}");
    let (s, v) = t
        .call(
            "GET",
            "/api/scripts/template?address=GameAssembly.dll%2B0x1840",
            None,
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");

    // Paused by the user, or a job holding ptrace: neither in nor out.
    t.call("POST", "/api/pause", Some(json!({"paused": true})))
        .await;
    let (s, v) = t.call("POST", &url(RANGE, "uninstall"), None).await;
    assert_eq!((s, &v["code"]), (StatusCode::CONFLICT, &json!("conflict")));
    let (s, _) = t
        .call(
            "POST",
            &url("UnityEngine.Random::get_value()", "install"),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT);
    // The value changes all the same.
    let (s, _) = t
        .call(
            "PUT",
            "/api/unrandomizer",
            Some(json!({"mode": "fraction", "fraction": 0})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    t.call("POST", "/api/pause", Some(json!({"paused": false})))
        .await;
    let body = json!({"address": "0x800100", "kind": "write", "seconds": 10});
    let (s, _) = t.call("POST", "/api/trace", Some(body)).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let (s, v) = t.call("POST", &url(RANGE, "uninstall"), None).await;
    assert_eq!((s, &v["code"]), (StatusCode::CONFLICT, &json!("busy")));
    t.call("POST", "/api/stop", None).await;
    t.wait_idle().await;

    let (s, _) = t.call("POST", &url(RANGE, "uninstall"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(bytes(&t, RANGE_INT, 6), CODE, "the original is back");
    let (_, v) = t.call("GET", "/api/unrandomizer", None).await;
    assert_eq!(
        (&v["targets"][0]["installed"], &v["targets"][0]["calls"]),
        (&json!(false), &json!(0))
    );

    // Detach puts every hook's code back; the value stays for the next attach.
    for id in [
        "UnityEngine.Random::get_value()",
        "System.Random::InternalSample()",
    ] {
        let (s, v) = t.call("POST", &url(id, "install"), None).await;
        assert_eq!(s, StatusCode::NO_CONTENT, "{id}: {v}");
    }
    assert_ne!(bytes(&t, VALUE, 6), CODE);
    // No page left: the refusal changes nothing.
    let (s, v) = t.call("POST", &url(RANGE, "install"), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(bytes(&t, RANGE_INT, 6), CODE);
    t.call(
        "PUT",
        "/api/unrandomizer",
        Some(json!({"mode": "count", "fraction": 0.5})),
    )
    .await;
    let (s, _) = t.call("POST", "/api/detach", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(bytes(&t, VALUE, 6), CODE);
    assert_eq!(bytes(&t, INTERNAL_SAMPLE, 6), CODE);
    t.attach().await;
    let (_, v) = t.call("GET", "/api/unrandomizer", None).await;
    assert_eq!((&v["mode"], &v["fraction"]), (&json!("count"), &json!(0.5)));
    assert!(
        v["targets"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["installed"] == false)
    );
}

#[tokio::test]
async fn released_on_shutdown_also_while_paused() {
    let t = game(Opts::default(), 1);
    t.attach().await;
    let (s, _) = t.call("POST", &url(RANGE, "install"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    t.call("POST", "/api/pause", Some(json!({"paused": true})))
        .await;
    let e = t.engine.clone();
    tokio::task::spawn_blocking(move || e.shutdown())
        .await
        .unwrap();
    assert_eq!(bytes(&t, RANGE_INT, 6), CODE);
    assert!(!t.mem.is_paused());
}

#[tokio::test]
async fn methods_from_the_metadata_and_folded_code() {
    let t = game(
        Opts {
            lazy: true,
            ..Opts::default()
        },
        1,
    );
    t.attach().await;
    // The class view lists them too, with code and parameter types.
    let (s, c) = t
        .call("GET", "/api/unity/classes/UnityEngine.Random", None)
        .await;
    assert_eq!(s, StatusCode::OK, "{c}");
    let methods: Vec<(String, u64, String, String)> = c["methods"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["name"].as_str().unwrap().into(),
                m["params"].as_u64().unwrap(),
                m["returns"].as_str().unwrap().into(),
                m["code"].as_str().unwrap_or("").into(),
            )
        })
        .collect();
    assert_eq!(
        methods[..2],
        [
            (
                "Range".into(),
                2,
                "float".into(),
                "GameAssembly.dll+0x1800".into()
            ),
            (
                "Range".into(),
                2,
                "int".into(),
                "GameAssembly.dll+0x1840".into()
            ),
        ],
        "{c}"
    );
    assert_eq!(methods[4].2, "void");

    let (_, v) = t.call("GET", "/api/unrandomizer", None).await;
    let targets = v["targets"].as_array().unwrap();
    let by = |id: &str| targets.iter().find(|t| t["id"] == id).unwrap().clone();
    assert_eq!(by(RANGE)["static"], "GameAssembly.dll+0x1840", "{v}");
    assert_eq!(
        by("UnityEngine.Random::Range(float,float)")["static"],
        "GameAssembly.dll+0x1800"
    );
    assert_eq!(
        by("UnityEngine.Random::get_value()")["static"],
        "GameAssembly.dll+0x18c0"
    );
    let folded = by("UnityEngine.Random::RandomRangeInt(int,int)");
    assert_eq!(
        folded["error"],
        "the same function as Random.Range(int, int): its hook covers this one too",
        "{v}"
    );
    let (s, v) = t.call("POST", &url(RANGE, "install"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let (_, v) = t.call("GET", "/api/unrandomizer", None).await;
    assert_eq!(v["targets"][0]["installed"], true, "{v}");
}

#[tokio::test]
async fn native_build_unloaded_class_and_stripped_method() {
    let t = game(
        Opts {
            native: true,
            system_unloaded: true,
            stripped: true,
            ..Opts::default()
        },
        1,
    );
    t.attach().await;
    let (_, v) = t.call("GET", "/api/unrandomizer", None).await;
    let targets = v["targets"].as_array().unwrap();
    // Stripped: not listed. Not loaded yet: listed, with the reason.
    assert!(
        !targets
            .iter()
            .any(|t| t["id"] == "UnityEngine.Random::RandomRangeInt(int,int)")
    );
    let sample = targets.last().unwrap();
    assert_eq!(sample["id"], "System.Random::InternalSample()");
    assert_eq!(sample["address"], Value::Null);
    assert!(
        sample["error"].as_str().unwrap().contains("not loaded yet"),
        "{v}"
    );
    let (s, v) = t
        .call(
            "POST",
            &url("System.Random::InternalSample()", "install"),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(
        v["error"].as_str().unwrap().contains("not loaded yet"),
        "{v}"
    );
    let (s, _) = t
        .call(
            "POST",
            &url("UnityEngine.Random::RandomRangeInt(int,int)", "install"),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "stripped");

    // System V: the arguments come in edi and esi.
    let (s, v) = t.call("POST", &url(RANGE, "install"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let stub = unrandom::stub(Shape::IntRange, Conv::SysV, PAGES).unwrap();
    assert_eq!(bytes(&t, PAGES + STUB, stub.len()), stub);
    let (_, v) = t.call("GET", "/api/unrandomizer", None).await;
    assert_eq!(v["targets"][0]["static"], "GameAssembly.so+0x1840");
}

#[tokio::test]
async fn not_an_il2cpp_game() {
    let t = setup();
    t.attach().await;
    let (s, v) = t.call("GET", "/api/unrandomizer", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["targets"], json!([]));
    assert!(
        v["unityError"]
            .as_str()
            .unwrap()
            .contains("not a Unity IL2CPP game"),
        "{v}"
    );
    let (s, v) = t.call("POST", &url(RANGE, "install"), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(
        v["error"]
            .as_str()
            .unwrap()
            .contains("not a Unity IL2CPP game"),
        "{v}"
    );
}

#[tokio::test]
async fn needs_the_unity_feature() {
    let (mem, _) = fake_random::game(Opts::default());
    let t = setup_features(mem, None, &[Feature::Unity]);
    t.attach().await;
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert!(
        !st["features"]
            .as_array()
            .unwrap()
            .contains(&json!("unrandomizer"))
    );
    let (s, _) = t.call("GET", "/api/unrandomizer", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}
