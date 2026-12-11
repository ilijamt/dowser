//! User variables: named bases (`$hub`) that watch entries, the memory viewer and find
//! what writes can start from, so one change moves every entry that uses them.

use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::address_list::AddressList;
use super::catchers::{self, CatchDef};
use super::{Engine, Error, Result, State, fmt_addr};
use crate::location::{Location, MAX_VARS, Vars, check_var_name};

#[derive(Serialize, utoipa::ToSchema)]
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

#[derive(Serialize, utoipa::ToSchema)]
pub struct CatchInfo {
    #[serde(flatten)]
    pub def: CatchDef,
    pub installed: bool,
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

/// The variables, shared copy-on-write with resolvers working outside the lock: an edit
/// while a resolver holds them makes a new copy, so `same` tells whether they changed.
#[derive(Clone, Debug, Default)]
pub(super) struct SharedVars(Arc<Vars>);

impl SharedVars {
    pub(super) fn share(&self) -> Arc<Vars> {
        self.0.clone()
    }

    /// Whether these are still the variables `v` was shared from, unchanged.
    pub(super) fn same(&self, v: &Arc<Vars>) -> bool {
        Arc::ptr_eq(&self.0, v)
    }
}

impl From<Vars> for SharedVars {
    fn from(v: Vars) -> Self {
        Self(Arc::new(v))
    }
}

impl Deref for SharedVars {
    type Target = Vars;
    fn deref(&self) -> &Vars {
        &self.0
    }
}

impl DerefMut for SharedVars {
    fn deref_mut(&mut self) -> &mut Vars {
        Arc::make_mut(&mut self.0)
    }
}

impl AddressList {
    /// The variables as an address list saves them.
    pub(super) fn export_vars(&self) -> Vec<SavedVar> {
        self.vars
            .iter()
            .filter(|(n, _)| !self.symbols.contains(*n))
            .map(|(n, l)| match self.catches.get(n) {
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
}

impl State {
    /// Refuses a new variable `name` once there are `MAX_VARS`, and one that is an
    /// enabled script's symbol.
    pub(super) fn reserve_var(&self, name: &str) -> Result<()> {
        self.not_a_symbol(name)?;
        let user = self.list.vars.len() - self.list.symbols.len();
        if !self.list.vars.contains_key(name) && user >= MAX_VARS {
            return Err(Error::BadRequest(format!("at most {MAX_VARS} variables")));
        }
        Ok(())
    }

    fn not_a_symbol(&self, name: &str) -> Result<()> {
        if self.list.symbols.contains(name) {
            return Err(Error::Conflict(format!(
                "${name} is a symbol an enabled script registered"
            )));
        }
        Ok(())
    }
}

impl Engine {
    pub fn vars(&self) -> Vec<VarItem> {
        let (items, r) = {
            let mut st = self.lock();
            let items: Vec<(VarItem, Location)> = st
                .list
                .vars
                .iter()
                .filter(|(name, _)| !st.list.symbols.contains(*name))
                .map(|(name, l)| {
                    let item = VarItem {
                        name: name.clone(),
                        base: l.base_string(),
                        offsets: l.offset_strings(),
                        address: None,
                        catch: st.list.catches.get(name).map(|d| CatchInfo {
                            def: d.clone(),
                            installed: st.catchers.installed(name),
                        }),
                    };
                    (item, l.clone())
                })
                .collect();
            let Ok(r) = st.resolver_for(items.iter().map(|(_, l)| l)) else {
                return Vec::new();
            };
            (items, r)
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
                item.address = r.resolve(&l).map(fmt_addr);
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
        st.list.vars.insert(name.into(), loc);
        Ok(())
    }

    /// Removes `$name`; refused while an address list entry uses it.
    pub fn delete_var(&self, name: &str) -> Result<()> {
        let mut st = self.lock();
        st.not_a_symbol(name)?;
        if let Some(w) = st.list.entries.iter().find(|w| w.loc.var() == Some(name)) {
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
            .list
            .presets
            .iter()
            .find(|p| p.edits.iter().any(|e| used(&e.path)))
        {
            return Err(Error::Conflict(format!(
                "${name} is used by the preset {:?}; change that first",
                p.name
            )));
        }
        if !st.list.vars.contains_key(name) {
            return Err(Error::NotFound(format!("no variable ${name}")));
        }
        st.drop_catch(name)?;
        st.list.vars.remove(name);
        Ok(())
    }
}
