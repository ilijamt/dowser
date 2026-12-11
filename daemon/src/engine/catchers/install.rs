//! Installing a catcher: the hook in the game's code, and taking it out again.

use super::{Catchers, check_def, slot_at, unset};
use crate::disasm::{Row, rows};
use crate::engine::{Engine, Error, Result};
use crate::inject::{self, READ, SLOT, STUB};
use crate::location::Location;
use crate::memory::Memory;
use crate::regs::Gpr;
use crate::trace::{Patch, tracee};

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
#[derive(Clone, serde::Serialize, utoipa::ToSchema)]
pub struct HookCode {
    /// Where the caught register is kept.
    pub slot: String,
    pub original: Vec<Row>,
    pub patch: Vec<Row>,
    pub stub: Vec<Row>,
}

impl Installed {
    /// Puts the original bytes back, with every thread stepped out of the stub and the
    /// patch. The page stays mapped, so a thread that still returns into it finds the
    /// stub.
    fn remove(&self, mem: &dyn Memory) -> std::io::Result<()> {
        let mut now = vec![0u8; self.patch.len()];
        // Not our patch any more (the module was unloaded and something else is there).
        if mem.read_at(self.at, &mut now) != now.len() || now != self.patch {
            return Ok(());
        }
        let stub = self.page + STUB;
        let patch = Patch {
            at: self.at,
            expect: &self.patch,
            new: &self.stolen,
        };
        // A thread on the jump's first byte is fine; one past it (on the NOPs, reached by
        // a branch into the stolen bytes) would end up inside an original instruction.
        let avoid = [
            (stub, stub + self.stub_len),
            (self.at + 1, self.at + self.patch.len() as u64),
        ];
        tracee(mem)?.patch_code(&[patch], &avoid)
    }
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

fn row_addr(r: &Row) -> Option<u64> {
    u64::from_str_radix(r.address.trim_start_matches("0x"), 16).ok()
}

impl Catchers {
    /// The code ranges installed hooks have patched.
    pub(in crate::engine) fn occupied(&self) -> Vec<(u64, usize)> {
        self.hooks.values().map(|h| (h.at, h.patch.len())).collect()
    }

    /// Every installed hook's stub, so find what writes can name code running there.
    pub(in crate::engine) fn moved(&self) -> Vec<Moved> {
        self.hooks
            .iter()
            .map(|(name, h)| {
                let start = h.page + STUB;
                // The stub ends with the moved instructions, then the jump back.
                let (orig, stub) = (&h.code.original, &h.code.stub);
                let map = stub
                    .len()
                    .checked_sub(orig.len() + 1)
                    .map(|first| {
                        stub[first..stub.len() - 1]
                            .iter()
                            .zip(orig)
                            .filter_map(|(s, o)| Some((row_addr(s)?, row_addr(o)?)))
                            .collect()
                    })
                    .unwrap_or_default();
                Moved {
                    var: name.clone(),
                    at: h.at,
                    start,
                    end: start + h.stub_len,
                    map,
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

    /// Puts the code of `mem`, the process being let go, back; a game that exited has
    /// nothing to restore.
    pub(in crate::engine) fn release(&mut self, mem: &dyn Memory) {
        for (name, h) in std::mem::take(&mut self.hooks) {
            if let Err(e) = h.remove(mem) {
                eprintln!(
                    "dowserd: catcher ${name}: restoring the code at 0x{:x} failed: {e}",
                    h.at
                );
            }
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
        if st
            .scripts
            .occupied("")
            .iter()
            .any(|&(a, l)| at < a + l as u64 && a < at + READ as u64)
        {
            return Err(Error::BadRequest(
                "an enabled script patched the code there".into(),
            ));
        }
        if st
            .speedhack
            .occupied()
            .iter()
            .any(|&(a, l)| at < a + l as u64 && a < at + READ as u64)
        {
            return Err(Error::BadRequest(
                "the speedhack hooks the code there".into(),
            ));
        }
        if st
            .unrandom
            .occupied()
            .iter()
            .any(|&(a, l)| at < a + l as u64 && a < at + READ as u64)
        {
            return Err(Error::BadRequest(
                "the unrandomizer hooked the code there".into(),
            ));
        }
        let mut bytes = [0u8; READ];
        let n = mem.read_at(at, &mut bytes);
        let fail = |what: &str, e: std::io::Error| Error::BadRequest(format!("{what}: {e}"));
        // Every refusal comes before the page exists: a refused hook leaves nothing behind.
        let stolen = inject::steal(&bytes[..n], at).map_err(Error::BadRequest)?;
        let page = tracee(&*mem)
            .and_then(|t| t.alloc_near(at, inject::PAGE))
            .map_err(|e| fail("allocating memory in the game", e))?;
        let hook = stolen.encode(page, reg, cond).map_err(Error::BadRequest)?;
        // The page is new, so no thread runs it yet: write it before the jump exists.
        mem.write_at(page + SLOT, &[0; 8])
            .and_then(|()| mem.write_at(page + STUB, &hook.stub))
            .map_err(|e| fail("writing the stub", e))?;
        let end = at + hook.patch.len() as u64;
        let patch = Patch {
            at,
            expect: &hook.stolen,
            new: &hook.patch,
        };
        tracee(&*mem)
            .and_then(|t| t.patch_code(&[patch], &[(at, end)]))
            .map_err(|e| fail("patching the game's code", e))?;
        let mods = st
            .target
            .as_mut()
            .expect("checked")
            .modules(std::iter::empty())
            .clone();
        let code = HookCode {
            slot: crate::value::fmt_addr(page + SLOT),
            original: rows(&*mem, &mods, &hook.stolen, at),
            patch: rows(&*mem, &mods, &hook.patch, at),
            stub: rows(&*mem, &mods, &hook.stub, page + STUB),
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
