//! Saved watch lists: the entries' locations, types and labels, per game.

use serde::{Deserialize, Serialize};

use super::address_list::AddressList;
use super::presets::{Preset, PresetView, import_presets};
use super::saved::{Kind, file_error, open_saved};
use super::structs::{StructDef, import_structs};
use super::vars::{SavedVar, import_vars};
use super::watch::MAX_ENTRIES;
use super::{Engine, Error, Result, Watch};
use crate::ct::{MAX_SCRIPTS, Script};
use crate::files;
use crate::location::Location;
use crate::value::{MAX_PATTERN, ValueType, format_bytes, parse_bytes};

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

/// Reads and checks a saved address list: its entries, and the rest as an address list
/// without entries.
fn parse_list(text: &[u8], name: &str) -> Result<(Vec<Entry>, AddressList)> {
    let file: File = serde_json::from_slice(text)
        .map_err(|e| Error::BadRequest(format!("{name:?} is not an address list: {e}")))?;
    let (saved_vars, list, presets, mut scripts, structs) = match file {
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
    // A list saved before scripts had to have variable names (or edited by hand) may hold
    // names the `scripts` routes cannot reach: made valid and unique, as on `.CT` import.
    crate::ct::rename_scripts(&mut scripts, &[], &mut crate::ct::Report::default());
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
        if let Some(v) = loc
            .var()
            .filter(|v| !vars.contains_key(*v) && !registered(&scripts, v))
        {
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
    Ok((
        entries,
        AddressList {
            vars: vars.into(),
            catches,
            presets,
            scripts,
            structs,
            ..AddressList::default()
        },
    ))
}

/// Whether one of `scripts` registers `name` (`registersymbol(name)`): an entry may start
/// from it, though it resolves only while that script is enabled.
fn registered(scripts: &[Script], name: &str) -> bool {
    scripts
        .iter()
        .any(|s| crate::ct::registers(&s.script, name) == Some(name))
}

impl AddressList {
    /// As a saved list: a bare array when it holds only entries (the older format).
    fn to_file(&self) -> File {
        let entries: Vec<Saved> = self
            .entries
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
        if self.has_entries_only() {
            return File::Entries(entries);
        }
        File::WithVars {
            vars: self.export_vars(),
            entries,
            presets: self.presets.to_vec(),
            scripts: self.scripts.clone(),
            structs: self.structs.to_vec(),
        }
    }
}

/// An address list entry as a saved list holds it.
pub struct SavedEntry {
    pub label: String,
    pub group: String,
    pub ty: ValueType,
    pub loc: Location,
}

/// A saved address list read without loading it.
pub struct SavedWatch {
    pub entries: Vec<SavedEntry>,
    /// Variable names, without `$`.
    pub vars: Vec<String>,
    pub presets: Vec<PresetView>,
    pub scripts: Vec<String>,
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
        if st.list.is_empty() {
            return Err(Error::BadRequest("the watch list is empty".into()));
        }
        let file = st.list.to_file();
        drop(st);
        files::write_private(&path, |w| {
            serde_json::to_writer_pretty(&mut *w, &file)?;
            writeln!(w)
        })
        .map_err(|e| Error::Failed(format!("saving {name:?}: {e}")))?;
        self.lock().list.source = Some(name.to_string());
        Ok(())
    }

    /// Saved address list `name` of the attached game, read and checked, with its checked
    /// name and the session it was read for.
    fn read_watch(&self, name: &str) -> Result<(Vec<Entry>, AddressList, String, u64)> {
        let (path, name, session) = {
            let st = self.lock();
            let (path, name) = self.saved_path(&st, Kind::Watch, name)?;
            (path, name.to_string(), st.target()?.session)
        };
        let mut text = Vec::new();
        std::io::Read::read_to_end(&mut open_saved(&path, &name)?, &mut text)
            .map_err(|e| file_error(&name, "reading", e))?;
        let (entries, list) = parse_list(&text, &name)?;
        Ok((entries, list, name, session))
    }

    /// Saved address list `name` of the attached game, read and checked as a load would,
    /// without changing the address list.
    pub fn view_watch(&self, name: &str) -> Result<SavedWatch> {
        let (entries, list, ..) = self.read_watch(name)?;
        Ok(SavedWatch {
            entries: entries
                .into_iter()
                .map(|e| SavedEntry {
                    label: e.label,
                    group: e.group,
                    ty: e.ty,
                    loc: e.loc,
                })
                .collect(),
            vars: list.vars.keys().cloned().collect(),
            presets: list.presets.iter().map(Preset::view).collect(),
            scripts: list.scripts.iter().map(|s| s.name.clone()).collect(),
        })
    }

    /// The saved list the address list was last loaded from or saved as.
    pub fn watch_source(&self) -> Option<String> {
        self.lock().list.source.clone()
    }

    /// Replaces the watch list with the saved list `name`. Freezes are not restored:
    /// writing on load could change a game that is not where it was when saved.
    pub fn load_watch(&self, name: &str) -> Result<usize> {
        let (entries, mut list, name, session) = self.read_watch(name)?;
        let mut st = self.lock();
        // Read outside the lock: the game may have been switched meanwhile.
        st.same_session(session)?;
        st.no_enabled_scripts("loading a list")?;
        // The list replaces the variables, so every catcher goes: check that all can before
        // dropping any, so a refusal changes nothing.
        if !st.list.catches.is_empty() {
            st.idle()?;
        }
        #[cfg(feature = "debugger")]
        if let Some(t) = &st.target
            && st.list.catches.keys().any(|c| st.catchers.installed(c))
        {
            t.require_running()?;
        }
        let hooked: Vec<String> = st.list.catches.keys().cloned().collect();
        for c in hooked {
            st.drop_catch(&c)?;
        }
        let n = entries.len();
        list.entries = st.list.entries.cleared();
        for e in entries {
            list.entries.push(Watch {
                id: 0,
                loc: e.loc,
                ty: e.ty,
                size: e.size,
                label: e.label,
                group: e.group,
                frozen: None,
            })?;
        }
        list.source = Some(name.to_string());
        st.list = list;
        Ok(n)
    }
}
