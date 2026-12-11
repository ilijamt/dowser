//! `saved_lists`: address lists, pointer lists and search results saved on the Deck.

use std::sync::Arc;

use serde_json::Value;

use super::{Args, Out, ToolDef, bad, json, one_of, plural, s, schema, tab, text, wait, wait_job};
use crate::engine::saved::Kind;
use crate::engine::{self, Engine};
use crate::features::Feature;

pub(super) const TOOLS: &[ToolDef] = &[
    ToolDef {
        name: "saved_lists",
        description: "Lists saved on the Deck for this game. kind watch: the address list (with \
        its variables and scripts); pointers: a pointer tab's paths; scans: a search tab's \
        results. action list, save, load (replaces what is there; never freezes), delete. \
        saved_view shows a list without loading it.",
        schema: || {
            schema(
                &[
                    ("kind", one_of(&["watch", "pointers", "scans"], "")),
                    ("action", one_of(&["list", "save", "load", "delete"], "")),
                    (
                        "name",
                        s("The list's name (letters, digits, space, _ . -)."),
                    ),
                    ("tab", tab()),
                    ("wait", wait(60)),
                ],
                &["kind", "action"],
            )
        },
        needs: &[Feature::Mcp, Feature::Files],
        read_only: false,
        destructive: false,
        run: saved,
    },
    ToolDef {
        name: "saved_view",
        description: "Shows what is saved on the Deck for this game without loading anything: \
        without name the lists of that kind, with name one list's contents (an address \
        list's entries, variables, presets and scripts; a pointer list's paths; a saved \
        scan's header).",
        schema: || {
            schema(
                &[
                    ("kind", one_of(&["watch", "pointers", "scans"], "")),
                    ("name", s("The list's name; left out, the names.")),
                ],
                &["kind"],
            )
        },
        needs: &[Feature::Mcp, Feature::Files],
        read_only: true,
        destructive: false,
        run: view,
    },
];

/// Rows past this many are counted, not shown.
const VIEW_ROWS: usize = 200;

fn view(e: &Arc<Engine>, a: &Args) -> Out {
    let kind: Kind = a.get("kind")?.ok_or_else(|| bad("kind is required"))?;
    if kind == Kind::Pointers && !e.features().has(Feature::Pointers) {
        return Err(engine::Error::NotFound("pointer scans are off".into()));
    }
    let Some(name) = a.opt_str("name") else {
        return Ok(text(&json(&e.list_saved(kind)?)));
    };
    let (path, _) = e.saved_file(kind, &name)?;
    let bytes = std::fs::read(&path)
        .map_err(|err| engine::Error::Failed(format!("reading {name:?}: {err}")))?;
    let unreadable = || bad(format!("{name:?} cannot be read as its kind"));
    match kind {
        Kind::Watch => {
            let v: Value = serde_json::from_slice(&bytes).map_err(|_| unreadable())?;
            Ok(watch_view(&name, &v))
        }
        Kind::Pointers => {
            let t = String::from_utf8_lossy(&bytes);
            let paths: Vec<&str> = t
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .collect();
            let mut out = format!("{name}: {}\n", plural(paths.len() as u64, "path"));
            for p in paths.iter().take(VIEW_ROWS) {
                out.push_str(p);
                out.push('\n');
            }
            if paths.len() > VIEW_ROWS {
                out.push_str(&format!("... {} more\n", paths.len() - VIEW_ROWS));
            }
            Ok(out)
        }
        Kind::Scans => {
            // Magic, version, then the JSON header's length and the header.
            let len = bytes
                .get(12..16)
                .map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize)
                .ok_or_else(unreadable)?;
            let header: Value = bytes
                .get(16..16 + len)
                .and_then(|h| serde_json::from_slice(h).ok())
                .ok_or_else(unreadable)?;
            Ok(format!(
                "{name} (load it into a tab to use it):\n{}",
                text(&header)
            ))
        }
    }
}

/// An address list file (a bare array of entries, or `{vars, entries, presets, ...}`).
fn watch_view(name: &str, v: &Value) -> String {
    let none = Vec::new();
    let list = |k: &str| v.get(k).and_then(Value::as_array).unwrap_or(&none);
    let entries = v.as_array().unwrap_or_else(|| list("entries"));
    let (vars, presets, scripts) = (list("vars"), list("presets"), list("scripts"));
    let mut groups: Vec<&str> = Vec::new();
    for g in entries
        .iter()
        .filter_map(|e| e.get("group").and_then(Value::as_str))
    {
        if !g.is_empty() && !groups.contains(&g) {
            groups.push(g);
        }
    }
    let mut out = format!(
        "{name}: {} {}{}, {}, {}, {}.\n",
        entries.len(),
        if entries.len() == 1 {
            "entry"
        } else {
            "entries"
        },
        if groups.is_empty() {
            String::new()
        } else {
            format!(
                " in {} ({})",
                plural(groups.len() as u64, "group"),
                groups.join(", ")
            )
        },
        plural(vars.len() as u64, "variable"),
        plural(presets.len() as u64, "preset"),
        plural(scripts.len() as u64, "script"),
    );
    let str_of = |e: &Value, k: &str| e.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let rows: Vec<Value> = entries
        .iter()
        .take(VIEW_ROWS)
        .map(|e| {
            let mut at = str_of(e, "base");
            for o in e.get("offsets").and_then(Value::as_array).unwrap_or(&none) {
                at.push(' ');
                at.push_str(o.as_str().unwrap_or(""));
            }
            serde_json::json!({
                "group": str_of(e, "group"),
                "label": str_of(e, "label"),
                "type": str_of(e, "type"),
                "at": at,
            })
        })
        .collect();
    out.push_str(&text(&Value::Array(rows)));
    if !out.ends_with('\n') {
        out.push('\n');
    }
    if entries.len() > VIEW_ROWS {
        out.push_str(&format!("... {} more entries\n", entries.len() - VIEW_ROWS));
    }
    if !vars.is_empty() {
        let names: Vec<String> = vars
            .iter()
            .map(|x| format!("${}", str_of(x, "name")))
            .collect();
        out.push_str(&format!("Variables: {}\n", names.join(", ")));
    }
    for p in presets {
        let edits = p.get("edits").and_then(Value::as_array).unwrap_or(&none);
        let mut inputs: Vec<String> = Vec::new();
        for ed in edits {
            for t in [str_of(ed, "path"), str_of(ed, "value")] {
                for part in t.split('{').skip(1) {
                    if let Some((input, _)) = part.split_once('}')
                        && !inputs.iter().any(|i| i == input)
                    {
                        inputs.push(input.to_string());
                    }
                }
            }
        }
        out.push_str(&format!(
            "Preset {:?}: {}{}\n",
            str_of(p, "name"),
            plural(edits.len() as u64, "edit"),
            if inputs.is_empty() {
                String::new()
            } else {
                format!(", inputs {}", inputs.join(", "))
            }
        ));
    }
    if !scripts.is_empty() {
        let names: Vec<String> = scripts.iter().map(|x| str_of(x, "name")).collect();
        out.push_str(&format!(
            "Scripts (not enabled by loading): {}\n",
            names.join(", ")
        ));
    }
    out
}

fn saved(e: &Arc<Engine>, a: &Args) -> Out {
    let kind: Kind = a.get("kind")?.ok_or_else(|| bad("kind is required"))?;
    if kind == Kind::Pointers && !e.features().has(Feature::Pointers) {
        return Err(engine::Error::NotFound("pointer scans are off".into()));
    }
    let tab = a.tab()?;
    let action = a.str("action")?;
    if action == "list" {
        return Ok(text(&json(&e.list_saved(kind)?)));
    }
    let name = a.str("name")?;
    match (action.as_str(), kind) {
        ("delete", _) => e.delete_saved_file(kind, &name).map(|()| "Deleted.".into()),
        ("save", Kind::Watch) => e.save_watch(&name).map(|()| "Saved.".into()),
        ("save", Kind::Pointers) => e.save_pointers(tab, &name).map(|()| "Saved.".into()),
        ("load", Kind::Watch) => {
            let n = e.load_watch(&name)?;
            let lost = e
                .watch_list()
                .iter()
                .filter(|i| i.address.is_none())
                .count();
            let n = if n == 1 {
                "1 entry".into()
            } else {
                format!("{n} entries")
            };
            Ok(match lost {
                0 => format!("Loaded {n}; all resolve now."),
                _ => format!(
                    "Loaded {n}; {lost} do not resolve now (a module, pointer or \
                     catcher on the way is missing)."
                ),
            })
        }
        ("load", Kind::Pointers) => e.load_pointers(tab, &name).map(|()| "Loaded.".into()),
        ("save" | "load", Kind::Scans) => {
            if action == "save" {
                e.save_scan_file(tab, &name)?;
            } else {
                e.load_scan_file(tab, &name)?;
            }
            if let Some(running) = wait_job(e, a, 60, 300)? {
                return Ok(running);
            }
            let st = e.status();
            let t = match tab {
                Some(id) => st.tabs.iter().find(|t| t.id == id),
                None => st.tabs.first(),
            };
            Ok(t.and_then(|t| t.file.as_ref())
                .map(|f| text(&json(f)))
                .unwrap_or_else(|| "Done.".into()))
        }
        (other, _) => Err(bad(format!("no action {other:?}"))),
    }
}
