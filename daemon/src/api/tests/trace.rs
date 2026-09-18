//! Find what writes / accesses.

use super::*;

#[cfg(feature = "debugger")]
#[tokio::test]
async fn find_what_writes() {
    use crate::regs::Regs;
    use crate::trace::RawHit;
    // Game.exe's code at 0x2000: mov [rax],edx (89 10), so rip after it is 0x2002.
    let mut image = vec![0x90u8; 0x2000];
    image[..2].copy_from_slice(b"MZ");
    image[0x1000..0x1002].copy_from_slice(&[0x89, 0x10]);
    // Its caller: call rel32 at 0x2100, so the return address is 0x2105.
    image[0x1100] = 0xe8;
    // The stack: a code address that follows no call (skipped), then the return address.
    let mut stack = vec![0u8; 0x1000];
    stack[0x800..0x808].copy_from_slice(&0x2002u64.to_le_bytes());
    stack[0x810..0x818].copy_from_slice(&0x2105u64.to_le_bytes());
    let t = setup_with(
        FakeMemory::new()
            .with_file(0x1000, image, "/games/Game.exe")
            .executable()
            .with_region(BASE, stack),
    );
    let mut regs = Regs {
        rip: 0x2002,
        ..Regs::default()
    };
    regs.gpr[0] = BASE + 0x40;
    regs.gpr[4] = BASE + 0x800;
    t.mem.set_watch_hits(vec![RawHit { tid: 7, regs }; 3]);
    let body = json!({"address": "0x10040", "kind": "write", "seconds": 1});
    let (s, _) = t.call("POST", "/api/trace", Some(body.clone())).await;
    assert_eq!(s, StatusCode::CONFLICT, "nothing attached");
    t.attach().await;
    let (s, _) = t
        .call(
            "POST",
            "/api/trace",
            Some(json!({"address": "0x10042", "kind": "write"})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "misaligned for 4 bytes");

    let (s, v) = t.call("POST", "/api/trace", Some(body)).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["job"]["kind"], "trace");
    let (s, _) = t
        .call("POST", "/api/pause", Some(json!({"paused": true})))
        .await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, _) = t
        .call(
            "POST",
            "/api/scan",
            Some(json!({"type": "int32", "op": "eq", "value": "1"})),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT);

    let mut v = Value::Null;
    for _ in 0..300 {
        (_, v) = t.call("GET", "/api/trace", None).await;
        if v["running"] == false {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(v["running"], false, "{v}");
    assert_eq!(v["hits"], 3);
    let it = &v["items"][0];
    assert_eq!(it["instruction"], "mov [rax],edx");
    assert_eq!(it["register"], "rax", "as the disassembly suggests it");
    assert_eq!(it["address"], "0x2000");
    assert_eq!(it["static"], "Game.exe+0x1000");
    assert_eq!(
        (it["access"].clone(), it["effective"].clone()),
        (json!("write"), json!("0x10040"))
    );
    assert_eq!(it["count"], 3);
    assert_eq!(it["latest"][0], json!({"name": "rax", "value": "0x10040"}));
    assert_eq!(
        it["stacks"],
        json!([{"count": 3, "frames": [{"address": "0x2105", "static": "Game.exe+0x1105", "at": "[rsp+0x10]"}]}])
    );

    // Stop ends a long watch early.
    let (s, _) = t
        .call(
            "POST",
            "/api/trace",
            Some(json!({"address": "0x10040", "kind": "access", "seconds": 60})),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    t.call("POST", "/api/stop", None).await;
    for _ in 0..300 {
        (_, v) = t.call("GET", "/api/trace", None).await;
        if v["running"] == false {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        (v["running"].clone(), v["kind"].clone()),
        (json!(false), json!("access"))
    );
    let (s, _) = t.call("DELETE", "/api/trace", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, v) = t.call("GET", "/api/trace", None).await;
    assert_eq!(v, Value::Null);
}
