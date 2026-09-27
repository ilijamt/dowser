//! `pointers`: pointer scans, rescans and the paths found.

use std::sync::Arc;

use serde_json::json as js;

use super::{
    Args, Out, ToolDef, b, bad, count, json, n, one_of, s, schema, value_type, wait, wait_job,
};
use crate::engine::{self, Engine, RescanBy};
use crate::features::Feature;
use crate::pointers::Options;
use crate::value::ValueType;

pub(super) const TOOLS: &[ToolDef] = &[ToolDef {
    name: "pointers",
    description: "Pointer paths from a static module address to a value, so it is found \
        again after a restart. scan {address}: finds paths (waits). rescan {address} after \
        the game restarted (attach first), or {type, value}: keeps the paths that still \
        lead there; seconds keeps checking that long. paths: lists them, shortest first. \
        targets: where the paths lead now. compare {name}: keeps paths also in a saved \
        list. clear, new (another pointer tab).",
    schema: || {
        schema(
            &[
                (
                    "action",
                    one_of(
                        &[
                            "scan", "rescan", "paths", "targets", "compare", "clear", "new",
                        ],
                        "",
                    ),
                ),
                ("tab", n("Pointer tab id; the first when left out.")),
                ("address", s("scan, rescan: the value's address now.")),
                ("maxDepth", n("scan: most offsets (default 5, at most 10).")),
                ("maxOffset", n("scan: largest offset (default 4096).")),
                (
                    "maxResults",
                    n("scan: stop after this many paths (default 100000)."),
                ),
                ("module", s("scan: only paths starting in this module.")),
                ("negative", b("scan: allow negative offsets.")),
                (
                    "seconds",
                    n("rescan by address: keep checking this long (1-300)."),
                ),
                (
                    "type",
                    value_type("rescan by value, paths: the value's type."),
                ),
                ("value", s("rescan by value: the value now.")),
                ("name", s("compare: the saved pointer list.")),
                ("offset", n("paths, targets: first item.")),
                ("limit", n("paths, targets: items to show (default 20).")),
                ("wait", wait(120)),
            ],
            &["action"],
        )
    },
    needs: &[Feature::Mcp, Feature::Pointers],
    read_only: false,
    destructive: false,
    run: pointers,
}];

fn pointers(e: &Arc<Engine>, a: &Args) -> Out {
    let tab = a.tab()?;
    let offset = a.opt_u64("offset")?.unwrap_or(0);
    let limit = a.opt_u64("limit")?.unwrap_or(20).min(1000) as usize;
    match a.str("action")?.as_str() {
        "scan" => {
            let o: Options = a.take(
                &[
                    "action", "tab", "address", "seconds", "type", "value", "name", "offset",
                    "limit", "wait",
                ],
                &[],
            )?;
            e.start_pointer_scan(tab, &a.str("address")?, o)?;
            finished(e, a, tab)
        }
        "rescan" => {
            let by = match a.opt_str("address") {
                Some(address) => js!({ "address": address, "seconds": a.opt_u64("seconds")? }),
                None => js!({ "type": a.str("type")?, "value": a.str("value")? }),
            };
            let by: RescanBy = serde_json::from_value(by).map_err(|e| bad(e.to_string()))?;
            e.start_pointer_rescan(tab, by)?;
            finished(e, a, tab)
        }
        "paths" => paths(e, tab, offset, limit, a.get("type")?),
        "targets" => {
            let t = e.pointer_targets(tab, offset, limit.min(100))?;
            let mut lines = vec![format!(
                "{} paths: {} resolve, {} do not; {} addresses:",
                count(t.paths),
                count(t.resolved),
                count(t.unresolved),
                count(t.page.total)
            )];
            lines.extend(
                t.page
                    .items
                    .iter()
                    .map(|i| format!("{} {} paths", i.address, count(i.count))),
            );
            Ok(lines.join("\n"))
        }
        "compare" => {
            if !e.features().has(Feature::Files) {
                return Err(engine::Error::NotFound("saved lists are off".into()));
            }
            let kept = e.compare_pointers(tab, &a.str("name")?)?;
            Ok(format!("Kept {} paths.", count(kept)))
        }
        "clear" => e.clear_pointers(tab).map(|()| "Cleared.".into()),
        "new" => e
            .add_pointer_tab()
            .map(|id| format!("New pointer tab {id}.")),
        other => Err(bad(format!("no action {other:?}"))),
    }
}

/// After a scan or rescan: how it ended and the first paths, or that it still runs.
fn finished(e: &Engine, a: &Args, tab: Option<u32>) -> Out {
    if let Some(running) = wait_job(e, a, 120, 300)? {
        return Ok(running);
    }
    let st = e.status();
    let p = st
        .pointers
        .iter()
        .flatten()
        .find(|p| tab.is_none_or(|t| p.id == t))
        .ok_or_else(|| engine::Error::NotFound("no such pointer tab".into()))?;
    let v = json(p);
    let mut out = format!(
        "Pointer tab {}: {} paths",
        p.id,
        count(v["count"].as_u64().unwrap_or(0))
    );
    if v["truncated"].as_bool() == Some(true) {
        out.push_str(" (limit reached; shortest kept)");
    }
    if v["stopped"].as_bool() == Some(true) {
        out.push_str(", stopped");
    }
    if let Some(err) = v["error"].as_str() {
        out.push_str(&format!(", error: {err}"));
    }
    out.push_str(&format!(
        " ({} ms).\n",
        v["durationMs"].as_u64().unwrap_or(0)
    ));
    out.push_str(&paths(e, Some(p.id), 0, 10, None)?);
    Ok(out)
}

fn paths(e: &Engine, tab: Option<u32>, offset: u64, limit: usize, ty: Option<ValueType>) -> Out {
    let page = e.pointer_paths(tab, offset, limit, ty)?;
    if page.total == 0 {
        return Ok("No paths.".into());
    }
    let mut lines = vec![format!(
        "{}; {}-{}:",
        super::plural(page.total, "path"),
        page.offset,
        page.offset + page.items.len() as u64
    )];
    for p in &page.items {
        let mut l = p.base.clone();
        if !p.offsets.is_empty() {
            l.push_str(&format!(" [{}]", p.offsets.join(", ")));
        }
        l.push_str(&format!(
            " -> {}",
            p.address.as_deref().unwrap_or("unresolved")
        ));
        if let Some(v) = &p.value {
            l.push_str(&format!(" = {v}"));
        }
        lines.push(l);
    }
    Ok(lines.join("\n"))
}
