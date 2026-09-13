//! User variables: named bases (`$hub`) that watch entries, the memory viewer and find
//! what writes can start from, so one change moves every entry that uses them.

use serde::Serialize;

use super::catchers::CatchDef;
use super::{Engine, Error, Result, fmt_addr};
use crate::location::{Location, MAX_VARS, check_var_name};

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
}

impl Engine {
    pub fn vars(&self) -> Vec<VarItem> {
        let mut st = self.lock();
        let vars = st.vars.clone();
        let catches: Vec<Option<CatchInfo>> = vars
            .keys()
            .map(|n| {
                st.catches.get(n).map(|d| CatchInfo {
                    def: d.clone(),
                    installed: Self::catch_installed(&st, n),
                })
            })
            .collect();
        let Some(t) = st.target.as_mut() else {
            return Vec::new();
        };
        let mem = t.mem.clone();
        let mods = t.modules(vars.values().filter_map(|l| l.needs_module()));
        vars.iter()
            .zip(catches)
            .map(|((name, l), catch)| VarItem {
                name: name.clone(),
                base: l.base_string(),
                offsets: l.offset_strings(),
                address: l.resolve(&*mem, mods).map(fmt_addr),
                catch,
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
        Self::target_mem(&st)?;
        if !st.vars.contains_key(name) && st.vars.len() >= MAX_VARS {
            return Err(Error::BadRequest(format!("at most {MAX_VARS} variables")));
        }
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
        if !st.vars.contains_key(name) {
            return Err(Error::NotFound(format!("no variable ${name}")));
        }
        st.drop_catch(name)?;
        st.vars.remove(name);
        Ok(())
    }
}
