//! `saved_lists`: address lists, pointer lists and search results saved on the Deck.

use std::sync::Arc;

use super::{Args, Out, ToolDef, bad, json, one_of, s, schema, tab, text, wait, wait_job};
use crate::engine::saved::Kind;
use crate::engine::{self, Engine};
use crate::features::Feature;

pub(super) const TOOLS: &[ToolDef] = &[ToolDef {
    name: "saved_lists",
    description: "Lists saved on the Deck for this game. kind watch: the address list (with \
        its variables and scripts); pointers: a pointer tab's paths; scans: a search tab's \
        results. action list, save, load (replaces what is there; never freezes), delete.",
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
}];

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
