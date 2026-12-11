//! Optional features: `--disable`, the data folder and the `debugger` cargo feature.

use super::*;

/// A route of each feature, with a request that its handler answers with something
/// other than 404 once a process is attached.
const ROUTES: &[(&[Feature], &str, &str)] = &[
    (&[Feature::Memory], "GET", "/api/memory?address=0x10000"),
    (
        &[Feature::Memory],
        "GET",
        "/api/memory/disasm?address=0x10000",
    ),
    (
        &[Feature::Memory],
        "GET",
        "/api/memory/struct?address=0x10000",
    ),
    (&[Feature::Memory], "GET", "/api/structs"),
    (&[Feature::Memory], "PUT", "/api/structs/s"),
    (&[Feature::Pointers], "GET", "/api/pointers"),
    (&[Feature::Pointers], "GET", "/api/pointers/targets"),
    (&[Feature::Pointers], "POST", "/api/pointer-tabs"),
    (&[Feature::Files], "GET", "/api/files/watch"),
    (&[Feature::Files], "GET", "/api/files/scans"),
    (&[Feature::Files], "PUT", "/api/files/scans/x/content"),
    (&[Feature::Files], "POST", "/api/ct/import"),
    (&[Feature::Files], "GET", "/api/ct/export"),
    (&[Feature::Files], "GET", "/api/ct/scripts"),
    (&[Feature::Files], "GET", "/api/notes"),
    // Opt-in (`--repo`), so off in these tests; `tests/knowledge.rs` covers it on.
    (&[Feature::Repo], "GET", "/api/repo"),
    (
        &[Feature::Files, Feature::Pointers],
        "GET",
        "/api/files/pointers",
    ),
    (
        &[Feature::Files, Feature::Pointers],
        "POST",
        "/api/pointers/compare",
    ),
    (&[Feature::Scripts], "GET", "/api/scripts"),
    (
        &[Feature::Scripts],
        "GET",
        "/api/scripts/template?address=0x1000",
    ),
    // `GET /api/scripts/{name}/code` answers 404 until the script is enabled; the
    // scripts tests cover it.
    (&[Feature::Speedhack], "GET", "/api/speedhack"),
    (&[Feature::Speedhack], "DELETE", "/api/speedhack"),
    (&[Feature::Unrandomizer], "GET", "/api/unrandomizer"),
    (&[Feature::Unrandomizer], "PUT", "/api/unrandomizer"),
    (
        &[Feature::Unrandomizer],
        "POST",
        "/api/unrandomizer/System.Random%3A%3AInternalSample()/install",
    ),
    (&[Feature::Trace], "GET", "/api/trace"),
    (&[Feature::Catchers], "POST", "/api/vars/obj/install"),
    // `GET /api/vars/{name}/hook` answers 404 until a hook is installed; the catcher
    // test in `tests.rs` covers it.
    (&[Feature::Unity], "GET", "/api/unity"),
    (&[Feature::Unity], "GET", "/api/unity/classes"),
    (&[Feature::Unity], "GET", "/api/unity/classes/0"),
    (&[Feature::Unity], "GET", "/api/unity/dict"),
    (&[Feature::Unity], "POST", "/api/unity/dict"),
    (&[Feature::Unity], "GET", "/api/unity/browse"),
    (&[Feature::Unity], "GET", "/api/unity/owners"),
    (&[Feature::Unity], "POST", "/api/unity/browse"),
    (&[Feature::Unity], "POST", "/api/unity/list"),
    (&[Feature::Unity], "GET", "/api/unity/assets"),
    (&[Feature::Unity], "GET", "/api/unity/assets/kinds"),
    (&[Feature::Unity], "GET", "/api/unity/copies"),
    (&[Feature::Unity], "GET", "/api/unity/instances?class=0"),
    (&[Feature::Unity], "GET", "/api/unity/presets"),
    (&[Feature::Unity], "PUT", "/api/unity/presets/p"),
    (&[Feature::Unity], "POST", "/api/unity/presets/p/apply"),
    (&[Feature::Unity], "GET", "/api/unity/presets/p/run"),
];

/// Every feature this build has.
fn built() -> Features {
    Features::new(&[], true)
}

async fn check_routes(t: &T, disabled: &[Feature]) {
    for &(needs, method, path) in ROUTES {
        let on = built().has_all(needs) && !needs.iter().any(|f| disabled.contains(f));
        let (s, v) = t.call(method, path, None).await;
        assert_eq!(s == StatusCode::NOT_FOUND, !on, "{method} {path}: {s} {v}");
    }
}

#[tokio::test]
async fn features_follow_the_build_and_the_data_folder() {
    let expect: &[&str] = if cfg!(feature = "debugger") {
        &[
            "memory",
            "pointers",
            "files",
            "trace",
            "catchers",
            "scripts",
            "speedhack",
            "unrandomizer",
            "unity",
            "quantum",
        ]
    } else {
        &["memory", "pointers", "files", "unity", "quantum"]
    };
    let dir = TempDir::new("features");
    let t = setup_data(FakeMemory::new(), Some(dir.to_path_buf()));
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["features"], json!(expect));
    assert_eq!(st["pointers"].as_array().unwrap().len(), 1);

    // Without --data there is no files feature.
    let t = setup();
    let (_, st) = t.call("GET", "/api/status", None).await;
    let no_files: Vec<&str> = expect.iter().copied().filter(|f| *f != "files").collect();
    assert_eq!(st["features"], json!(no_files));
    t.attach().await;
    check_routes(&t, &[Feature::Files]).await;
}

#[tokio::test]
async fn every_feature_on_answers_its_routes() {
    let dir = TempDir::new("features-on");
    let t = setup_data(
        FakeMemory::new().with_region(BASE, vec![0; 0x1000]),
        Some(dir.to_path_buf()),
    );
    t.attach().await;
    check_routes(&t, &[]).await;
}

#[tokio::test]
async fn disabled_features_have_no_routes_nor_status_fields() {
    let dir = TempDir::new("features-off");
    let t = setup_features(
        FakeMemory::new().with_region(BASE, vec![0; 0x1000]),
        Some(dir.to_path_buf()),
        &Feature::ALL,
    );
    t.attach().await;
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["features"], json!([]));
    let st = st.as_object().unwrap();
    assert!(!st.contains_key("pointers"));
    assert_eq!(st["job"], Value::Null);
    check_routes(&t, &Feature::ALL).await;

    // Pointer lists need both files and pointers.
    let t = setup_features(
        FakeMemory::new(),
        Some(dir.to_path_buf()),
        &[Feature::Pointers],
    );
    t.attach().await;
    check_routes(&t, &[Feature::Pointers]).await;
}

#[tokio::test]
async fn catcher_definitions_stay_without_the_catchers_feature() {
    let t = setup_features(FakeMemory::new(), None, &[Feature::Catchers]);
    t.attach().await;
    let (s, v) = t
        .call(
            "PUT",
            "/api/vars/obj",
            Some(json!({"catch": {"code": "Game.exe+0x200", "register": "rax"}})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let (_, v) = t.call("GET", "/api/vars", None).await;
    assert_eq!(
        v[0]["catch"],
        json!({"code": "Game.exe+0x200", "register": "rax", "installed": false})
    );
    let (s, _) = t.call("POST", "/api/vars/obj/install", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // Nothing was installed, so detaching has nothing to put back.
    let (s, _) = t.call("POST", "/api/detach", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
}
