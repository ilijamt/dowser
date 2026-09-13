//! Pointer catchers: a variable filled by a hook on an instruction of the game, which
//! stores one register in a slot every time it runs.

use serde::{Deserialize, Serialize};

use super::{Engine, Error, Result, fmt_addr};
use crate::inject::{self, READ, SLOT, STUB};
use crate::location::{Location, MAX_VARS, check_var_name};
use crate::memory::Memory;

/// Most catchers installed at once.
pub const MAX_HOOKS: usize = 16;

/// What a catcher catches: `register` when the instruction at `code` runs.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CatchDef {
    /// `0x...` or `module+offset`.
    pub code: String,
    pub register: String,
}

/// A hook in the game's code.
pub struct Installed {
    at: u64,
    page: u64,
    stolen: Vec<u8>,
    patch: Vec<u8>,
    stub_len: u64,
}

impl Installed {
    /// Puts the original bytes back, with every thread stepped out of the stub. The page
    /// stays mapped, so a thread that still returns into it finds the stub.
    pub fn remove(&self, mem: &dyn Memory) -> std::io::Result<()> {
        let mut now = vec![0u8; self.patch.len()];
        // Not our patch any more (the module was unloaded and something else is there).
        if mem.read_at(self.at, &mut now) != now.len() || now != self.patch {
            return Ok(());
        }
        let stub = self.page + STUB;
        mem.patch_code(&[(self.at, &self.stolen)], &[(stub, stub + self.stub_len)])
    }
}

/// A location that never resolves: a catcher's variable before it is installed.
pub(super) fn unset() -> Location {
    Location::parse("0x0", &["0x0".into()]).expect("a valid location")
}

fn slot(page: u64) -> Location {
    Location::parse(&fmt_addr(page + SLOT), &["0x0".into()]).expect("a valid location")
}

pub(super) fn check_def(def: &CatchDef) -> Result<Location> {
    inject::register(&def.register).ok_or_else(|| {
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
        Self::target_mem(&st)?;
        if !st.vars.contains_key(name) && st.vars.len() >= MAX_VARS {
            return Err(Error::BadRequest(format!("at most {MAX_VARS} variables")));
        }
        st.drop_catch(name)?;
        st.catches.insert(name.into(), def);
        st.vars.insert(name.into(), unset());
        Ok(())
    }

    /// Hooks the game's code for catcher `$name`.
    pub fn install_catch(&self, name: &str) -> Result<()> {
        let mut st = self.lock();
        st.idle()?;
        let def = st
            .catches
            .get(name)
            .cloned()
            .ok_or_else(|| Error::BadRequest(format!("${name} is not a catcher")))?;
        let code = check_def(&def)?;
        let reg = inject::register(&def.register).expect("checked");
        let t = st
            .target
            .as_mut()
            .ok_or_else(|| Error::BadRequest("attach to a process first".into()))?;
        if t.hooks.contains_key(name) {
            return Ok(());
        }
        if t.paused {
            return Err(Error::BadRequest(
                "the game is paused; resume it first".into(),
            ));
        }
        if t.hooks.len() >= MAX_HOOKS {
            return Err(Error::BadRequest(format!(
                "at most {MAX_HOOKS} catchers installed"
            )));
        }
        let mem = t.mem.clone();
        let mods = t.modules(code.needs_module().into_iter());
        let at = code
            .resolve(&*mem, mods)
            .ok_or_else(|| Error::BadRequest(format!("no module for {:?}", def.code)))?;
        if let Some((other, _)) = t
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
        let page = mem
            .alloc_near(at)
            .map_err(|e| fail("allocating memory in the game", e))?;
        let hook = inject::build(&bytes[..n], at, page, reg).map_err(Error::BadRequest)?;
        // The page is new, so no thread runs it yet: write it before the jump exists.
        mem.write_at(page + SLOT, &[0; 8])
            .and_then(|()| mem.write_at(page + STUB, &hook.stub))
            .map_err(|e| fail("writing the stub", e))?;
        let end = at + hook.patch.len() as u64;
        mem.patch_code(&[(at, &hook.patch)], &[(at, end)])
            .map_err(|e| fail("patching the game's code", e))?;
        t.hooks.insert(
            name.into(),
            Installed {
                at,
                page,
                stub_len: hook.stub.len() as u64,
                stolen: hook.stolen,
                patch: hook.patch,
            },
        );
        st.vars.insert(name.into(), slot(page));
        Ok(())
    }

    /// Takes catcher `$name`'s hook out of the game's code; the definition stays.
    pub fn uninstall_catch(&self, name: &str) -> Result<()> {
        let mut st = self.lock();
        if !st.catches.contains_key(name) {
            return Err(Error::BadRequest(format!("${name} is not a catcher")));
        }
        st.idle()?;
        st.unhook(name)?;
        st.vars.insert(name.into(), unset());
        Ok(())
    }

    /// Whether catcher `$name` is installed now.
    pub(super) fn catch_installed(st: &super::State, name: &str) -> bool {
        st.target
            .as_ref()
            .is_some_and(|t| t.hooks.contains_key(name))
    }
}

impl super::State {
    /// Removes `name`'s hook from the game, if it has one.
    fn unhook(&mut self, name: &str) -> Result<()> {
        if let Some(t) = self.target.as_mut()
            && let Some(h) = t.hooks.remove(name)
            && let Err(e) = h.remove(&*t.mem)
        {
            t.hooks.insert(name.into(), h);
            return Err(Error::BadRequest(format!("restoring the game's code: {e}")));
        }
        Ok(())
    }

    /// Forgets `name` as a catcher, removing its hook first.
    pub(super) fn drop_catch(&mut self, name: &str) -> Result<()> {
        if self.catches.contains_key(name) {
            self.idle()?;
            self.unhook(name)?;
            self.catches.remove(name);
        }
        Ok(())
    }
}
