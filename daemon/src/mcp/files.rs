//! `saved_lists`: address lists, pointer lists and search results saved on the Deck.

use std::sync::Arc;

use serde_json::Value;

use super::{
    Args, Out, ToolDef, bad, json, one_of, plural, plurals, s, schema, search_tab, tab, text,
    type_name, wait, wait_job,
};
use crate::engine::saved::Kind;
use crate::engine::{self, Engine, SavedWatch};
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
        destructive: true,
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

/// Saved lists of `kind` need its feature: pointer lists need pointer scans.
fn kind_allowed(e: &Engine, kind: Kind) -> Result<(), engine::Error> {
    if kind == Kind::Pointers && !e.features().has(Feature::Pointers) {
        return Err(engine::Error::NotFound("pointer scans are off".into()));
    }
    Ok(())
}

fn view(e: &Arc<Engine>, a: &Args) -> Out {
    let kind: Kind = a.get("kind")?.ok_or_else(|| bad("kind is required"))?;
    kind_allowed(e, kind)?;
    let Some(name) = a.opt_str("name") else {
        return Ok(text(&json(&e.list_saved(kind)?)));
    };
    match kind {
        Kind::Watch => Ok(watch_view(&name, &e.view_watch(&name)?)),
        Kind::Pointers => {
            let paths = e.view_pointers(&name)?;
            let mut out = format!("{name}: {}\n", plural(paths.len() as u64, "path"));
            for p in paths.iter().take(VIEW_ROWS) {
                out.push_str(&p.base_string());
                for o in p.offset_strings() {
                    out.push(' ');
                    out.push_str(&o);
                }
                out.push('\n');
            }
            if paths.len() > VIEW_ROWS {
                out.push_str(&format!("... {} more\n", paths.len() - VIEW_ROWS));
            }
            Ok(out)
        }
        Kind::Scans => Ok(format!(
            "{name} (load it into a tab to use it):\n{}",
            text(&json(&e.view_scan(&name)?))
        )),
    }
}

/// A saved address list: its entries, variables, presets and scripts.
fn watch_view(name: &str, w: &SavedWatch) -> String {
    let mut groups: Vec<&str> = Vec::new();
    for g in w.entries.iter().map(|e| e.group.as_str()) {
        if !g.is_empty() && !groups.contains(&g) {
            groups.push(g);
        }
    }
    let mut out = format!(
        "{name}: {}{}, {}, {}, {}.\n",
        plurals(w.entries.len() as u64, "entry", "entries"),
        if groups.is_empty() {
            String::new()
        } else {
            format!(
                " in {} ({})",
                plural(groups.len() as u64, "group"),
                groups.join(", ")
            )
        },
        plural(w.vars.len() as u64, "variable"),
        plural(w.presets.len() as u64, "preset"),
        plural(w.scripts.len() as u64, "script"),
    );
    let rows: Vec<Value> = w
        .entries
        .iter()
        .take(VIEW_ROWS)
        .map(|e| {
            let mut at = e.loc.base_string();
            for o in e.loc.offset_strings() {
                at.push(' ');
                at.push_str(&o);
            }
            serde_json::json!({
                "group": e.group,
                "label": e.label,
                "type": type_name(&e.ty),
                "at": at,
            })
        })
        .collect();
    out.push_str(&text(&Value::Array(rows)));
    if !out.ends_with('\n') {
        out.push('\n');
    }
    if w.entries.len() > VIEW_ROWS {
        out.push_str(&format!(
            "... {} more entries\n",
            w.entries.len() - VIEW_ROWS
        ));
    }
    if !w.vars.is_empty() {
        let names: Vec<String> = w.vars.iter().map(|v| format!("${v}")).collect();
        out.push_str(&format!("Variables: {}\n", names.join(", ")));
    }
    for p in &w.presets {
        out.push_str(&format!(
            "Preset {:?}: {}{}\n",
            p.name,
            plural(p.edits.len() as u64, "edit"),
            if p.inputs.is_empty() {
                String::new()
            } else {
                format!(", inputs {}", p.inputs.join(", "))
            }
        ));
    }
    if !w.scripts.is_empty() {
        out.push_str(&format!(
            "Scripts (not enabled by loading): {}\n",
            w.scripts.join(", ")
        ));
    }
    out
}

fn saved(e: &Arc<Engine>, a: &Args) -> Out {
    let kind: Kind = a.get("kind")?.ok_or_else(|| bad("kind is required"))?;
    kind_allowed(e, kind)?;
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
            let n = plurals(n as u64, "entry", "entries");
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
            let id = if action == "save" {
                e.save_scan_file(tab, &name)?
            } else {
                e.load_scan_file(tab, &name)?
            };
            if let Some(running) = wait_job(e, id, a, 60, 300)? {
                return Ok(running);
            }
            let st = e.status();
            Ok(search_tab(&st, tab)
                .and_then(|t| t.file.as_ref())
                .map(|f| text(&json(f)))
                .unwrap_or_else(|| "Done.".into()))
        }
        (other, _) => Err(bad(format!("no action {other:?}"))),
    }
}
