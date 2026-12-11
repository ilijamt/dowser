//! Tools every MCP endpoint has: the process, value scans, writes, the address list
//! and jobs.

use std::sync::Arc;

use serde_json::{Value, json};

use super::{
    Args, Out, ToolDef, b, bad, count, json, n, one_of, plural, plurals, s, schema, search_tab,
    tab, text, type_name, value_type, wait, wait_for, wait_job,
};
use crate::engine::{self, Engine, Status, WatchPatch};
use crate::features::Feature;
use crate::scan;
use crate::value::ValueType;

const MCP: &[Feature] = &[Feature::Mcp];

pub(super) const TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "status",
        description: "The attached process, the running job, every search tab and pointer tab.",
        schema: || schema(&[], &[]),
        needs: MCP,
        read_only: true,
        destructive: false,
        run: |e, _| Ok(status_text(&e.status())),
    },
    ToolDef {
        name: "processes",
        description: "Processes that can be attached to, newest first.",
        schema: || schema(&[("filter", s("Part of the name, case ignored."))], &[]),
        needs: MCP,
        read_only: true,
        destructive: false,
        run: processes,
    },
    ToolDef {
        name: "attach",
        description: "Attaches to a process by pid or by (part of its) name. Drops the \
            results and the address list of the process attached before; the process \
            attached now is kept as it is (detach first to start over).",
        schema: || {
            schema(
                &[
                    ("pid", n("The process id.")),
                    ("name", s("Part of the name; must match one process.")),
                ],
                &[],
            )
        },
        needs: MCP,
        read_only: false,
        destructive: true,
        run: attach,
    },
    ToolDef {
        name: "detach",
        description: "Lets the process go: drops results and the address list, stops \
            freezes, takes hooks out of its code.",
        schema: || schema(&[], &[]),
        needs: MCP,
        read_only: false,
        destructive: true,
        run: |e, _| e.detach().map(|()| "Detached.".into()),
    },
    ToolDef {
        name: "pause",
        description: "Stops (SIGSTOP) or resumes the game.",
        schema: || {
            schema(
                &[("paused", b("true stops it, false resumes it."))],
                &["paused"],
            )
        },
        needs: MCP,
        read_only: false,
        destructive: false,
        run: |e, a| {
            let on = a.bool("paused");
            e.set_paused(on)
                .map(|()| if on { "Paused." } else { "Resumed." }.into())
        },
    },
    ToolDef {
        name: "modules",
        description: "Modules (executables and libraries) the game maps, with their ranges.",
        schema: || schema(&[("filter", s("Part of the name, case ignored."))], &[]),
        needs: MCP,
        read_only: true,
        destructive: false,
        run: |e, a| {
            let f = a.opt_str("filter").unwrap_or_default().to_lowercase();
            let lines: Vec<String> = e
                .modules()?
                .into_iter()
                .filter(|m| m.name.to_lowercase().contains(&f))
                .map(|m| format!("{} {}-{}", m.name, m.start, m.end))
                .collect();
            Ok(if lines.is_empty() {
                "No module matches.".into()
            } else {
                lines.join("\n")
            })
        },
    },
    ToolDef {
        name: "scan",
        description: "Runs a first scan, or a next scan that narrows the tab's results, and \
            waits for it. Answers the count and the first results. type and aligned are \
            fixed after the first scan (scan_tab reset to change them).",
        schema: scan_schema,
        needs: MCP,
        read_only: false,
        destructive: false,
        run: scan,
    },
    ToolDef {
        name: "results",
        description: "A page of a search tab's results, current values read now.",
        schema: || {
            schema(
                &[
                    ("tab", tab()),
                    ("offset", n("First result, 0-based.")),
                    ("limit", n("Results to show (default 20, at most 1000).")),
                ],
                &[],
            )
        },
        needs: MCP,
        read_only: true,
        destructive: false,
        run: |e, a| {
            let offset = a.opt_u64("offset")?.unwrap_or(0);
            let limit = a.opt_u64("limit")?.unwrap_or(20).min(1000) as usize;
            results_text(e, a.tab()?, offset, limit)
        },
    },
    ToolDef {
        name: "scan_tab",
        description: "Search tab actions: undo (the last next scan), reset (drop results), \
            new (another tab for a separate search), close, rename, save (keep a copy of the \
            results by name, for compareTo), write_all (write value to every result, at most \
            10 000).",
        schema: || {
            schema(
                &[
                    (
                        "action",
                        one_of(
                            &[
                                "undo",
                                "reset",
                                "new",
                                "close",
                                "rename",
                                "save",
                                "write_all",
                            ],
                            "",
                        ),
                    ),
                    ("tab", tab()),
                    ("name", s("rename and save: the name.")),
                    ("value", s("write_all: the value, as the results' type.")),
                ],
                &["action"],
            )
        },
        needs: MCP,
        read_only: false,
        destructive: true,
        run: scan_tab,
    },
    ToolDef {
        name: "write",
        description: "Writes a value once. address: 0x..., Module+0x..., $var or a named path.",
        schema: || {
            schema(
                &[
                    ("address", s("Where to write.")),
                    ("type", value_type("The value's type.")),
                    ("value", s("The value, as text (hex with 0x for integers).")),
                ],
                &["address", "type", "value"],
            )
        },
        needs: MCP,
        read_only: false,
        destructive: true,
        run: |e, a| {
            let ty: ValueType = a.get("type")?.ok_or_else(|| bad("type is required"))?;
            e.write(&a.str("address")?, ty, &a.str("value")?)
                .map(|()| "Written.".into())
        },
    },
    ToolDef {
        name: "address_list",
        description: "The address list (Cheat Engine's cheat table) and its variables. \
            Without ops, lists them. ops run in order: add {base, offsets?, type, label?, \
            group?, length?}, set {id, value?, frozen?, label?, base?, offsets?, group?} \
            (frozen without value freezes the current one), remove {id}, var {name, base, \
            offsets?} (defines $name), unvar {name}.",
        schema: || {
            schema(
                &[(
                    "ops",
                    json!({
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "op": { "type": "string", "enum": ["add", "set", "remove", "var", "unvar"] },
                                "id": { "type": "integer" },
                                "name": { "type": "string" },
                                "base": { "type": "string", "description": "0x..., Module+0x..., $var or a named path" },
                                "offsets": { "type": "array", "items": { "type": "string" }, "description": "Pointer offsets, hex, applied in order" },
                                "type": { "type": "string", "enum": super::TYPES },
                                "label": { "type": "string" },
                                "group": { "type": "string" },
                                "length": { "type": "integer", "description": "bytes / utf8 / utf16: bytes" },
                                "value": { "type": "string" },
                                "frozen": { "type": "boolean" }
                            },
                            "required": ["op"]
                        }
                    }),
                )],
                &[],
            )
        },
        needs: MCP,
        read_only: false,
        destructive: true,
        run: address_list,
    },
    ToolDef {
        name: "job",
        description: "The running job (scan, pointer scan, find_writes, ...): wait for it \
            (up to timeout seconds, default 30) or stop it. With id, only that job (status \
            names it): another one running is refused; without id, whichever job runs now. A \
            stopped next scan has filtered only part of the results.",
        schema: || {
            schema(
                &[
                    ("action", one_of(&["wait", "stop"], "")),
                    (
                        "id",
                        n("The job's id, from status or the tool that started it."),
                    ),
                    ("timeout", n("wait: seconds, at most 300.")),
                ],
                &["action"],
            )
        },
        needs: MCP,
        read_only: false,
        destructive: false,
        run: job,
    },
];

fn status_text(st: &Status) -> String {
    let mut out = Vec::new();
    out.push(match &st.process {
        Some(p) => format!(
            "process: {} (pid {}){}{}",
            p.name,
            p.pid,
            if p.alive { "" } else { ", exited" },
            if st.paused { ", paused" } else { "" }
        ),
        None => "process: none attached".into(),
    });
    if let Some(j) = &st.job {
        out.push(format!(
            "job {}: {}{} {:.0}%",
            j.id,
            j.kind,
            j.tab.map(|t| format!(" (tab {t})")).unwrap_or_default(),
            j.progress * 100.0
        ));
    }
    for t in &st.tabs {
        out.push(format!("tab {}: {}", t.id, tab_line(t)));
    }
    for p in st.pointers.iter().flatten() {
        let v = json(p);
        out.push(format!(
            "pointer tab {}: {} paths to {}{}",
            p.id,
            count(v["count"].as_u64().unwrap_or(0)),
            v["address"].as_str().unwrap_or("-"),
            v["error"]
                .as_str()
                .map(|e| format!(", error: {e}"))
                .unwrap_or_default()
        ));
    }
    out.push(format!("features: {}", st.features.join(", ")));
    out.join("\n")
}

fn tab_line(t: &engine::TabStatus) -> String {
    let mut s = String::new();
    if !t.name.is_empty() {
        s.push_str(&format!("\"{}\" ", t.name));
    }
    match t.ty {
        None => s.push_str("no scan yet"),
        Some(ty) => s.push_str(&format!(
            "{}{}, {} after {}",
            type_name(&ty),
            if t.aligned { "" } else { " unaligned" },
            plural(t.count, "result"),
            plural(u64::from(t.scans), "scan")
        )),
    }
    if t.outcome.stopped {
        s.push_str(", last scan stopped");
    }
    if let Some(e) = &t.outcome.error {
        s.push_str(&format!(", error: {e}"));
    }
    if !t.saved.is_empty() {
        s.push_str(&format!(", saved: {}", t.saved.join(", ")));
    }
    s
}

fn processes(e: &Arc<Engine>, a: &Args) -> Out {
    let f = a.opt_str("filter").unwrap_or_default().to_lowercase();
    let lines: Vec<String> = e
        .processes()?
        .into_iter()
        .filter(|p| p.name.to_lowercase().contains(&f))
        .map(|p| format!("{} {}", p.pid, p.name))
        .collect();
    Ok(if lines.is_empty() {
        "No process matches.".into()
    } else {
        lines.join("\n")
    })
}

fn attach(e: &Arc<Engine>, a: &Args) -> Out {
    let pid = match (a.opt_u64("pid")?, a.opt_str("name")) {
        (Some(pid), _) => i32::try_from(pid).map_err(|_| bad("no such pid"))?,
        (None, Some(name)) => {
            let n = name.to_lowercase();
            let hits: Vec<_> = e
                .processes()?
                .into_iter()
                .filter(|p| p.name.to_lowercase().contains(&n))
                .collect();
            match hits.as_slice() {
                [p] => p.pid,
                [] => {
                    return Err(engine::Error::NotFound(format!(
                        "no process matches {name:?}"
                    )));
                }
                many => {
                    let names: Vec<String> = many
                        .iter()
                        .map(|p| format!("{} {}", p.pid, p.name))
                        .collect();
                    return Err(bad(format!(
                        "{name:?} matches several; give the pid:\n{}",
                        names.join("\n")
                    )));
                }
            }
        }
        (None, None) => return Err(bad("give pid or name")),
    };
    // Attaching again would drop the session (results, address list, variables), and
    // an agent asks for its game by name without knowing whether it is attached.
    let current = e.status().process.filter(|p| p.pid == pid && p.alive);
    let mut out = match current {
        Some(p) => format!(
            "Already attached to {} (pid {}); results and the address list ({}{}) are kept.",
            p.name,
            p.pid,
            plurals(e.watch_list().len() as u64, "entry", "entries"),
            e.watch_source()
                .map(|s| format!(", from saved list {s:?}"))
                .unwrap_or_default()
        ),
        None => {
            let (pid, name) = e.attach(pid)?;
            format!("Attached to {name} (pid {pid}).")
        }
    };
    if e.features().has(Feature::Files) {
        out.push('\n');
        out.push_str(&super::knowledge::on_attach(e));
    }
    Ok(out)
}

fn scan_schema() -> Value {
    schema(
        &[
            ("tab", tab()),
            (
                "type",
                value_type("Value type (default int32). all: every numeric type."),
            ),
            (
                "op",
                one_of(
                    &[
                        "eq",
                        "ne",
                        "gt",
                        "lt",
                        "range",
                        "any",
                        "changed",
                        "unchanged",
                        "increased",
                        "decreased",
                        "increased_by",
                        "decreased_by",
                    ],
                    "eq/ne/gt/lt/range compare with value; any (first scan only) snapshots an \
                     unknown value; the others compare with the previous scan.",
                ),
            ),
            ("value", s("The value; integers may be hex with 0x.")),
            ("value2", s("range: the other end.")),
            ("not", b("Inverts the search.")),
            (
                "aligned",
                b("First scan: only aligned addresses (default true)."),
            ),
            (
                "rounding",
                one_of(
                    &["rounded", "extreme", "truncated"],
                    "How a decimal matches floats.",
                ),
            ),
            ("caseSensitive", b("Strings (default true).")),
            ("pause", b("Stop the game while scanning.")),
            (
                "compareFirst",
                b("Relative ops compare with the first scan."),
            ),
            ("compareTo", s("Relative ops compare with this saved scan.")),
            ("start", s("First scan: from this address (hex).")),
            ("end", s("First scan: up to this address (hex).")),
            ("wait", wait(60)),
            ("preview", n("Results to show (default 10).")),
        ],
        &["op"],
    )
}

fn scan(e: &Arc<Engine>, a: &Args) -> Out {
    let mut with_type = a.0.clone();
    with_type.entry("type").or_insert_with(|| "int32".into());
    let req: scan::Request =
        Args(with_type).take(&["tab", "wait", "preview"], &["value", "value2"])?;
    let tab = a.tab()?;
    let id = e.start_scan(tab, req)?;
    if let Some(running) = wait_job(e, id, a, 60, 300)? {
        return Ok(running);
    }
    let st = e.status();
    let t =
        search_tab(&st, tab).ok_or_else(|| engine::Error::NotFound("the tab is gone".into()))?;
    let mut out = format!(
        "Tab {}: {} ({} ms).",
        t.id,
        tab_line(t),
        t.outcome.duration_ms
    );
    let preview = a.opt_u64("preview")?.unwrap_or(10).min(100) as usize;
    if t.count > 0 && preview > 0 && t.outcome.error.is_none() {
        out.push('\n');
        out.push_str(&results_text(e, Some(t.id), 0, preview)?);
    }
    Ok(out)
}

fn results_text(e: &Engine, tab: Option<u32>, offset: u64, limit: usize) -> Out {
    let page = e.results(tab, offset, limit)?;
    if page.total == 0 {
        return Ok("No results.".into());
    }
    let mixed = page.items.iter().any(|i| i.ty != page.items[0].ty);
    let mut lines = vec![format!(
        "{}; {}-{}:",
        plural(page.total, "result"),
        page.offset,
        page.offset + page.items.len() as u64
    )];
    for i in &page.items {
        let mut l = i.address.clone();
        if let Some(s) = &i.static_name {
            l.push_str(&format!(" {s}"));
        }
        if mixed {
            l.push_str(&format!(" {}", type_name(&i.ty)));
        }
        l.push_str(&format!(" = {}", i.value.as_deref().unwrap_or("?")));
        if i.value.as_deref() != Some(i.previous.as_str()) {
            l.push_str(&format!(" (was {})", i.previous));
        }
        lines.push(l);
    }
    Ok(lines.join("\n"))
}

fn scan_tab(e: &Arc<Engine>, a: &Args) -> Out {
    let tab = a.tab()?;
    let id = || tab.ok_or_else(|| bad("tab is required"));
    match a.str("action")?.as_str() {
        "undo" => e.undo(tab).map(|()| "Undone.".into()),
        "reset" => e.reset(tab).map(|()| "Reset: no results.".into()),
        "new" => e.add_tab().map(|id| format!("New tab {id}.")),
        "close" => e.delete_tab(id()?).map(|()| "Closed.".into()),
        "rename" => e
            .rename_tab(id()?, &a.opt_str("name").unwrap_or_default())
            .map(|()| "Renamed.".into()),
        "save" => e.save_scan(tab, &a.str("name")?).map(|()| "Saved.".into()),
        "write_all" => {
            let w = e.write_all(tab, &a.str("value")?)?;
            Ok(format!("Written {}, failed {}.", w.written, w.failed))
        }
        other => Err(bad(format!("no action {other:?}"))),
    }
}

fn address_list(e: &Arc<Engine>, a: &Args) -> Out {
    let ops: Vec<serde_json::Map<String, Value>> = a.get("ops")?.unwrap_or_default();
    let mut done = Vec::new();
    for (i, op) in ops.into_iter().enumerate() {
        let o = Args(op);
        let r = run_op(e, &o).map_err(|err| {
            let what = |m: String| {
                format!(
                    "op {} ({}) failed: {m}{}",
                    i + 1,
                    o.opt_str("op").unwrap_or_default(),
                    if done.is_empty() {
                        String::new()
                    } else {
                        format!("; done before it: {}", done.join(", "))
                    }
                )
            };
            // The engine's code stays, so the agent can tell busy from a bad op.
            match err {
                engine::Error::BadRequest(m) => engine::Error::BadRequest(what(m)),
                engine::Error::Conflict(m) => engine::Error::Conflict(what(m)),
                engine::Error::NotFound(m) => engine::Error::NotFound(what(m)),
                engine::Error::Busy(m) => engine::Error::Busy(what(m)),
                engine::Error::Failed(m) => engine::Error::Failed(what(m)),
                other => other,
            }
        })?;
        done.push(r);
    }
    let mut out = String::new();
    if !done.is_empty() {
        out.push_str(&format!("{}.\n", done.join(", ")));
    }
    out.push_str(&list_text(e));
    Ok(out)
}

fn run_op(e: &Engine, o: &Args) -> Result<String, engine::Error> {
    let offsets =
        || -> Result<Vec<String>, engine::Error> { Ok(o.get("offsets")?.unwrap_or_default()) };
    let id = || o.opt_u64("id")?.ok_or_else(|| bad("id is required"));
    match o.str("op")?.as_str() {
        "add" => {
            let ty: ValueType = o.get("type")?.ok_or_else(|| bad("type is required"))?;
            let length = o.opt_u64("length")?.map(|l| l as usize);
            let id = e.watch_add(
                &o.str("base")?,
                &offsets()?,
                ty,
                length,
                o.opt_str("label").unwrap_or_default(),
                &o.opt_str("group").unwrap_or_default(),
            )?;
            Ok(format!("added #{id}"))
        }
        "set" => {
            let id = id()?;
            let patch: WatchPatch = o.take(&["op", "id"], &["value"])?;
            e.watch_patch(id, patch)?;
            Ok(format!("set #{id}"))
        }
        "remove" => {
            let id = id()?;
            e.watch_delete(id)?;
            Ok(format!("removed #{id}"))
        }
        "var" => {
            let name = o.str("name")?;
            let name = name.trim_start_matches('$');
            e.set_var(name, &o.str("base")?, &offsets()?)?;
            Ok(format!("set ${name}"))
        }
        "unvar" => {
            let name = o.str("name")?;
            let name = name.trim_start_matches('$');
            e.delete_var(name)?;
            Ok(format!("removed ${name}"))
        }
        other => Err(bad(format!("no op {other:?}"))),
    }
}

fn list_text(e: &Engine) -> String {
    let entries = e.watch_list();
    let vars = e.vars();
    if entries.is_empty() && vars.is_empty() {
        return "The address list is empty.".into();
    }
    let mut lines = Vec::new();
    if let Some(s) = e.watch_source() {
        lines.push(format!("Loaded from or last saved as saved list {s:?}."));
    }
    for w in &entries {
        let mut expr = w.base.clone();
        if !w.offsets.is_empty() {
            expr.push_str(&format!(" [{}]", w.offsets.join(", ")));
        }
        let mut l = format!("#{}", w.id);
        if !w.label.is_empty() {
            l.push_str(&format!(" {}", w.label));
        }
        if !w.group.is_empty() {
            l.push_str(&format!(" ({})", w.group));
        }
        l.push_str(&format!(
            ": {} = {}{} at {}",
            type_name(&w.ty),
            w.value.as_deref().unwrap_or("?"),
            if w.frozen { " frozen" } else { "" },
            w.address.as_deref().unwrap_or("unresolved")
        ));
        if w.address.as_deref() != Some(expr.as_str()) {
            l.push_str(&format!(" ({expr})"));
        }
        lines.push(l);
    }
    for v in &vars {
        let mut expr = v.base.clone();
        if !v.offsets.is_empty() {
            expr.push_str(&format!(" [{}]", v.offsets.join(", ")));
        }
        let mut l = format!("${} = ", v.name);
        match &v.catch {
            Some(c) => {
                let c = json(c);
                l.push_str(&format!("catcher {}", text(&c).replace('\n', ", ")));
            }
            None => l.push_str(&expr),
        }
        l.push_str(&format!(
            " -> {}",
            v.address.as_deref().unwrap_or("unresolved")
        ));
        lines.push(l);
    }
    lines.join("\n")
}

fn job(e: &Arc<Engine>, a: &Args) -> Out {
    let asked = a.opt_u64("id")?;
    let running = e.running_job();
    let id = match (asked, running) {
        (_, None) => return Ok(format!("No job runs.\n{}", status_text(&e.status()))),
        (Some(id), Some(r)) if id != r => {
            return Err(engine::Error::Conflict(format!(
                "job {id} is not running; job {r} is"
            )));
        }
        (_, Some(r)) => r,
    };
    match a.str("action")?.as_str() {
        "stop" => {
            e.stop(Some(id));
            Ok(format!("Stop asked for job {id}."))
        }
        "wait" => {
            let secs = a.opt_u64("timeout")?.unwrap_or(30).min(300);
            Ok(wait_for(e, id, secs)
                .unwrap_or_else(|| format!("Job {id} ended.\n{}", status_text(&e.status()))))
        }
        other => Err(bad(format!("no action {other:?}"))),
    }
}
