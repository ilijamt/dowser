//! User variables: named bases (`$hub`) that watch entries, the memory viewer and find
//! what writes can start from, so one change moves every entry that uses them.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::catchers::{self, CatchDef};
use super::{Engine, Error, Result, State, fmt_addr};
use crate::location::{Location, MAX_VARS, Vars, check_var_name};

#[derive(Serialize)]
pub struct VarItem {
    pub name: String,
    pub base: String,
    pub offsets: Vec<String>,
    /// Where the variable points now; null when it does not resolve.
    pub address: Option<String>,
    /// For a pointer catcher: what it catches, and whether its hook is in the game.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub catch: Option<CatchInfo>,
}

#[derive(Serialize)]
pub struct CatchInfo {
    #[serde(flatten)]
    pub def: CatchDef,
    pub installed: bool,
    /// While installed: the code the hook replaced and what replaced it.
    #[cfg(feature = "debugger")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hook: Option<catchers::HookCode>,
}

/// Catcher definitions by variable name.
pub(super) type Catches = BTreeMap<String, CatchDef>;

/// A variable in a saved address list: a location, or a pointer catcher.
#[derive(Serialize, Deserialize)]
pub(super) struct SavedVar {
    name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    base: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    offsets: Vec<String>,
    /// A pointer catcher instead of a location; loading never installs it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    catch: Option<CatchDef>,
}

/// Reads and checks the variables of saved list `file`.
pub(super) fn import_vars(list: Vec<SavedVar>, file: &str) -> Result<(Vars, Catches)> {
    if list.len() > MAX_VARS {
        return Err(Error::BadRequest(format!(
            "{file:?} holds more than {MAX_VARS} variables"
        )));
    }
    let mut vars = Vars::new();
    let mut catches = Catches::new();
    for v in list {
        let bad = |e: String| Error::BadRequest(format!("{file:?} variable {:?}: {e}", v.name));
        check_var_name(&v.name).map_err(bad)?;
        if let Some(def) = v.catch {
            catchers::check_def(&def).map_err(|e| bad(e.message()))?;
            vars.insert(v.name.clone(), catchers::unset());
            catches.insert(v.name, def);
            continue;
        }
        let loc = Location::parse(&v.base, &v.offsets).map_err(bad)?;
        if loc.var().is_some() {
            return Err(bad("a variable cannot start from another variable".into()));
        }
        vars.insert(v.name, loc);
    }
    Ok((vars, catches))
}

impl State {
    /// The variables as an address list saves them.
    pub(super) fn export_vars(&self) -> Vec<SavedVar> {
        self.vars
            .iter()
            .map(|(n, l)| match self.catchers.defs.get(n) {
                Some(def) => SavedVar {
                    name: n.clone(),
                    base: String::new(),
                    offsets: Vec::new(),
                    catch: Some(def.clone()),
                },
                None => SavedVar {
                    name: n.clone(),
                    base: l.base_string(),
                    offsets: l.offset_strings(),
                    catch: None,
                },
            })
            .collect()
    }

    /// Refuses a new variable `name` once there are `MAX_VARS`.
    pub(super) fn reserve_var(&self, name: &str) -> Result<()> {
        if !self.vars.contains_key(name) && self.vars.len() >= MAX_VARS {
            return Err(Error::BadRequest(format!("at most {MAX_VARS} variables")));
        }
        Ok(())
    }
}

impl Engine {
    pub fn vars(&self) -> Vec<VarItem> {
        let (items, mem, mods) = {
            let mut st = self.lock();
            let items: Vec<(VarItem, Location)> = st
                .vars
                .iter()
                .map(|(name, l)| {
                    let item = VarItem {
                        name: name.clone(),
                        base: l.base_string(),
                        offsets: l.offset_strings(),
                        address: None,
                        catch: st.catchers.defs.get(name).map(|d| CatchInfo {
                            def: d.clone(),
                            installed: st.catchers.installed(name),
                            #[cfg(feature = "debugger")]
                            hook: st.catchers.hook_code(name),
                        }),
                    };
                    (item, l.clone())
                })
                .collect();
            let State { target, vars, .. } = &mut *st;
            let Some(t) = target.as_mut() else {
                return Vec::new();
            };
            let mods = t
                .modules(vars.values().filter_map(|l| l.needs_module()))
                .clone();
            (items, t.mem.clone(), mods)
        };
        if items
            .iter()
            .any(|(_, l)| super::unity::uses_asset(l, &Vars::new()))
        {
            self.ready_assets();
        }
        items
            .into_iter()
            .map(|(mut item, l)| {
                item.address = l.resolve(&*mem, &mods).map(fmt_addr);
                item
            })
            .collect()
    }

    /// Creates or replaces `$name`. Its location may not use another variable.
    pub fn set_var(&self, name: &str, base: &str, offsets: &[String]) -> Result<()> {
        check_var_name(name).map_err(Error::BadRequest)?;
        let loc = Location::parse(base, offsets).map_err(Error::BadRequest)?;
        if loc.var().is_some() {
            return Err(Error::BadRequest(
                "a variable cannot start from another variable".into(),
            ));
        }
        let mut st = self.lock();
        st.target()?;
        st.reserve_var(name)?;
        st.drop_catch(name)?;
        st.vars.insert(name.into(), loc);
        Ok(())
    }

    /// Removes `$name`; refused while an address list entry uses it.
    pub fn delete_var(&self, name: &str) -> Result<()> {
        let mut st = self.lock();
        if let Some(w) = st.watch.iter().find(|w| w.loc.var() == Some(name)) {
            return Err(Error::Conflict(format!(
                "${name} is used by {:?}; change that entry first",
                w.label
            )));
        }
        let used = |p: &str| {
            p.strip_prefix('$')
                .and_then(|r| r.strip_prefix(name))
                .is_some_and(|r| r.is_empty() || r.starts_with(['.', '[', '+']))
        };
        if let Some(p) = st
            .presets
            .iter()
            .find(|p| p.edits.iter().any(|e| used(&e.path)))
        {
            return Err(Error::Conflict(format!(
                "${name} is used by the preset {:?}; change that first",
                p.name
            )));
        }
        if !st.vars.contains_key(name) {
            return Err(Error::NotFound(format!("no variable ${name}")));
        }
        st.drop_catch(name)?;
        st.vars.remove(name);
        Ok(())
    }
}
