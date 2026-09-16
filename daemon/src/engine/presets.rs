//! Edit presets: named sets of Unity browser writes (`path = value`), applied together,
//! so a loadout or a set of values is put back in one go after a restart. Plain data kept
//! with the address list (attach and detach clear them, saved lists keep them); applying
//! needs the `unity` feature.

use serde::{Deserialize, Serialize};

use super::unity::BrowseEdit;
use super::{Engine, Error, Result};
use crate::location::{Base, Location};

/// Most presets, and edits per preset.
const MAX_PRESETS: usize = 64;
const MAX_EDITS: usize = 256;
const MAX_TEXT: usize = 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PresetEdit {
    /// A named path, as the browser writes it (`Class::field.field`, `$var.field`).
    pub path: String,
    /// A number, or an enum's name.
    pub value: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Preset {
    pub name: String,
    pub edits: Vec<PresetEdit>,
}

/// What applying one edit did: how many objects were written, or why it failed.
#[derive(Serialize)]
pub struct Applied {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn check_name(name: &str) -> std::result::Result<String, String> {
    let n = super::short_name(name, "preset").map_err(|e| e.message())?;
    if n.is_empty() {
        return Err("a preset needs a name".into());
    }
    Ok(n)
}

fn check_edits(edits: &[PresetEdit]) -> std::result::Result<(), String> {
    if edits.len() > MAX_EDITS {
        return Err(format!("a preset holds at most {MAX_EDITS} edits"));
    }
    for (i, e) in edits.iter().enumerate() {
        if edits[..i].iter().any(|d| d.path == e.path) {
            return Err(format!("{}: named twice", e.path));
        }
        if e.path.len() > MAX_TEXT || e.value.len() > MAX_TEXT {
            return Err(format!("paths and values are at most {MAX_TEXT} bytes"));
        }
        if e.value.trim().is_empty() {
            return Err(format!("{}: no value", e.path));
        }
        let loc = Location::parse(&e.path, &[]).map_err(|m| format!("{}: {m}", e.path))?;
        if !matches!(loc.base, Base::Named(_)) || !loc.offsets.is_empty() {
            return Err(format!(
                "{}: give a named path, like Class::staticField.field",
                e.path
            ));
        }
    }
    Ok(())
}

/// Checks the presets of saved list `file`.
pub(super) fn import_presets(list: Vec<Preset>, file: &str) -> Result<Vec<Preset>> {
    if list.len() > MAX_PRESETS {
        return Err(Error::BadRequest(format!(
            "{file:?} holds more than {MAX_PRESETS} presets"
        )));
    }
    let mut out: Vec<Preset> = Vec::with_capacity(list.len());
    for p in list {
        let bad = |e: String| Error::BadRequest(format!("{file:?} preset {:?}: {e}", p.name));
        let name = check_name(&p.name).map_err(bad)?;
        check_edits(&p.edits).map_err(bad)?;
        if out.iter().any(|q| q.name == name) {
            return Err(bad("named twice".into()));
        }
        out.push(Preset {
            name,
            edits: p.edits,
        });
    }
    Ok(out)
}

impl Engine {
    pub fn presets(&self) -> Vec<Preset> {
        self.lock().presets.clone()
    }

    /// Creates or replaces preset `name`.
    pub fn set_preset(&self, name: &str, edits: Vec<PresetEdit>) -> Result<()> {
        let name = check_name(name).map_err(Error::BadRequest)?;
        check_edits(&edits).map_err(Error::BadRequest)?;
        let mut st = self.lock();
        st.target()?;
        let full = st.presets.len() >= MAX_PRESETS;
        match st.presets.iter_mut().find(|p| p.name == name) {
            Some(p) => p.edits = edits,
            None if full => {
                return Err(Error::BadRequest(format!("at most {MAX_PRESETS} presets")));
            }
            None => st.presets.push(Preset { name, edits }),
        }
        Ok(())
    }

    pub fn delete_preset(&self, name: &str) -> Result<()> {
        let name = check_name(name).map_err(Error::BadRequest)?;
        let mut st = self.lock();
        let n = st.presets.len();
        st.presets.retain(|p| p.name != name);
        if st.presets.len() == n {
            return Err(Error::NotFound(format!("no preset {name:?}")));
        }
        Ok(())
    }

    /// Writes every edit of preset `name` in order, each as the browser would (with
    /// `copies`, in every copy of the object holding it). An edit that fails does not stop
    /// the rest; each one's outcome is returned.
    pub fn apply_preset(&self, name: &str, copies: bool) -> Result<Vec<Applied>> {
        let (edits, pid) = {
            let st = self.lock();
            let pid = st.target()?.pid;
            st.idle()?;
            let edits = st
                .presets
                .iter()
                .find(|p| p.name == name)
                .ok_or_else(|| Error::NotFound(format!("no preset {name:?}")))?
                .edits
                .clone();
            (edits, pid)
        };
        Ok(edits
            .into_iter()
            .map(|e| {
                // Never carried over to another process attached meanwhile.
                if self.lock().target().ok().map(|t| t.pid) != Some(pid) {
                    return Applied {
                        path: e.path,
                        changed: None,
                        error: Some("the process changed".into()),
                    };
                }
                let r = self.unity_browse_edit(&BrowseEdit {
                    path: e.path.clone(),
                    value: e.value,
                    copies,
                });
                Applied {
                    path: e.path,
                    changed: r.as_ref().ok().map(|d| d.changed),
                    error: r.err().map(|e| e.message()),
                }
            })
            .collect())
    }
}
