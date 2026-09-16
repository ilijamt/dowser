//! Saved watch lists: the entries' locations, types and labels, per game.

use serde::{Deserialize, Serialize};

use super::presets::{Preset, import_presets};
use super::saved::{Kind, file_error};
use super::structs::{StructDef, import_structs};
use super::vars::{Catches, SavedVar, import_vars};
use super::{Engine, Error, Result, Watch};
use crate::ct::{MAX_SCRIPTS, Script};
use crate::files;
use crate::location::{Location, Vars};

use crate::value::{MAX_PATTERN, ValueType, format_bytes, parse_bytes};

/// Most entries a saved list may hold.
const MAX_ENTRIES: usize = 10_000;

#[derive(Serialize, Deserialize)]
struct Saved {
    base: String,
    #[serde(default)]
    offsets: Vec<String>,
    #[serde(rename = "type")]
    ty: ValueType,
    length: usize,
    #[serde(default)]
    label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    group: String,
    /// The frozen value when saved; loading does not freeze again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    frozen: Option<String>,
}

/// A list with variables; a list without any is saved as a bare array, the older format.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum File {
    WithVars {
        #[serde(default)]
        vars: Vec<SavedVar>,
        entries: Vec<Saved>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        presets: Vec<Preset>,
        /// Scripts from imported Cheat Engine tables, kept as text.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        scripts: Vec<Script>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        structs: Vec<StructDef>,
    },
    Entries(Vec<Saved>),
}

struct Entry {
    loc: Location,
    ty: ValueType,
    size: usize,
    label: String,
    group: String,
}

/// Reads and checks a saved address list and its variables.
type Parsed = (
    Vec<Entry>,
    Vars,
    Catches,
    Vec<Preset>,
    Vec<Script>,
    Vec<StructDef>,
);

fn parse_list(text: &[u8], name: &str) -> Result<Parsed> {
    let file: File = serde_json::from_slice(text)
        .map_err(|e| Error::BadRequest(format!("{name:?} is not an address list: {e}")))?;
    let (saved_vars, list, presets, scripts, structs) = match file {
        File::WithVars {
            vars,
            entries,
            presets,
            scripts,
            structs,
        } => (vars, entries, presets, scripts, structs),
        File::Entries(entries) => (Vec::new(), entries, Vec::new(), Vec::new(), Vec::new()),
    };
    if scripts.len() > MAX_SCRIPTS {
        return Err(Error::BadRequest(format!(
            "{name:?} holds more than {MAX_SCRIPTS} scripts"
        )));
    }
    let (vars, catches) = import_vars(saved_vars, name)?;
    let presets = import_presets(presets, name)?;
    let structs = import_structs(structs, name)?;
    if list.len() > MAX_ENTRIES {
        return Err(Error::BadRequest(format!(
            "{name:?} holds more than {MAX_ENTRIES} entries"
        )));
    }
    let mut entries = Vec::with_capacity(list.len());
    for (i, s) in list.into_iter().enumerate() {
        let bad = |e: String| Error::BadRequest(format!("{name:?} entry {}: {e}", i + 1));
        let loc = Location::parse(&s.base, &s.offsets).map_err(bad)?;
        if let Some(v) = loc.var().filter(|v| !vars.contains_key(*v)) {
            return Err(bad(format!("no variable ${v}")));
        }
        let size = if s.ty.variable() {
            if !(1..=MAX_PATTERN).contains(&s.length) {
                return Err(bad(format!("the length must be 1 to {MAX_PATTERN} bytes")));
            }
            s.length
        } else {
            s.ty.size()
        };
        if let Some(v) = &s.frozen {
            parse_bytes(s.ty, v).map_err(bad)?;
        }
        let group = super::short_name(&s.group, "group").map_err(|e| bad(e.message()))?;
        entries.push(Entry {
            loc,
            ty: s.ty,
            size,
            label: s.label,
            group,
        });
    }
    Ok((entries, vars, catches, presets, scripts, structs))
}

/// Checks an uploaded address list.
pub(super) fn check_list(bytes: &[u8], name: &str) -> Result<()> {
    parse_list(bytes, name).map(|_| ())
}

impl Engine {
    /// Saves the watch list as `name` for the attached game, replacing one of that name.
    pub fn save_watch(&self, name: &str) -> Result<()> {
        let st = self.lock();
        let (path, name) = self.saved_path(&st, Kind::Watch, name)?;
        if st.watch.is_empty()
            && st.vars.is_empty()
            && st.presets.is_empty()
            && st.scripts.is_empty()
            && st.structs.is_empty()
        {
            return Err(Error::BadRequest("the watch list is empty".into()));
        }
        let list: Vec<Saved> = st
            .watch
            .iter()
            .map(|w| Saved {
                base: w.loc.base_string(),
                offsets: w.loc.offset_strings(),
                ty: w.ty,
                length: w.size,
                label: w.label.clone(),
                group: w.group.clone(),
                frozen: w.frozen.as_ref().map(|b| format_bytes(w.ty, b)),
            })
            .collect();
        let file = if st.vars.is_empty()
            && st.presets.is_empty()
            && st.scripts.is_empty()
            && st.structs.is_empty()
        {
            File::Entries(list)
        } else {
            File::WithVars {
                vars: st.export_vars(),
                entries: list,
                presets: st.presets.clone(),
                scripts: st.scripts.clone(),
                structs: st.structs.clone(),
            }
        };
        drop(st);
        files::write_private(&path, |w| {
            serde_json::to_writer_pretty(&mut *w, &file)?;
            writeln!(w)
        })
        .map_err(|e| Error::BadRequest(format!("saving {name:?}: {e}")))
    }

    /// Replaces the watch list with the saved list `name`. Freezes are not restored:
    /// writing on load could change a game that is not where it was when saved.
    pub fn load_watch(&self, name: &str) -> Result<usize> {
        let (path, name, mem) = {
            let st = self.lock();
            let (path, name) = self.saved_path(&st, Kind::Watch, name)?;
            (path, name, st.target()?.mem.clone())
        };
        let text = std::fs::read(&path).map_err(|e| file_error(name, "opening", e))?;
        let (entries, vars, catches, presets, scripts, structs) = parse_list(&text, name)?;
        let mut st = self.lock();
        // Read outside the lock: the game may have been switched meanwhile.
        if !st
            .target()
            .is_ok_and(|t| std::sync::Arc::ptr_eq(&t.mem, &mem))
        {
            return Err(Error::Conflict(
                "the process changed while loading; load again".into(),
            ));
        }
        // The list replaces the variables, so take every hook out of the game first.
        let hooked: Vec<String> = st.catchers.defs.keys().cloned().collect();
        for c in hooked {
            st.drop_catch(&c)?;
        }
        let n = entries.len();
        let mut watch = st.watch.cleared();
        for e in entries {
            watch.push(Watch {
                id: 0,
                loc: e.loc,
                ty: e.ty,
                size: e.size,
                label: e.label,
                group: e.group,
                frozen: None,
            });
        }
        st.watch = watch;
        st.vars = vars;
        st.catchers.defs = catches;
        st.presets = presets;
        st.scripts = scripts;
        st.structs = structs;
        Ok(n)
    }
}
