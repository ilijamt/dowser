//! `find_writes`: Cheat Engine's "find out what writes to this address".

use std::sync::Arc;

use serde_json::Value;

use super::{Args, Out, ToolDef, b, bad, json, n, one_of, s, schema, wait_for};
use crate::engine::Engine;
use crate::features::Feature;
use crate::trace::Kind;

pub(super) const TOOLS: &[ToolDef] = &[ToolDef {
    name: "find_writes",
    description: "Watches an address with a hardware breakpoint for some seconds (the game \
        must change the value meanwhile, so ask the user to) and answers the instructions \
        that wrote (or accessed) it, with how often, the effective address and where it was \
        called from. Without address, shows the last watch again.",
    schema: || {
        schema(
            &[
                (
                    "address",
                    s("The value's address (0x..., Module+0x..., $var, a named path)."),
                ),
                (
                    "size",
                    n("1, 2, 4 or 8 bytes (default 4); the address must be a multiple of it."),
                ),
                (
                    "kind",
                    one_of(
                        &["write", "access"],
                        "access also catches reads (default write).",
                    ),
                ),
                ("seconds", n("How long to watch, 1-60 (default 10).")),
                (
                    "details",
                    b("Also each instruction's registers and call stacks."),
                ),
            ],
            &[],
        )
    },
    needs: &[Feature::Mcp, Feature::Trace],
    read_only: false,
    destructive: false,
    run: find_writes,
}];

fn find_writes(e: &Arc<Engine>, a: &Args) -> Out {
    if let Some(address) = a.opt_str("address") {
        let kind: Kind = a.get("kind")?.unwrap_or(Kind::Write);
        let seconds = a.opt_u64("seconds")?;
        let id = e.start_trace(&address, a.opt_u64("size")?.unwrap_or(4), kind, seconds)?;
        // A watch ends on its own after `seconds`; a little longer covers detaching.
        let limit = seconds.unwrap_or(10) + 5;
        if let Some(running) = wait_for(e, id, limit) {
            return Ok(running);
        }
    }
    let Some(view) = e.trace()? else {
        return Err(bad("no watch yet: give an address"));
    };
    let v = json(&view);
    let mut lines = vec![format!(
        "{} hits on {} ({} bytes, {}) in {} s{}{}",
        v["hits"],
        v["address"].as_str().unwrap_or("?"),
        v["size"],
        v["kind"].as_str().unwrap_or("?"),
        v["seconds"],
        if v["limited"].as_bool() == Some(true) {
            ", hit limit reached"
        } else {
            ""
        },
        v["error"]
            .as_str()
            .map(|e| format!(", error: {e}"))
            .unwrap_or_default(),
    )];
    let details = a.bool("details");
    for i in v["items"].as_array().into_iter().flatten() {
        let mut l = format!("{}x {}", i["count"], i["address"].as_str().unwrap_or("?"));
        for k in ["static", "instruction", "access"] {
            if let Some(x) = i[k].as_str() {
                l.push_str(&format!(
                    " {}",
                    if k == "instruction" {
                        format!("| {x} |")
                    } else {
                        x.into()
                    }
                ));
            }
        }
        if let Some(x) = i["effective"].as_str() {
            l.push_str(&format!(" effective {x}"));
        }
        if let Some(x) = i["register"].as_str() {
            l.push_str(&format!(" (object likely in {x})"));
        }
        if let Some(m) = i["moved"].as_object() {
            l.push_str(&format!(
                " (in catcher ${})",
                m.get("var").and_then(Value::as_str).unwrap_or("?")
            ));
        }
        lines.push(l);
        if details {
            let regs: Vec<String> = i["latest"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|r| {
                    format!(
                        "{}={}",
                        r["name"].as_str().unwrap_or("?"),
                        r["value"].as_str().unwrap_or("?")
                    )
                })
                .collect();
            lines.push(format!("  registers: {}", regs.join(" ")));
            for st in i["stacks"].as_array().into_iter().flatten() {
                let frames: Vec<String> = st["frames"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|f| {
                        let at = f["static"]
                            .as_str()
                            .or(f["address"].as_str())
                            .unwrap_or("?");
                        match f["at"].as_str() {
                            Some(slot) => format!("{at} @{slot}"),
                            None => at.into(),
                        }
                    })
                    .collect();
                lines.push(format!(
                    "  {}x called from {}",
                    st["count"],
                    frames.join(" < ")
                ));
            }
        }
    }
    Ok(lines.join("\n"))
}
