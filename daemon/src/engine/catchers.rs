//! Pointer catchers: a variable filled by a hook on an instruction of the game, which
//! stores one register in a slot every time it runs. A
//! definition is plain data, saved with address lists in every build; installing the
//! hook (`install`) needs the debugger.

use serde::{Deserialize, Serialize};

use super::vars::Catches;
use super::{Engine, Error, Result, State};
use crate::location::{Base, Location, check_var_name};
use crate::regs::gpr_index;

#[cfg(feature = "debugger")]
mod install;
#[cfg(feature = "debugger")]
pub use install::HookCode;

/// What a catcher catches: `register` when the instruction at `code` runs.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CatchDef {
    /// `0x...` or `module+offset`.
    pub code: String,
    pub register: String,
}

/// The `catchers` feature's state. Attach and detach drop it, taking every hook out of
/// the old process first (`release`).
#[derive(Default)]
pub(super) struct Catchers {
    /// Variables that are catchers: their definition.
    pub(super) defs: Catches,
    /// Installed hooks, by variable name.
    #[cfg(feature = "debugger")]
    hooks: std::collections::BTreeMap<String, install::Installed>,
}

/// Without the debugger nothing is ever installed.
#[cfg(not(feature = "debugger"))]
impl Catchers {
    pub(super) fn installed(&self, _name: &str) -> bool {
        false
    }

    pub(super) fn release(&mut self, _mem: &dyn crate::memory::Memory) {}

    fn unhook(&mut self, _mem: Option<&dyn crate::memory::Memory>, _name: &str) -> Result<()> {
        Ok(())
    }
}

/// A location that never resolves: a catcher's variable before it is installed.
pub(super) fn unset() -> Location {
    slot_at(0)
}

/// `[at]`: the value stored at `at`.
fn slot_at(at: u64) -> Location {
    Location {
        base: Base::Abs(at),
        offsets: vec![0],
    }
}

pub(super) fn check_def(def: &CatchDef) -> Result<Location> {
    gpr_index(&def.register).ok_or_else(|| {
        Error::BadRequest(format!(
            "{:?} is not a 64-bit register (rax..r15)",
            def.register
        ))
    })?;
    let code = Location::parse(&def.code, &[]).map_err(Error::BadRequest)?;
    if code.var().is_some() {
        return Err(Error::BadRequest(
            "the code address cannot be a variable".into(),
        ));
    }
    Ok(code)
}

impl Engine {
    /// Defines `$name` as a catcher (not installed yet), replacing what it was.
    pub fn set_catch(&self, name: &str, def: CatchDef) -> Result<()> {
        check_var_name(name).map_err(Error::BadRequest)?;
        check_def(&def)?;
        let mut st = self.lock();
        st.target()?;
        st.reserve_var(name)?;
        st.drop_catch(name)?;
        st.catchers.defs.insert(name.into(), def);
        st.vars.insert(name.into(), unset());
        Ok(())
    }
}

impl State {
    /// Removes `name`'s hook from the game, if it has one.
    fn unhook(&mut self, name: &str) -> Result<()> {
        let State {
            target, catchers, ..
        } = self;
        catchers.unhook(target.as_ref().map(|t| &*t.mem), name)
    }

    /// Forgets `name` as a catcher, removing its hook first.
    pub(super) fn drop_catch(&mut self, name: &str) -> Result<()> {
        if self.catchers.defs.contains_key(name) {
            self.idle()?;
            self.unhook(name)?;
            self.catchers.defs.remove(name);
        }
        Ok(())
    }
}
