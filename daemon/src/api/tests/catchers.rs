//! Pointer catchers.

use super::*;

#[cfg(feature = "debugger")]
#[tokio::test]
async fn conditional_catcher() {
    const PAGE: u64 = 0x40000;
    let mut image = pe_image(0x1000, &[]);
    image[0x200..0x206].copy_from_slice(&[0x89, 0x68, 0x44, 0x89, 0xd8, 0xc3]);
    let t = setup_with(
        FakeMemory::new()
            .with_file(0x1000, image, "/games/Game.exe")
            .with_spare_page(PAGE),
    );
    t.attach().await;
    let put = |when: Value, register: &str| json!({"catch": {"code": "Game.exe+0x200", "register": register, "when": when}});
    for (what, reg) in [
        ("rsp", "rax"),
        ("[rsp+3]", "rax"),
        ("[rbp+8]", "rax"),
        ("[rsp+0x2000]", "rax"),
        ("rcx", "rsp"),
    ] {
        let (s, _) = t
            .call(
                "PUT",
                "/api/vars/obj",
                Some(put(json!({"what": what, "value": "0x1"}), reg)),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{what} {reg}");
    }
    // Only when called from Game.exe+0x300: the return address at [rsp+8].
    let when = json!({"what": "[rsp+0x8]", "value": "Game.exe+0x300"});
    let (s, _) = t
        .call("PUT", "/api/vars/obj", Some(put(when.clone(), "rax")))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, v) = t.call("GET", "/api/vars", None).await;
    assert_eq!(v[0]["catch"]["when"], when);
    let (s, v) = t.call("POST", "/api/vars/obj/install", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let (_, v) = t.call("GET", "/api/vars/obj/hook", None).await;
    let stub: Vec<&str> = v["stub"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["text"].as_str().unwrap())
        .collect();
    assert_eq!(
        stub[..5],
        [
            "lea rsp,[rsp-80h]",
            "pushfq",
            "push rcx",
            "mov rcx,1300h",
            "cmp [rsp+98h],rcx"
        ]
    );
}

#[cfg(feature = "debugger")]
#[tokio::test]
async fn catcher_refusals() {
    const PAGE: u64 = 0x40000;
    let mut image = pe_image(0x1000, &[]);
    // A system call among the bytes a hook would move, and movable code after it.
    image[0x200..0x206].copy_from_slice(&[0x89, 0x68, 0x44, 0x0f, 0x05, 0xc3]);
    image[0x300..0x306].copy_from_slice(&[0x89, 0x68, 0x44, 0x89, 0xd8, 0xc3]);
    let t = setup_with(
        FakeMemory::new()
            .with_file(0x1000, image, "/games/Game.exe")
            .with_spare_page(PAGE),
    );
    t.attach().await;
    let define = |code: &'static str| Some(json!({"catch": {"code": code, "register": "rax"}}));
    t.call("PUT", "/api/vars/obj", define("Game.exe+0x200"))
        .await;
    let (s, v) = t.call("POST", "/api/vars/obj/install", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("system call"), "{v}");
    // A job holds ptrace, but redefining a catcher that is not installed needs none.
    let body = json!({"address": "0x1300", "kind": "write", "seconds": 10});
    let (s, _) = t.call("POST", "/api/trace", Some(body)).await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let (s, v) = t
        .call("PUT", "/api/vars/obj", define("Game.exe+0x201"))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    t.call("POST", "/api/stop", None).await;
    t.wait_idle().await;
    // The refusal took no page: the only spare one is still there for the next install.
    t.call("PUT", "/api/vars/obj", define("Game.exe+0x300"))
        .await;
    let (s, v) = t.call("POST", "/api/vars/obj/install", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");

    // Paused by the user: taking the hook out (or redefining it) waits for Resume.
    t.call("POST", "/api/pause", Some(json!({"paused": true})))
        .await;
    let (s, _) = t.call("POST", "/api/vars/obj/uninstall", None).await;
    assert_eq!(s, StatusCode::CONFLICT);
    // Asking to install what is installed needs no ptrace: answered while paused too.
    let (s, _) = t.call("POST", "/api/vars/obj/install", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = t
        .call("PUT", "/api/vars/obj", define("Game.exe+0x200"))
        .await;
    assert_eq!(s, StatusCode::CONFLICT);
    t.call("POST", "/api/pause", Some(json!({"paused": false})))
        .await;
    let (s, _) = t.call("POST", "/api/vars/obj/uninstall", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    // A 32-bit game: the 64-bit stub would crash it.
    let mut image = pe_image(0x1000, &[]);
    image[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
    image[0x80..0x84].copy_from_slice(b"PE\0\0");
    image[0x84..0x86].copy_from_slice(&0x14cu16.to_le_bytes());
    image[0x300..0x306].copy_from_slice(&[0x89, 0x68, 0x44, 0x89, 0xd8, 0xc3]);
    let t = setup_with(
        FakeMemory::new()
            .with_file(0x1000, image, "/games/Game.exe")
            .with_spare_page(PAGE),
    );
    t.attach().await;
    t.call("PUT", "/api/vars/obj", define("Game.exe+0x300"))
        .await;
    let (s, v) = t.call("POST", "/api/vars/obj/install", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("64-bit"), "{v}");
}

#[cfg(feature = "debugger")]
#[tokio::test]
async fn pointer_catcher_hooks_and_restores_the_code() {
    // Game.exe+0x200 holds `mov [rax+44h],ebp; mov eax,ebx; ret`; the object is on the heap.
    const HEAP: u64 = 0x20000;
    const PAGE: u64 = 0x40000;
    let code = [0x89, 0x68, 0x44, 0x89, 0xd8, 0xc3];
    let mut image = pe_image(0x1000, &[]);
    image[0x200..0x206].copy_from_slice(&code);
    let heap = heap(0x1000, &[(0x44, 9700)]);
    let dir = TempDir::new("catch");
    let t = setup_data(
        FakeMemory::new()
            .with_file(0x1000, image, "/games/Game.exe")
            .with_region(HEAP, heap)
            .with_spare_page(PAGE)
            .with_spare_page(PAGE + 0x1000)
            .with_spare_page(PAGE + 0x2000),
        Some(dir.to_path_buf()),
    );
    t.attach().await;
    let read = |a: u64, n: usize| {
        let mut b = vec![0u8; n];
        t.mem.read_at(a, &mut b);
        b
    };

    let (s, _) = t
        .call(
            "PUT",
            "/api/vars/obj",
            Some(json!({"catch": {"code": "Game.exe+0x200", "register": "eax"}})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "64-bit registers only");
    let (s, _) = t
        .call(
            "PUT",
            "/api/vars/obj",
            Some(json!({"catch": {"code": "Game.exe+0x200", "register": "rax"}})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    t.call(
        "POST",
        "/api/watch",
        Some(json!({"base": "$obj+0x44", "type": "int32", "label": "shells"})),
    )
    .await;
    let (_, v) = t.call("GET", "/api/vars", None).await;
    assert_eq!(
        v[0]["catch"],
        json!({"code": "Game.exe+0x200", "register": "rax", "installed": false})
    );
    assert_eq!(v[0]["address"], Value::Null);

    let (s, _) = t.call("POST", "/api/vars/obj/install", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let patched = read(0x1200, 5);
    assert_eq!(patched[0], 0xe9, "a jmp to the stub");
    let rel = i32::from_le_bytes(patched[1..5].try_into().unwrap());
    assert_eq!(0x1205 + rel as i64, (PAGE + 0x40) as i64);
    // Nothing caught yet: the slot is 0, so the variable does not resolve.
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(w[0]["address"], Value::Null);
    // As if the hook ran with rax = the object.
    t.mem.write_at(PAGE, &HEAP.to_le_bytes()).unwrap();
    let (_, w) = t.call("GET", "/api/watch", None).await;
    assert_eq!(
        (&w[0]["address"], &w[0]["value"]),
        (&json!("0x20044"), &json!("9700"))
    );
    let (_, v) = t.call("GET", "/api/vars", None).await;
    assert_eq!(v[0]["catch"]["installed"], true);
    // The polled list leaves the hook's code out; it has a route of its own.
    assert!(v[0]["catch"].get("hook").is_none());
    let (_, hook) = t.call("GET", "/api/vars/obj/hook", None).await;
    assert_eq!(hook["slot"], format!("0x{PAGE:x}"));
    assert_eq!(hook["original"][0]["address"], "0x1200");
    assert_eq!(hook["original"][0]["static"], "Game.exe+0x200");
    assert_eq!(hook["patch"][0]["target"], format!("0x{:x}", PAGE + 0x40));
    assert_eq!(
        hook["patch"][0]["bytes"].as_str().unwrap().len(),
        14,
        "e9 + rel32"
    );
    assert!(
        hook["patch"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("jmp")
    );
    assert_eq!(hook["stub"][0]["text"], format!("mov [{PAGE:X}h],rax"));

    // Saved with the list as a definition; loading does not install it.
    t.call("POST", "/api/files/watch", Some(json!({"name": "c"})))
        .await;
    let (s, _) = t.call("POST", "/api/vars/obj/uninstall", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(read(0x1200, 6), code, "the original bytes are back");
    let (s, v) = t.call("GET", "/api/vars/obj/hook", None).await;
    assert_eq!(
        (s, &v["code"]),
        (StatusCode::NOT_FOUND, &json!("not_found"))
    );
    t.call("POST", "/api/files/watch/load", Some(json!({"name": "c"})))
        .await;
    let (_, v) = t.call("GET", "/api/vars", None).await;
    assert_eq!(v[0]["catch"]["installed"], false);
    assert_eq!(v[0]["catch"]["code"], "Game.exe+0x200");

    // Paused with a hook in, loading is refused before any catcher is dropped.
    t.call(
        "PUT",
        "/api/vars/aaa",
        Some(json!({"catch": {"code": "Game.exe+0x300", "register": "rax"}})),
    )
    .await;
    t.call("POST", "/api/vars/obj/install", None).await;
    t.call("POST", "/api/pause", Some(json!({"paused": true})))
        .await;
    let (s, v) = t
        .call("POST", "/api/files/watch/load", Some(json!({"name": "c"})))
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    let (_, v) = t.call("GET", "/api/vars", None).await;
    assert_eq!(v.as_array().unwrap().len(), 2, "{v}");
    t.call("POST", "/api/pause", Some(json!({"paused": false})))
        .await;
    t.call("DELETE", "/api/vars/aaa", None).await;

    // Detach restores the code too.
    t.call("POST", "/api/vars/obj/install", None).await;
    assert_eq!(read(0x1200, 1), [0xe9]);
    t.call("POST", "/api/detach", None).await;
    assert_eq!(read(0x1200, 6), code);

    // And so does dowserd stopping (SIGTERM), also while a game is paused.
    t.attach().await;
    t.call(
        "PUT",
        "/api/vars/obj",
        Some(json!({"catch": {"code": "Game.exe+0x200", "register": "rax"}})),
    )
    .await;
    t.call("POST", "/api/vars/obj/install", None).await;
    t.call("POST", "/api/pause", Some(json!({"paused": true})))
        .await;
    assert_eq!(read(0x1200, 1), [0xe9]);
    let e = t.engine.clone();
    tokio::task::spawn_blocking(move || e.shutdown())
        .await
        .unwrap();
    assert_eq!(read(0x1200, 6), code);
    assert!(!t.mem.is_paused());
}

#[cfg(feature = "debugger")]
#[tokio::test]
async fn find_what_writes_names_code_a_hook_moved() {
    use crate::regs::Regs;
    use crate::trace::RawHit;
    const HEAP: u64 = 0x20000;
    const PAGE: u64 = 0x40000;
    // Game.exe+0x200: `mov [rax+44h],ebp; mov eax,ebx; ret`, both moved by the hook.
    let mut image = pe_image(0x1000, &[]);
    image[0x200..0x206].copy_from_slice(&[0x89, 0x68, 0x44, 0x89, 0xd8, 0xc3]);
    let t = setup_with(
        FakeMemory::new()
            .with_file(0x1000, image, "/games/Game.exe")
            .with_region(HEAP, heap(0x1000, &[]))
            .with_spare_page(PAGE),
    );
    t.attach().await;
    t.call(
        "PUT",
        "/api/vars/obj",
        Some(json!({"catch": {"code": "Game.exe+0x200", "register": "rax"}})),
    )
    .await;
    let (s, _) = t.call("POST", "/api/vars/obj/install", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, hook) = t.call("GET", "/api/vars/obj/hook", None).await;
    // The stub: the store, the two moved instructions, the jump back.
    let stub = hook["stub"].as_array().unwrap();
    assert_eq!(stub[1]["text"], "mov [rax+44h],ebp", "{hook}");
    let moved = u64::from_str_radix(
        stub[1]["address"]
            .as_str()
            .unwrap()
            .trim_start_matches("0x"),
        16,
    )
    .unwrap();
    let mut regs = Regs {
        rip: moved + 3,
        ..Regs::default()
    };
    regs.gpr[0] = HEAP;
    t.mem.set_watch_hits(vec![RawHit { tid: 7, regs }]);
    let body = json!({"address": "0x20044", "kind": "write", "seconds": 1});
    let (s, v) = t.call("POST", "/api/trace", Some(body)).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let mut v = Value::Null;
    for _ in 0..300 {
        (_, v) = t.call("GET", "/api/trace", None).await;
        if v["running"] == false {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let it = &v["items"][0];
    assert_eq!(it["instruction"], "mov [rax+44h],ebp", "{v}");
    assert_eq!(
        it["moved"],
        json!({"var": "obj", "address": "0x1200", "static": "Game.exe+0x200"})
    );
}

#[cfg(feature = "debugger")]
#[tokio::test]
async fn hooks_side_by_side() {
    const PAGE: u64 = 0x40000;
    // Two movable runs of 5 bytes, one right after the other.
    let mut image = pe_image(0x1000, &[]);
    image[0x300..0x30b].copy_from_slice(&[
        0x89, 0x68, 0x44, 0x89, 0xd8, 0x89, 0x68, 0x44, 0x89, 0xd8, 0xc3,
    ]);
    let t = setup_with(
        FakeMemory::new()
            .with_file(0x1000, image, "/games/Game.exe")
            .with_spare_page(PAGE)
            .with_spare_page(PAGE + 0x1000),
    );
    t.attach().await;
    let define = |code: &'static str| Some(json!({"catch": {"code": code, "register": "rax"}}));
    t.call("PUT", "/api/vars/b", define("Game.exe+0x305")).await;
    let (s, v) = t.call("POST", "/api/vars/b/install", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    // The bytes a hook takes are checked, not the most it could take.
    t.call("PUT", "/api/vars/a", define("Game.exe+0x300")).await;
    let (s, v) = t.call("POST", "/api/vars/a/install", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    // Over the other's patch: named as such.
    t.call("PUT", "/api/vars/c", define("Game.exe+0x303")).await;
    let (s, v) = t.call("POST", "/api/vars/c/install", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(
        v["error"].as_str().unwrap().contains("already hooks"),
        "{v}"
    );
}
