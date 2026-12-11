//! The speedhack, against fake Windows DLLs whose export tables name the time functions.

use super::*;
use crate::modules::exports::build::{Def, pe};
use crate::speedhack::{self as sh, GEN, ONE, SPEED};

const NTDLL: u64 = 0x10_0000;
const KERNELBASE: u64 = 0x20_0000;
const KERNEL32: u64 = 0x30_0000;
const PAGE: u64 = 0x40_0000;

/// `mov [rsp+8],rbx; mov eax,1; ret`: five bytes a hook can move, then more.
const PLAIN: [u8; 11] = [0x48, 0x89, 0x5c, 0x24, 0x08, 0xb8, 1, 0, 0, 0, 0xc3];

/// `rip`-relative displacement from the end of an instruction at `next` to `to`.
fn rel(next: u64, to: u64) -> [u8; 4] {
    ((to as i64 - next as i64) as i32).to_le_bytes()
}

/// ntdll's RtlQueryPerformanceCounter; kernelbase's QueryPerformanceCounter calling it
/// through an import slot, GetTickCount64 and GetTickCount; kernel32 forwarding and
/// thunking to kernelbase. No winmm.
fn windows(game: Vec<u8>) -> FakeMemory {
    let mut ntdll = pe(0x3000, &[("RtlQueryPerformanceCounter", Def::Code(0x2000))]);
    ntdll[0x2000..0x2000 + PLAIN.len()].copy_from_slice(&PLAIN);

    let mut kb = pe(
        0x3000,
        &[
            ("GetTickCount", Def::Code(0x2300)),
            ("GetTickCount64", Def::Code(0x2200)),
            ("QueryPerformanceCounter", Def::Code(0x2000)),
        ],
    );
    // sub rsp,28h; call [rip+slot]; add rsp,28h; ret
    let qpc = KERNELBASE + 0x2000;
    let mut code = vec![0x48, 0x83, 0xec, 0x28, 0xff, 0x15];
    code.extend(rel(qpc + 10, KERNELBASE + 0x2100));
    code.extend([0x48, 0x83, 0xc4, 0x28, 0xc3]);
    kb[0x2000..0x2000 + code.len()].copy_from_slice(&code);
    kb[0x2100..0x2108].copy_from_slice(&(NTDLL + 0x2000).to_le_bytes());
    kb[0x2200..0x2200 + PLAIN.len()].copy_from_slice(&PLAIN);
    kb[0x2300..0x2300 + PLAIN.len()].copy_from_slice(&PLAIN);

    let mut k32 = pe(
        0x3000,
        &[
            ("GetTickCount", Def::Forward("kernelbase.GetTickCount")),
            ("GetTickCount64", Def::Code(0x2000)),
            (
                "QueryPerformanceCounter",
                Def::Forward("KERNELBASE.QueryPerformanceCounter"),
            ),
        ],
    );
    // jmp [rip+slot], the slot holding kernelbase's GetTickCount64.
    k32[0x2000..0x2002].copy_from_slice(&[0xff, 0x25]);
    k32[0x2002..0x2006].copy_from_slice(&rel(KERNEL32 + 0x2006, KERNEL32 + 0x2100));
    k32[0x2100..0x2108].copy_from_slice(&(KERNELBASE + 0x2200).to_le_bytes());

    FakeMemory::new()
        .with_file(0x1000, game, "/games/Game.exe")
        .with_file(NTDLL, ntdll, "/wine/system32/ntdll.dll")
        .executable()
        .with_file(KERNELBASE, kb, "/wine/system32/kernelbase.dll")
        .executable()
        .with_file(KERNEL32, k32, "/wine/system32/kernel32.dll")
        .executable()
        .with_spare_page(PAGE)
}

fn read_u64(t: &T, at: u64) -> u64 {
    let mut b = [0u8; 8];
    t.mem.read_at(at, &mut b);
    u64::from_le_bytes(b)
}

fn first_byte(t: &T, at: u64) -> u8 {
    let mut b = [0u8; 1];
    t.mem.read_at(at, &mut b);
    b[0]
}

/// Line `i` as if its clock had run at speed 2 for a while: ahead of real time.
fn run_ahead(t: &T, i: usize) {
    let mut line = vec![0u8; 0x30];
    line[sh::L_GEN as usize..][..8].copy_from_slice(&1u64.to_le_bytes());
    line[sh::L_SPEED as usize..][..8].copy_from_slice(&(2 * ONE).to_le_bytes());
    line[sh::BASE_REAL as usize..][..8].copy_from_slice(&100u64.to_le_bytes());
    line[sh::BASE_FAKE as usize..][..8].copy_from_slice(&200u64.to_le_bytes());
    t.mem.write_at(sh::line_at(PAGE, i), &line).unwrap();
}

#[tokio::test]
async fn speedhack_hooks_changes_speed_and_comes_out() {
    let t = setup_with(windows(pe_image(0x1000, &[])));
    t.attach().await;
    let (s, v) = t.call("GET", "/api/speedhack", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["installed"], json!(false));
    assert_eq!(v["unsupported"], Value::Null);
    let hooks: Vec<&str> = v["hooks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["function"].as_str().unwrap())
        .collect();
    assert_eq!(
        hooks,
        [
            "RtlQueryPerformanceCounter",
            "GetTickCount64",
            "GetTickCount"
        ]
    );
    assert_eq!(
        v["hooks"][1]["exports"],
        json!([
            "kernelbase.dll!GetTickCount64",
            "kernel32.dll!GetTickCount64"
        ])
    );
    assert_eq!(v["hooks"][0]["static"], json!("ntdll.dll+0x2000"));
    // kernelbase's QueryPerformanceCounter calls ntdll's: hooking both would scale twice.
    assert_eq!(
        v["covered"],
        json!([{"function": "QueryPerformanceCounter", "module": "kernelbase.dll", "via": "RtlQueryPerformanceCounter"}])
    );
    assert_eq!(v["missing"], json!(["winmm.dll!timeGetTime"]));

    for bad in [0.05, 11.0] {
        let (s, _) = t
            .call("PUT", "/api/speedhack", Some(json!({"speed": bad})))
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (s, v) = t
        .call("PUT", "/api/speedhack", Some(json!({"speed": 2})))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["installed"], json!(true));
    assert_eq!(v["speed"], json!(2.0));
    assert!(
        v["hooks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h["installed"] == json!(true))
    );
    for at in [NTDLL + 0x2000, KERNELBASE + 0x2200, KERNELBASE + 0x2300] {
        assert_eq!(first_byte(&t, at), 0xe9, "{at:x}");
    }
    // Not the covered one.
    assert_eq!(first_byte(&t, KERNELBASE + 0x2000), 0x48);
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["speedhack"], json!({"speed": 2.0}));

    // Another speed is two writes to the page, not another patch.
    let patched = read_u64(&t, NTDLL + 0x2000);
    let (s, _) = t
        .call("PUT", "/api/speedhack", Some(json!({"speed": 0.5})))
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(read_u64(&t, PAGE + SPEED), ONE / 2);
    assert_eq!(read_u64(&t, PAGE + GEN), 2);
    assert_eq!(read_u64(&t, NTDLL + 0x2000), patched);

    // Paused: changing the speed is still a write; taking the hooks out waits.
    t.call("POST", "/api/pause", Some(json!({"paused": true})))
        .await;
    let (s, _) = t
        .call("PUT", "/api/speedhack", Some(json!({"speed": 3})))
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = t.call("DELETE", "/api/speedhack", None).await;
    assert_eq!(s, StatusCode::CONFLICT);
    t.call("POST", "/api/pause", Some(json!({"paused": false})))
        .await;

    // No clock ran (the fake runs no code), so none is ahead: the bytes go back.
    let (s, v) = t.call("DELETE", "/api/speedhack", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    for at in [NTDLL + 0x2000, KERNELBASE + 0x2200, KERNELBASE + 0x2300] {
        let mut b = [0u8; 11];
        t.mem.read_at(at, &mut b);
        assert_eq!(b, PLAIN, "{at:x}");
    }
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert!(st.get("speedhack").is_none(), "{st}");
    let (_, v) = t.call("GET", "/api/speedhack", None).await;
    assert_eq!(v["installed"], json!(false));
}

#[tokio::test]
async fn hooks_stay_while_a_clock_is_ahead_and_attach_takes_them_over() {
    let t = setup_with(windows(pe_image(0x1000, &[])));
    t.attach().await;
    let (s, v) = t
        .call("PUT", "/api/speedhack", Some(json!({"speed": 2})))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    run_ahead(&t, 1);
    let (s, v) = t.call("DELETE", "/api/speedhack", None).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(v["error"].as_str().unwrap().contains("ahead"), "{v}");
    // Back to speed 1, the hooks in.
    assert_eq!(read_u64(&t, PAGE + SPEED), ONE);
    assert_eq!(first_byte(&t, NTDLL + 0x2000), 0xe9);
    let (_, v) = t.call("GET", "/api/speedhack", None).await;
    assert_eq!(
        (v["speed"].clone(), v["ahead"].clone()),
        (json!(1.0), json!(true))
    );

    // Detach leaves them; the next attach takes them over from the page.
    let (s, _) = t.call("POST", "/api/detach", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(first_byte(&t, NTDLL + 0x2000), 0xe9);
    t.attach().await;
    // Taken over before anything else may patch there, without asking the speedhack first.
    let catch = json!({"catch": {"code": "ntdll.dll+0x2000", "register": "rbx"}});
    t.call("PUT", "/api/vars/obj", Some(catch)).await;
    let (s, v) = t.call("POST", "/api/vars/obj/install", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("speedhack"), "{v}");
    let (_, v) = t.call("GET", "/api/speedhack", None).await;
    assert_eq!(v["installed"], json!(true), "{v}");
    assert_eq!(v["hooks"].as_array().unwrap().len(), 3);
    let generation = read_u64(&t, PAGE + GEN);
    let (s, _) = t
        .call("PUT", "/api/speedhack", Some(json!({"speed": 4})))
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(read_u64(&t, PAGE + GEN), generation + 1);
    assert_eq!(read_u64(&t, PAGE + SPEED), 4 * ONE);

    // Caught up (the line back to unset): they come out.
    t.mem
        .write_at(sh::line_at(PAGE, 1), &sh::line_init())
        .unwrap();
    let (s, v) = t.call("DELETE", "/api/speedhack", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    assert_eq!(first_byte(&t, NTDLL + 0x2000), 0x48);
}

#[tokio::test]
async fn speedhack_and_other_patches_refuse_each_other() {
    let t = setup_with(
        windows(pe_image(0x1000, &[]))
            .with_spare_page(PAGE + 0x10_0000)
            .with_spare_page(PAGE + 0x20_0000),
    );
    t.attach().await;
    t.call("PUT", "/api/speedhack", Some(json!({"speed": 2})))
        .await;
    let (s, _) = t
        .call(
            "PUT",
            "/api/vars/obj",
            Some(json!({"catch": {"code": "ntdll.dll+0x2000", "register": "rbx"}})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, v) = t.call("POST", "/api/vars/obj/install", None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("speedhack"), "{v}");
    // Its page stays mapped (a thread may still return through it); a new install takes
    // another.
    t.call("DELETE", "/api/speedhack", None).await;

    // A catcher first: its function is left out, the others are hooked.
    let (s, v) = t.call("POST", "/api/vars/obj/install", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let (s, v) = t
        .call("PUT", "/api/speedhack", Some(json!({"speed": 2})))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let rtl = &v["hooks"][0];
    assert_eq!(rtl["installed"], json!(false));
    assert!(rtl["error"].as_str().is_some(), "{v}");
    assert_eq!(first_byte(&t, KERNELBASE + 0x2200), 0xe9);
}

#[tokio::test]
async fn speedhack_refusals() {
    // Busy: a find what writes runs.
    let t = setup_with(windows(pe_image(0x1000, &[])));
    t.attach().await;
    let (s, v) = t
        .call(
            "POST",
            "/api/trace",
            Some(json!({"address": "0x1000", "kind": "write", "seconds": 5})),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let (s, v) = t
        .call("PUT", "/api/speedhack", Some(json!({"speed": 2})))
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], json!("busy"));
    t.call("POST", "/api/stop", None).await;

    // A native Linux game: no Windows time functions.
    let t = setup_with(
        FakeMemory::new()
            .with_file(0x1000, vec![0x7f, b'E', b'L', b'F'], "/games/game")
            .with_spare_page(PAGE),
    );
    t.attach().await;
    let (_, v) = t.call("GET", "/api/speedhack", None).await;
    assert!(
        v["unsupported"].as_str().unwrap().contains("native Linux"),
        "{v}"
    );
    let (s, _) = t
        .call("PUT", "/api/speedhack", Some(json!({"speed": 2})))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // A 32-bit game.
    let mut image = pe_image(0x1000, &[]);
    image[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
    image[0x80..0x84].copy_from_slice(b"PE\0\0");
    image[0x84..0x86].copy_from_slice(&0x14cu16.to_le_bytes());
    let t = setup_with(windows(image));
    t.attach().await;
    let (_, v) = t.call("GET", "/api/speedhack", None).await;
    assert!(v["unsupported"].as_str().unwrap().contains("32-bit"), "{v}");
}
