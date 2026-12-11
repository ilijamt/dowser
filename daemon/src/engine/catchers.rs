//! Pointer catchers: a variable filled by a hook on an instruction of the game, which
//! stores one register in a slot every time it runs. A
//! definition is plain data, saved with address lists in every build; installing the
//! hook (`install`) needs the debugger.

use serde::{Deserialize, Serialize};

use super::{Engine, Error, Result, State};
use crate::location::{Base, Location, check_var_name};
use crate::regs::{Gpr, Operand};

#[cfg(feature = "debugger")]
mod install;
#[cfg(feature = "debugger")]
pub use install::HookCode;

/// What a catcher catches: `register` when the instruction at `code` runs (and `when`
/// holds, if given).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
pub struct CatchDef {
    /// `0x...` or `module+offset`.
    pub code: String,
    pub register: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<CatchWhen>,
}

/// A catcher's condition: `what` holds `value` when the instruction runs.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
pub struct CatchWhen {
    /// A register (`rdx`), or a stack slot as the instruction sees it (`[rsp+0x28]`):
    /// a return address there tells the callers of a shared helper apart.
    pub what: String,
    /// A number, or `module+offset` (a return address); resolved on install.
    pub value: String,
}

/// Stack slots further up than this are not a caller's return address.
const MAX_STACK: u32 = 0x1000;

pub(super) fn compared(what: &str) -> std::result::Result<Operand, String> {
    let w: String = what
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase();
    if let Some(inner) = w.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        let off = match inner.strip_prefix("rsp") {
            Some("") => 0,
            Some(rest) => {
                let n = rest
                    .strip_prefix('+')
                    .ok_or_else(|| format!("{what:?}: only [rsp] or [rsp+offset]"))?;
                match n.strip_prefix("0x") {
                    Some(h) => u32::from_str_radix(h, 16),
                    None => n.parse(),
                }
                .map_err(|_| format!("{what:?}: the offset is not a number"))?
            }
            None => return Err(format!("{what:?}: only [rsp] or [rsp+offset]")),
        };
        if off > MAX_STACK || off % 8 != 0 {
            return Err(format!(
                "{what:?}: the offset must be a multiple of 8, at most {MAX_STACK:#x}"
            ));
        }
        return Ok(Operand::Stack(off));
    }
    match Gpr::parse(&w) {
        Some(r) if r != Gpr::RSP => Ok(Operand::Reg(r)),
        Some(_) => {
            Err("rsp moves while the hook runs; compare a stack slot ([rsp+0x8]) instead".into())
        }
        None => Err(format!(
            "{what:?} is neither a 64-bit register (rax..r15) nor [rsp+offset]"
        )),
    }
}

/// The `catchers` feature's state. Attach and detach drop it, taking every hook out of
/// the old process first (`State::release_patches`).
#[derive(Default)]
pub(super) struct Catchers {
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
    Gpr::parse(&def.register).ok_or_else(|| {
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
    if let Some(w) = &def.when {
        compared(&w.what).map_err(Error::BadRequest)?;
        if def.register.eq_ignore_ascii_case("rsp") {
            return Err(Error::BadRequest(
                "a catcher with a condition cannot catch rsp".into(),
            ));
        }
        let v = Location::parse(&w.value, &[]).map_err(Error::BadRequest)?;
        if v.var().is_some() || !v.offsets.is_empty() {
            return Err(Error::BadRequest(
                "the value is a number or module+offset".into(),
            ));
        }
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
        st.list.catches.insert(name.into(), def);
        st.list.vars.insert(name.into(), unset());
        Ok(())
    }
}

impl State {
    /// Removes `name`'s hook from the game, if it has one; refused while the user has the
    /// game paused, as installing is (only releasing the process resumes it first).
    fn unhook(&mut self, name: &str) -> Result<()> {
        #[cfg(feature = "debugger")]
        if self.catchers.installed(name)
            && let Some(t) = &self.target
        {
            t.require_running()?;
        }
        let State {
            target, catchers, ..
        } = self;
        catchers.unhook(target.as_ref().map(|t| &*t.mem), name)
    }

    /// Forgets `name` as a catcher, removing its hook first.
    pub(super) fn drop_catch(&mut self, name: &str) -> Result<()> {
        if self.list.catches.contains_key(name) {
            // Only a hook needs ptrace; a definition alone is plain data.
            if self.catchers.installed(name) {
                self.idle()?;
            }
            self.unhook(name)?;
            self.list.catches.remove(name);
        }
        Ok(())
    }
}
