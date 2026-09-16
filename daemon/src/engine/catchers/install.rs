//! Installing a catcher: the hook in the game's code, and taking it out again.

use super::{Catchers, check_def, slot_at, unset};
use crate::disasm::{Line, listing};
use crate::engine::{Engine, Error, Result};
use crate::inject::{self, READ, SLOT, STUB};
use crate::location::Location;
use crate::memory::Memory;
use crate::trace::tracee;

/// Most catchers installed at once.
pub const MAX_HOOKS: usize = 16;

/// A hook in the game's code.
pub(super) struct Installed {
    at: u64,
    page: u64,
    stolen: Vec<u8>,
    patch: Vec<u8>,
    stub_len: u64,
    code: HookCode,
}

/// What an installed hook changed, disassembled: the game's instructions at the hook
/// address, what replaced them, and the stub they moved to.
#[derive(Clone, serde::Serialize)]
pub struct HookCode {
    /// Where the caught register is kept.
    pub slot: String,
    pub original: Vec<Line>,
    pub patch: Vec<Line>,
    pub stub: Vec<Line>,
}

impl Installed {
    /// Puts the original bytes back, with every thread stepped out of the stub. The page
    /// stays mapped, so a thread that still returns into it finds the stub.
    fn remove(&self, mem: &dyn Memory) -> std::io::Result<()> {
        let mut now = vec![0u8; self.patch.len()];
        // Not our patch any more (the module was unloaded and something else is there).
        if mem.read_at(self.at, &mut now) != now.len() || now != self.patch {
            return Ok(());
        }
        let stub = self.page + STUB;
        tracee(mem)?.patch_code(&[(self.at, &self.stolen)], &[(stub, stub + self.stub_len)])
    }
}

impl Catchers {
    pub(in crate::engine) fn installed(&self, name: &str) -> bool {
        self.hooks.contains_key(name)
    }

    pub(in crate::engine) fn hook_code(&self, name: &str) -> Option<HookCode> {
        self.hooks.get(name).map(|h| h.code.clone())
    }

    /// Puts the code of `mem`, the process being let go, back; a game that exited has
    /// nothing to restore.
    pub(in crate::engine) fn release(&mut self, mem: &dyn Memory) {
        for h in std::mem::take(&mut self.hooks).values() {
            let _ = h.remove(mem);
        }
    }

    /// Takes `name`'s hook out of the game in `mem`, if it has one.
    pub(super) fn unhook(&mut self, mem: Option<&dyn Memory>, name: &str) -> Result<()> {
        if let Some(mem) = mem
            && let Some(h) = self.hooks.remove(name)
            && let Err(e) = h.remove(mem)
        {
            self.hooks.insert(name.into(), h);
            return Err(Error::BadRequest(format!("restoring the game's code: {e}")));
        }
        Ok(())
    }
}

impl Engine {
    /// Hooks the game's code for catcher `$name`.
    pub fn install_catch(&self, name: &str) -> Result<()> {
        let mut st = self.lock();
        st.idle()?;
        let def = st
            .catchers
            .defs
            .get(name)
            .cloned()
            .ok_or_else(|| Error::BadRequest(format!("${name} is not a catcher")))?;
        let code = check_def(&def)?;
        let reg = inject::register(&def.register).expect("checked");
        let t = st.target()?;
        if st.catchers.hooks.contains_key(name) {
            return Ok(());
        }
        t.require_running()?;
        if st.catchers.hooks.len() >= MAX_HOOKS {
            return Err(Error::BadRequest(format!(
                "at most {MAX_HOOKS} catchers installed"
            )));
        }
        let (mem, at, _) = st.resolve_expr(&code)?;
        let cond = match &def.when {
            Some(w) => Some(inject::Cond {
                operand: match super::compared(&w.what).map_err(Error::BadRequest)? {
                    super::Compared::Reg(i) => inject::Operand::Reg(
                        inject::register(crate::regs::GPR_NAMES[i]).expect("checked"),
                    ),
                    super::Compared::Stack(o) => inject::Operand::Stack(o),
                },
                value: st
                    .resolve_expr(&Location::parse(&w.value, &[]).map_err(Error::BadRequest)?)?
                    .1,
            }),
            None => None,
        };
        if let Some((other, _)) = st
            .catchers
            .hooks
            .iter()
            .find(|(_, h)| at < h.at + h.patch.len() as u64 && h.at < at + READ as u64)
        {
            return Err(Error::BadRequest(format!(
                "${other} already hooks the code there"
            )));
        }
        let mut bytes = [0u8; READ];
        let n = mem.read_at(at, &mut bytes);
        let fail = |what: &str, e: std::io::Error| Error::BadRequest(format!("{what}: {e}"));
        let page = tracee(&*mem)
            .and_then(|t| t.alloc_near(at))
            .map_err(|e| fail("allocating memory in the game", e))?;
        let hook = inject::build(&bytes[..n], at, page, reg, cond).map_err(Error::BadRequest)?;
        // The page is new, so no thread runs it yet: write it before the jump exists.
        mem.write_at(page + SLOT, &[0; 8])
            .and_then(|()| mem.write_at(page + STUB, &hook.stub))
            .map_err(|e| fail("writing the stub", e))?;
        let end = at + hook.patch.len() as u64;
        tracee(&*mem)
            .and_then(|t| t.patch_code(&[(at, &hook.patch)], &[(at, end)]))
            .map_err(|e| fail("patching the game's code", e))?;
        let code = HookCode {
            slot: crate::value::fmt_addr(page + SLOT),
            original: listing(&hook.stolen, at),
            patch: listing(&hook.patch, at),
            stub: listing(&hook.stub, page + STUB),
        };
        st.catchers.hooks.insert(
            name.into(),
            Installed {
                at,
                page,
                code,
                stub_len: hook.stub.len() as u64,
                stolen: hook.stolen,
                patch: hook.patch,
            },
        );
        st.vars.insert(name.into(), slot_at(page + SLOT));
        Ok(())
    }

    /// Takes catcher `$name`'s hook out of the game's code; the definition stays.
    pub fn uninstall_catch(&self, name: &str) -> Result<()> {
        let mut st = self.lock();
        if !st.catchers.defs.contains_key(name) {
            return Err(Error::BadRequest(format!("${name} is not a catcher")));
        }
        st.idle()?;
        st.unhook(name)?;
        st.vars.insert(name.into(), unset());
        Ok(())
    }
}
