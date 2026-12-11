//! Installing a catcher: the hook in the game's code, and taking it out again.

use super::{Catchers, check_def, slot_at, unset};
use crate::disasm::{Row, rows};
use crate::engine::hooks::{self, Owner, Patched};
use crate::engine::{Engine, Error, Result};
use crate::inject::{self, SLOT, STUB};
use crate::location::Location;
use crate::memory::Memory;
use crate::regs::Gpr;
use crate::trace::Patch;

/// Most catchers installed at once.
pub const MAX_HOOKS: usize = 16;

/// A hook in the game's code, and what it changed, disassembled.
pub(super) struct Installed {
    hook: hooks::Installed,
    code: HookCode,
}

/// What an installed hook changed, disassembled: the game's instructions at the hook
/// address, what replaced them, and the stub they moved to.
#[derive(Clone, serde::Serialize, utoipa::ToSchema)]
pub struct HookCode {
    /// Where the caught register is kept.
    pub slot: String,
    pub original: Vec<Row>,
    pub patch: Vec<Row>,
    pub stub: Vec<Row>,
}

/// A hook's stub: the game's instructions it moved there run at other addresses.
pub(in crate::engine) struct Moved {
    pub var: String,
    at: u64,
    start: u64,
    end: u64,
    /// Each moved instruction's address in the stub and in the game's code.
    map: Vec<(u64, u64)>,
}

impl Moved {
    /// Where code at `a` came from: the moved instruction's original address, else the
    /// hook's (an address in the stub's own code).
    pub fn origin(&self, a: u64) -> Option<u64> {
        if !(self.start..self.end).contains(&a) {
            return None;
        }
        let found = self.map.iter().find(|&&(s, _)| s == a);
        Some(found.map_or(self.at, |&(_, o)| o))
    }
}

impl Catchers {
    /// The code ranges installed hooks have patched.
    pub(in crate::engine) fn occupied(&self) -> Vec<Patched> {
        self.hooks
            .iter()
            .map(|(name, h)| Patched {
                at: h.hook.at,
                len: h.hook.patch.len(),
                owner: Owner::Catcher(name.clone()),
            })
            .collect()
    }

    /// Every installed hook's stub, so find what writes can name code running there.
    pub(in crate::engine) fn moved(&self) -> Vec<Moved> {
        self.hooks
            .iter()
            .map(|(name, h)| {
                let (start, end) = h.hook.stub();
                Moved {
                    var: name.clone(),
                    at: h.hook.at,
                    start,
                    end,
                    map: h.hook.moved.clone(),
                }
            })
            .collect()
    }

    pub(in crate::engine) fn installed(&self, name: &str) -> bool {
        self.hooks.contains_key(name)
    }

    pub(in crate::engine) fn hook_code(&self, name: &str) -> Option<HookCode> {
        self.hooks.get(name).map(|h| h.code.clone())
    }

    /// Every installed hook's undo, for releasing the process.
    pub(in crate::engine) fn undo(&self) -> Vec<(Owner, Patch<'_>)> {
        self.hooks
            .iter()
            .map(|(name, h)| (Owner::Catcher(name.clone()), h.hook.undo()))
            .collect()
    }

    pub(in crate::engine) fn clear(&mut self) {
        self.hooks.clear();
    }

    /// Takes `name`'s hook out of the game in `mem`, if it has one.
    pub(super) fn unhook(&mut self, mem: Option<&dyn Memory>, name: &str) -> Result<()> {
        match mem {
            Some(mem) => hooks::take_out(&mut self.hooks, name, mem, |h| &h.hook),
            None => Ok(()),
        }
    }
}

impl Engine {
    /// The code an installed catcher's hook replaced and what replaced it.
    pub fn catch_hook(&self, name: &str) -> Result<HookCode> {
        self.lock()
            .catchers
            .hook_code(name)
            .ok_or_else(|| Error::NotFound(format!("${name} has no hook installed")))
    }

    /// Hooks the game's code for catcher `$name`.
    pub fn install_catch(&self, name: &str) -> Result<()> {
        let mut st = self.lock();
        st.idle()?;
        let def = st
            .list
            .catches
            .get(name)
            .cloned()
            .ok_or_else(|| Error::BadRequest(format!("${name} is not a catcher")))?;
        let code = check_def(&def)?;
        let reg = Gpr::parse(&def.register).expect("checked");
        let t = st.target()?;
        // Asking again is harmless, also while paused.
        if st.catchers.hooks.contains_key(name) {
            return Ok(());
        }
        t.require_running()?;
        if st.catchers.hooks.len() >= MAX_HOOKS {
            return Err(Error::BadRequest(format!(
                "at most {MAX_HOOKS} catchers installed"
            )));
        }
        let (mem, at, ptr_size) = st.resolve_expr(&code)?;
        // The stub and the jump are 64-bit code; over 32-bit code they would crash it.
        if ptr_size == 4 {
            return Err(Error::BadRequest(
                "catchers need 64-bit code; this game is 32-bit".into(),
            ));
        }
        let cond = match &def.when {
            Some(w) => Some(inject::Cond {
                operand: super::compared(&w.what).map_err(Error::BadRequest)?,
                value: st
                    .resolve_expr(&Location::parse(&w.value, &[]).map_err(Error::BadRequest)?)?
                    .1,
            }),
            None => None,
        };
        let occupied = st.patched(None);
        // The slot starts the page, which is mapped zeroed: null until the hook first runs.
        let (hook, stub) = hooks::install(&*mem, at, &occupied, |stolen, page| {
            Ok((Vec::new(), stolen.encode(page, reg, cond)?))
        })?;
        let mods = st
            .target
            .as_mut()
            .expect("checked")
            .modules(std::iter::empty())
            .clone();
        let page = hook.page;
        let code = HookCode {
            slot: crate::value::fmt_addr(page + SLOT),
            original: rows(&*mem, &mods, &hook.stolen, at),
            patch: rows(&*mem, &mods, &hook.patch, at),
            stub: rows(&*mem, &mods, &stub, page + STUB),
        };
        st.catchers
            .hooks
            .insert(name.into(), Installed { hook, code });
        st.list.vars.insert(name.into(), slot_at(page + SLOT));
        Ok(())
    }

    /// Takes catcher `$name`'s hook out of the game's code; the definition stays.
    pub fn uninstall_catch(&self, name: &str) -> Result<()> {
        let mut st = self.lock();
        if !st.list.catches.contains_key(name) {
            return Err(Error::BadRequest(format!("${name} is not a catcher")));
        }
        st.idle()?;
        st.unhook(name)?;
        st.list.vars.insert(name.into(), unset());
        Ok(())
    }
}
