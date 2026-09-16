//! Edit presets: named sets of Unity browser writes (`path = value`), applied together,
//! so a loadout or a set of values is put back in one go after a restart. Plain data kept
//! with the address list (attach and detach clear them, saved lists keep them); applying
//! needs the `unity` feature and runs as a background job.

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::job::{Job, JobGuard};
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

/// A preset as listed: its inputs are the `{name}` placeholders its edits use.
#[derive(Serialize)]
pub struct PresetView {
    pub name: String,
    pub edits: Vec<PresetEdit>,
    pub inputs: Vec<String>,
}

/// Splits `text` into literal parts and `{input}` names (the `bool` is true for a name).
fn parse_inputs(text: &str) -> std::result::Result<Vec<(&str, bool)>, String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find(['{', '}']) {
        if rest.as_bytes()[i] == b'}' {
            return Err(format!("{text:?}: a }} without a {{"));
        }
        let after = &rest[i + 1..];
        let Some(j) = after
            .find(['{', '}'])
            .filter(|&j| after.as_bytes()[j] == b'}')
        else {
            return Err(format!("{text:?}: a {{ without a closing }}"));
        };
        let name = &after[..j];
        check_input_name(name).map_err(|m| format!("{text:?}: {m}"))?;
        out.push((&rest[..i], false));
        out.push((name, true));
        rest = &after[j + 1..];
    }
    out.push((rest, false));
    Ok(out)
}

fn check_input_name(name: &str) -> std::result::Result<(), String> {
    let mut c = name.chars();
    let ok = c
        .next()
        .is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
        && c.all(|f| f.is_ascii_alphanumeric() || f == '_')
        && name.len() <= 32;
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{{{name}}} is not an input name: a letter or _, then letters, digits or _, at most 32"
        ))
    }
}

/// The distinct inputs of `edits`, in first-use order.
fn inputs_of(edits: &[PresetEdit]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in edits.iter().flat_map(|e| [&e.path, &e.value]) {
        for (part, input) in parse_inputs(t).unwrap_or_default() {
            if input && !out.iter().any(|n| n == part) {
                out.push(part.into());
            }
        }
    }
    out
}

/// `text` with every input replaced by `f(name)`.
fn substitute(text: &str, f: impl Fn(&str) -> String) -> std::result::Result<String, String> {
    Ok(parse_inputs(text)?
        .into_iter()
        .map(|(p, input)| if input { f(p) } else { p.to_string() })
        .collect())
}

/// What applying one edit did: how many objects were written, or why it failed.
#[derive(Clone, Serialize)]
pub struct Applied {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed: Option<usize>,
    /// What it replaced, for Undo.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The last preset applied: the outcome of each edit done so far.
#[derive(Clone, Serialize)]
pub struct PresetRun {
    pub name: String,
    pub running: bool,
    /// Stopped before every edit was done; the edits done stay written.
    pub stopped: bool,
    /// Edits in the preset; `items` has one per edit done.
    pub total: usize,
    pub items: Vec<Applied>,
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
        let path = substitute(&e.path, |_| "0".into())?;
        substitute(&e.value, |_| "0".into())?;
        let loc = Location::parse(&path, &[]).map_err(|m| format!("{}: {m}", e.path))?;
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
    pub fn presets(&self) -> Vec<PresetView> {
        self.lock()
            .presets
            .iter()
            .map(|p| PresetView {
                name: p.name.clone(),
                edits: p.edits.clone(),
                inputs: inputs_of(&p.edits),
            })
            .collect()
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

    /// Starts writing every edit of preset `name` in order, each as the browser would
    /// (with `copies`, in every copy of the object holding it), as a background job. An
    /// edit that fails does not stop the rest; Stop ends it between edits. Missing inputs
    /// are refused here, before anything is written.
    pub fn apply_preset(
        self: &Arc<Self>,
        name: &str,
        copies: bool,
        inputs: &HashMap<String, String>,
    ) -> Result<()> {
        let mut st = self.lock();
        let pid = st.target()?.pid;
        st.idle()?;
        let edits = st
            .presets
            .iter()
            .find(|p| p.name == name)
            .ok_or_else(|| Error::NotFound(format!("no preset {name:?}")))?
            .edits
            .clone();
        let missing: Vec<String> = inputs_of(&edits)
            .into_iter()
            .filter(|n| inputs.get(n).is_none_or(|v| v.trim().is_empty()))
            .collect();
        if !missing.is_empty() {
            return Err(Error::BadRequest(format!(
                "give a value for: {}",
                missing.join(", ")
            )));
        }
        let fill = |t: &str| substitute(t, |n| inputs[n].trim().to_string());
        let edits = edits
            .into_iter()
            .map(|e| {
                Ok(PresetEdit {
                    path: fill(&e.path)?,
                    value: fill(&e.value)?,
                })
            })
            .collect::<std::result::Result<Vec<_>, String>>()
            .map_err(Error::BadRequest)?;
        st.preset_run = Some(PresetRun {
            name: name.into(),
            running: true,
            stopped: false,
            total: edits.len(),
            items: Vec::new(),
        });
        self.spawn_job(
            st,
            Job::Preset,
            (edits, pid, copies),
            Self::run_preset,
            |st, _| st.preset_run = None,
        )
    }

    fn run_preset(&self, (edits, pid, copies): (Vec<PresetEdit>, i32, bool), guard: JobGuard<'_>) {
        self.progress.set_total(edits.len() as u64);
        let mut stopped = false;
        for e in edits {
            if self.progress.cancelled() {
                stopped = true;
                break;
            }
            // Never carried over to another process attached meanwhile.
            let a = if self.lock().target().ok().map(|t| t.pid) != Some(pid) {
                Applied {
                    path: e.path,
                    changed: None,
                    previous: None,
                    error: Some("the process changed".into()),
                }
            } else {
                let r = self.browse_write(
                    &BrowseEdit {
                        path: e.path.clone(),
                        value: e.value,
                        copies,
                    },
                    Some(Job::Preset),
                );
                match r {
                    Ok(d) => Applied {
                        path: e.path,
                        changed: Some(d.changed),
                        previous: d.previous,
                        error: None,
                    },
                    Err(err) => Applied {
                        path: e.path,
                        changed: None,
                        previous: None,
                        error: Some(err.message()),
                    },
                }
            };
            if let Some(r) = self.lock().preset_run.as_mut() {
                r.items.push(a);
            }
            self.progress.add(1);
        }
        let mut st = guard.finish();
        if let Some(r) = st.preset_run.as_mut() {
            r.running = false;
            r.stopped = stopped;
        }
    }

    /// The last preset applied, when it was `name`: its outcome so far.
    pub fn preset_run(&self, name: &str) -> Option<PresetRun> {
        self.lock()
            .preset_run
            .as_ref()
            .filter(|r| r.name == name)
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(path: &str, value: &str) -> PresetEdit {
        PresetEdit {
            path: path.into(),
            value: value.into(),
        }
    }

    #[test]
    fn inputs_in_first_use_order() {
        let e = [
            edit("A::b[{pickup}].x", "{item}"),
            edit("A::b[{item}].y", "{amount}"),
            edit("A::c", "{pickup}"),
        ];
        assert_eq!(inputs_of(&e), ["pickup", "item", "amount"]);
        assert!(inputs_of(&[edit("A::b", "1")]).is_empty());
    }

    #[test]
    fn validation_with_inputs() {
        assert!(check_edits(&[edit("A::b[{i}].x", "{v}")]).is_ok());
        // A path that is only an input is not a named path once 0 stands in.
        assert!(check_edits(&[edit("{p}", "1")]).is_err());
        for bad in [
            "A::b[{i].x",
            "A::b[i}].x",
            "A::b[{1a}].x",
            "A::b[{}].x",
            "A::b[{a b}].x",
        ] {
            assert!(check_edits(&[edit(bad, "1")]).is_err(), "{bad}");
        }
        assert!(check_edits(&[edit("A::b", "{")]).is_err());
        assert!(check_edits(&[edit("A::b", "{x}}")]).is_err());
        let long = format!("{{{}}}", "a".repeat(33));
        assert!(check_edits(&[edit("A::b", &long)]).is_err());
        // Duplicates compare raw text.
        assert!(check_edits(&[edit("A::b[{i}]", "1"), edit("A::b[{j}]", "1")]).is_ok());
        assert!(check_edits(&[edit("A::b[{i}]", "1"), edit("A::b[{i}]", "2")]).is_err());
    }

    #[test]
    fn substitution() {
        let f = |n: &str| format!("<{n}>");
        assert_eq!(substitute("a[{x}].{y}z", f).unwrap(), "a[<x>].<y>z");
        assert_eq!(substitute("plain", f).unwrap(), "plain");
        assert!(substitute("a{", f).is_err());
    }
}
