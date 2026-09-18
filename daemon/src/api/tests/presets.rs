//! Unity edit presets.

use super::*;

#[tokio::test]
async fn edit_presets() {
    let (mem, _) = crate::il2cpp::fake_dict::game();
    let dir = TempDir::new("presets");
    let t = setup_data(mem, Some(dir.to_path_buf()));
    t.attach().await;
    let edits = json!({"edits": [
        {"path": "Holder::Instance.Pos.y", "value": "40"},
        {"path": "Holder::Instance.bag[C]", "value": "9"},
        {"path": "Holder::Instance.nope", "value": "1"},
    ]});
    for bad in [
        json!({"edits": [{"path": "0x801c00", "value": "1"}]}),
        json!({"edits": [{"path": "Holder::Instance.Pos.y", "value": " "}]}),
        json!({"edits": [
            {"path": "Holder::Instance.Pos.y", "value": "1"},
            {"path": "Holder::Instance.Pos.y", "value": "2"},
        ]}),
    ] {
        let (s, _) = t.call("PUT", "/api/unity/presets/loadout", Some(bad)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }
    let (s, v) = t
        .call("PUT", "/api/unity/presets/loadout", Some(edits.clone()))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let (_, v) = t.call("GET", "/api/unity/presets", None).await;
    assert_eq!(
        v,
        json!([{"name": "loadout", "edits": edits["edits"], "inputs": []}])
    );

    // Each edit is written (with copies), a failing one does not stop the rest.
    let v = t.apply_preset("loadout", json!({"copies": true})).await;
    assert_eq!(
        v[0],
        json!({"path": "Holder::Instance.Pos.y", "changed": 2, "previous": "4"})
    );
    assert_eq!(v[1]["changed"], 2, "the dictionary and its copy");
    assert!(v[2]["error"].is_string(), "{v}");
    let get = |p: &str| format!("/api/unity/browse?path={}", urlencode(p));
    let (_, v) = t.call("GET", &get("Holder::Instance.Pos.y"), None).await;
    assert_eq!(v["value"], "40");
    let (_, v) = t.call("GET", &get("Holder::Instance.bag[C]"), None).await;
    assert_eq!(v["value"], "9");

    // Kept with a saved address list; attach clears them, loading brings them back.
    let (s, v) = t
        .call("POST", "/api/files/watch", Some(json!({"name": "presets"})))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    t.attach().await;
    let (_, v) = t.call("GET", "/api/unity/presets", None).await;
    assert_eq!(v, json!([]));
    let (s, v) = t
        .call(
            "POST",
            "/api/files/watch/load",
            Some(json!({"name": "presets"})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (_, v) = t.call("GET", "/api/unity/presets", None).await;
    assert_eq!(v[0]["edits"], edits["edits"]);

    // A variable a preset uses cannot be removed.
    t.call(
        "PUT",
        "/api/vars/h",
        Some(json!({"base": "Holder::Instance"})),
    )
    .await;
    t.call(
        "PUT",
        "/api/unity/presets/mine",
        Some(json!({"edits": [{"path": "$h.Pos.x", "value": "1"}]})),
    )
    .await;
    let (s, _) = t.call("DELETE", "/api/vars/h", None).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, _) = t.call("DELETE", "/api/unity/presets/%20mine", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "names are trimmed");
    let (s, _) = t.call("DELETE", "/api/vars/h", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    // Inputs: listed, required, and substituted into path and value.
    let (s, v) = t
        .call(
            "PUT",
            "/api/unity/presets/with",
            Some(json!({"edits": [
                {"path": "Holder::Instance.bag[{key}]", "value": "{n}"},
                {"path": "Holder::Instance.Pos.y", "value": "{n}"},
            ]})),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let (_, v) = t.call("GET", "/api/unity/presets", None).await;
    let with = v.as_array().unwrap().iter().find(|p| p["name"] == "with");
    assert_eq!(with.unwrap()["inputs"], json!(["key", "n"]));
    let (s, v) = t
        .call(
            "PUT",
            "/api/unity/presets/broken",
            Some(json!({"edits": [{"path": "Holder::Instance.bag[{key]", "value": "1"}]})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, v) = t
        .call(
            "POST",
            "/api/unity/presets/with/apply",
            Some(json!({"inputs": {"key": "C"}})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains('n'), "{v}");
    let (_, v) = t.call("GET", &get("Holder::Instance.bag[C]"), None).await;
    assert_eq!(v["value"], "9", "nothing written");
    let v = t
        .apply_preset("with", json!({"inputs": {"key": "C", "n": "7"}}))
        .await;
    assert_eq!(v[0]["path"], "Holder::Instance.bag[C]");
    assert!(v[0]["changed"].is_number(), "{v}");
    let (_, v) = t.call("GET", &get("Holder::Instance.bag[C]"), None).await;
    assert_eq!(v["value"], "7");
    let (_, v) = t.call("GET", &get("Holder::Instance.Pos.y"), None).await;
    assert_eq!(v["value"], "7");
    t.call("DELETE", "/api/unity/presets/with", None).await;

    let (s, _) = t.call("DELETE", "/api/unity/presets/loadout", None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = t
        .call("POST", "/api/unity/presets/loadout/apply", Some(json!({})))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn preset_apply_is_a_job() {
    let (mem, _) = crate::il2cpp::fake_dict::game();
    let t = setup_with(mem);
    t.attach().await;
    let edits = json!({"edits": [
        {"path": "Holder::Instance.Pos.y", "value": "{n}"},
        {"path": "Holder::Instance.bag[C]", "value": "{n}"},
        {"path": "Holder::Instance.Pos.x", "value": "{n}"},
    ]});
    let (s, v) = t.call("PUT", "/api/unity/presets/p", Some(edits)).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{v}");
    let url = "/api/unity/presets/p/apply";
    let run = "/api/unity/presets/p/run";
    let (_, v) = t.call("GET", run, None).await;
    assert!(v.is_null(), "nothing applied yet: {v}");

    // Missing inputs are refused before the job starts.
    let (s, v) = t.call("POST", url, Some(json!({}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert!(st["job"].is_null(), "{st}");

    // Runs in the background: status names it, other jobs and edits wait.
    t.mem.set_read_delay(Duration::from_millis(5));
    let (s, v) = t
        .call("POST", url, Some(json!({"inputs": {"n": "5"}})))
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["job"]["kind"], "preset", "{st}");
    let (s, _) = t
        .call("POST", url, Some(json!({"inputs": {"n": "5"}})))
        .await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, _) = t
        .call(
            "POST",
            "/api/scan",
            Some(json!({"type": "int32", "op": "any"})),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, _) = t
        .call(
            "POST",
            "/api/unity/browse",
            Some(json!({"path": "Holder::Instance.Pos.y", "value": "1"})),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT);
    // Scans of memory for copies and owners wait too.
    let copies = format!(
        "/api/unity/copies?path={}",
        urlencode("Holder::Instance.Pos")
    );
    let (s, _) = t.call("GET", &copies, None).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, _) = t.call("GET", "/api/unity/owners?path=0x801900", None).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (_, v) = t.call("GET", run, None).await;
    assert_eq!(
        (v["running"].as_bool(), v["total"].as_u64()),
        (Some(true), Some(3)),
        "{v}"
    );
    t.mem.set_read_delay(Duration::ZERO);
    let st = t.wait_idle().await;
    assert_eq!(st["job"], Value::Null);
    let (_, v) = t.call("GET", run, None).await;
    assert_eq!(v["stopped"], false, "{v}");
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 3, "{v}");
    assert!(items.iter().all(|i| i["changed"] == 1), "{v}");
    let get = |p: &str| format!("/api/unity/browse?path={}", urlencode(p));
    let (_, v) = t.call("GET", &get("Holder::Instance.Pos.x"), None).await;
    assert_eq!(v["value"], "5");

    // Another preset's outcome is not this one's.
    let (_, v) = t.call("GET", "/api/unity/presets/other/run", None).await;
    assert!(v.is_null(), "{v}");

    // Stop ends it between edits; the edits done stay written.
    t.mem.set_read_delay(Duration::from_millis(5));
    let (s, _) = t
        .call("POST", url, Some(json!({"inputs": {"n": "6"}})))
        .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    for _ in 0..1000 {
        let (_, v) = t.call("GET", run, None).await;
        if !v["items"].as_array().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert!(st["job"]["progress"].as_f64().unwrap() > 0.0, "{st}");
    assert_eq!(st["job"]["preset"], "p", "{st}");
    // A Stop meant for an earlier job leaves this one running.
    let id = st["job"]["id"].as_u64().unwrap();
    let (s, _) = t
        .call("POST", "/api/stop", Some(json!({"id": id - 1})))
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, st) = t.call("GET", "/api/status", None).await;
    assert_eq!(st["job"]["id"], id, "{st}");
    let (s, _) = t.call("POST", "/api/stop", Some(json!({"id": id}))).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    t.mem.set_read_delay(Duration::ZERO);
    t.wait_idle().await;
    let (_, v) = t.call("GET", run, None).await;
    assert_eq!(
        (v["running"].as_bool(), v["stopped"].as_bool()),
        (Some(false), Some(true)),
        "{v}"
    );
    let done = v["items"].as_array().unwrap().len();
    assert!((1..3).contains(&done), "{v}");
    let (_, v) = t.call("GET", &get("Holder::Instance.Pos.y"), None).await;
    assert_eq!(v["value"], "6", "the first edit stays written");
    let (_, v) = t.call("GET", &get("Holder::Instance.Pos.x"), None).await;
    assert_eq!(v["value"], "5", "the last edit was never made");

    // Refused while another job runs.
    t.mem.set_read_delay(Duration::from_millis(5));
    let (s, _) = t
        .call(
            "POST",
            "/api/scan",
            Some(json!({"type": "int32", "op": "any"})),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let (s, _) = t
        .call("POST", url, Some(json!({"inputs": {"n": "7"}})))
        .await;
    assert_eq!(s, StatusCode::CONFLICT);
    t.mem.set_read_delay(Duration::ZERO);
    t.wait_idle().await;

    // Attach drops the outcome with the presets.
    t.attach().await;
    let (_, v) = t.call("GET", run, None).await;
    assert!(v.is_null(), "{v}");
}
