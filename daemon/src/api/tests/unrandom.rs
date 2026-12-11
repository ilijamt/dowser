//! The unrandomizer: targets found by name, hooks in and out, the value, release.

use super::*;
use crate::il2cpp::fake_random::{self, CODE, INTERNAL_SAMPLE, Opts, RANGE_INT, VALUE};
use crate::modules::exports::build::{Def, elf, pe};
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
    let stub = unrandom::stub(Shape::IntRange, Conv::Win64, false, page).unwrap();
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
    // Asking for what already is needs no ptrace: answered while paused too.
    let (s, _) = t.call("POST", &url(RANGE, "install"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = t
        .call(
            "POST",
            &url("UnityEngine.Random::get_value()", "uninstall"),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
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
    let stub = unrandom::stub(Shape::IntRange, Conv::SysV, false, PAGES).unwrap();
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

fn ids(v: &Value) -> Vec<&str> {
    v["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect()
}

fn target<'a>(v: &'a Value, id: &str) -> &'a Value {
    v["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .unwrap()
}

#[tokio::test]
async fn quantum_rng_session() {
    let o = Opts {
        quantum: true,
        ..Opts::default()
    };
    let t = game(o, 2);
    t.attach().await;
    let (s, v) = t.call("GET", "/api/unrandomizer", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    const NEXT_FP: &str = "Photon.Deterministic.RNGSession::Next(FP,FP)";
    assert_eq!(
        ids(&v)[5..],
        [
            "Photon.Deterministic.RNGSession::Next(int,int)",
            NEXT_FP,
            "Photon.Deterministic.RNGSession::Next()",
            "Photon.Deterministic.RNGSession::NextFP()",
            "Photon.Deterministic.RNGSession::NextUnbiased(uint)",
        ],
        "only the methods the game has; not the static NextSplitMix64"
    );
    let fp = target(&v, NEXT_FP);
    assert_eq!(
        (&fp["kind"], &fp["static"]),
        (&json!("quantum"), &json!("GameAssembly.dll+0x19c0"))
    );
    assert!(
        target(&v, "Photon.Deterministic.RNGSession::NextFP()")["error"]
            .as_str()
            .unwrap()
            .contains("the same function as RNGSession.Next()"),
        "{v}"
    );

    let (s, v) = t.call("POST", &url(NEXT_FP, "install"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let stub = unrandom::stub(
        Shape::FpSwapped { inclusive: false },
        Conv::Win64,
        true,
        PAGES,
    )
    .unwrap();
    assert_eq!(bytes(&t, PAGES + STUB, stub.len()), stub);
    assert_eq!(bytes(&t, fake_random::RNG_NEXT_FP, 1), [0xe9]);
    let (s, _) = t.call("POST", &url(NEXT_FP, "uninstall"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(bytes(&t, fake_random::RNG_NEXT_FP, 6), CODE);

    // Without the quantum feature its targets are not offered.
    let (mem, _) = fake_random::game(o);
    let t = setup_features(mem, None, &[Feature::Quantum]);
    t.attach().await;
    let (_, v) = t.call("GET", "/api/unrandomizer", None).await;
    assert_eq!(ids(&v).len(), 5, "{v}");
    let (s, _) = t.call("POST", &url(NEXT_FP, "install"), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

const UCRT: u64 = 0x10_0000;
const APIMS: u64 = 0x20_0000;
const MSVCRT: u64 = 0x30_0000;
const LIBC: u64 = 0x40_0000;
const CRT_PAGE: u64 = 0x50_0000;

/// `libc.so.6` with `rand` at 0x600 and `random` at 0x640.
fn libc() -> Vec<u8> {
    let mut libc = elf(&[("rand", 0x600), ("random", 0x640)], true, None);
    libc[0x600..0x606].copy_from_slice(&CODE);
    libc[0x640..0x646].copy_from_slice(&CODE);
    libc
}

#[tokio::test]
async fn crt_rand_in_a_proton_game() {
    let mut ucrt = pe(0x3000, &[("rand", Def::Code(0x2000))]);
    ucrt[0x2000..0x2006].copy_from_slice(&CODE);
    let apims = pe(0x3000, &[("rand", Def::Forward("ucrtbase.rand"))]);
    let mut msvcrt = pe(0x3000, &[("rand", Def::Code(0x2000))]);
    msvcrt[0x2000..0x2006].copy_from_slice(&CODE);
    let t = setup_with(
        FakeMemory::new()
            .with_file(0x1000, pe(0x3000, &[]), "/games/Game.exe")
            .with_file(UCRT, ucrt, "/wine/system32/ucrtbase.dll")
            .executable()
            .with_file(
                APIMS,
                apims,
                "/wine/system32/api-ms-win-crt-utility-l1-1-0.dll",
            )
            .executable()
            .with_file(MSVCRT, msvcrt, "/wine/system32/msvcrt.dll")
            .executable()
            .with_file(LIBC, libc(), "/usr/lib/libc.so.6")
            .executable()
            .with_spare_page(CRT_PAGE),
    );
    t.attach().await;
    let (s, v) = t.call("GET", "/api/unrandomizer", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(
        v["unityError"]
            .as_str()
            .unwrap()
            .contains("not a Unity IL2CPP game"),
        "{v}"
    );
    // Wine's libc.so.6 is never offered in a Windows game.
    assert_eq!(
        ids(&v),
        [
            "ucrtbase.dll!rand",
            "api-ms-win-crt-utility-l1-1-0.dll!rand",
            "msvcrt.dll!rand",
        ]
    );
    const UCRT_RAND: &str = "ucrtbase.dll!rand";
    assert_eq!(
        target(&v, UCRT_RAND),
        &json!({"id": UCRT_RAND, "kind": "crt", "name": "rand (ucrtbase.dll)",
                "range": "an int in [0, 32767]", "address": "0x102000",
                "static": "ucrtbase.dll+0x2000", "installed": false, "calls": 0})
    );
    assert!(
        target(&v, "api-ms-win-crt-utility-l1-1-0.dll!rand")["error"]
            .as_str()
            .unwrap()
            .contains("the same function as rand (ucrtbase.dll)"),
        "{v}"
    );
    let (s, _) = t
        .call("POST", &url("libc.so.6!rand", "install"), None)
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    let (s, v) = t.call("POST", &url(UCRT_RAND, "install"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let stub = unrandom::stub(Shape::Rand { max: 0x7fff }, Conv::Win64, false, CRT_PAGE).unwrap();
    assert_eq!(bytes(&t, CRT_PAGE + STUB, stub.len()), stub);
    assert_eq!(bytes(&t, UCRT + 0x2000, 1), [0xe9]);
    let (_, v) = t.call("GET", "/api/unrandomizer", None).await;
    assert_eq!(target(&v, UCRT_RAND)["installed"], true);
    let (s, _) = t.call("POST", &url(UCRT_RAND, "uninstall"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(bytes(&t, UCRT + 0x2000, 6), CODE);
}

#[tokio::test]
async fn crt_random_in_a_native_game_without_unity() {
    let t = setup_features(
        FakeMemory::new()
            .with_file(0x1000, vec![0x7f, b'E', b'L', b'F'], "/games/game")
            .with_file(LIBC, libc(), "/usr/lib/libc.so.6")
            .executable()
            .with_spare_page(CRT_PAGE),
        None,
        &[Feature::Unity],
    );
    t.attach().await;
    let (s, v) = t.call("GET", "/api/unrandomizer", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(ids(&v), ["libc.so.6!random", "libc.so.6!rand"]);
    assert!(
        v["unityError"]
            .as_str()
            .unwrap()
            .contains("unity feature is off"),
        "{v}"
    );
    let (s, v) = t
        .call("POST", &url("libc.so.6!random", "install"), None)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let stub = unrandom::stub(
        Shape::Rand { max: 0x7fff_ffff },
        Conv::SysV,
        false,
        CRT_PAGE,
    )
    .unwrap();
    assert_eq!(bytes(&t, CRT_PAGE + STUB, stub.len()), stub);
    assert_eq!(bytes(&t, LIBC + 0x640, 1), [0xe9]);
    // Unity targets name the reason.
    let (s, v) = t.call("POST", &url(RANGE, "install"), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(
        v["error"]
            .as_str()
            .unwrap()
            .contains("unity feature is off"),
        "{v}"
    );
}
