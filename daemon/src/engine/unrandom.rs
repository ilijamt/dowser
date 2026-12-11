//! Feature `unrandomizer`: hooks that make a game's random number functions return the
//! chosen value (`unrandom.rs`). Installing and removing patch the game's code, as a
//! catcher does; the value is a plain write to each hook's page.

use std::collections::BTreeMap;

use serde::Serialize;

use super::*;
use crate::features::Feature;
use crate::inject::{self, READ};
use crate::modules::Modules;
use crate::modules::exports::{self, through_thunks};
use crate::trace::{Patch, tracee};
use crate::unrandom::{self, CALLS, CONFIG, Conv, Find, STUB, Setting, Source, TARGETS, Target};

/// Most hooks installed at once.
pub const MAX_HOOKS: usize = 16;

/// A hook in the game's code.
struct Installed {
    at: u64,
    page: u64,
    stolen: Vec<u8>,
    patch: Vec<u8>,
}

impl Installed {
    /// Puts the function's first bytes back. A thread in the stub returns to its caller,
    /// and the page stays mapped, so only the patch needs avoiding (past its first byte:
    /// a thread on the jump itself is fine).
    fn remove(&self, mem: &dyn Memory) -> std::io::Result<()> {
        let mut now = vec![0u8; self.patch.len()];
        // Not our patch any more (the module was unloaded and something else is there).
        if mem.read_at(self.at, &mut now) != now.len() || now != self.patch {
            return Ok(());
        }
        let patch = Patch {
            at: self.at,
            expect: &self.patch,
            new: &self.stolen,
        };
        let avoid = [(self.at + 1, self.at + self.patch.len() as u64)];
        tracee(mem)?.patch_code(&[patch], &avoid)
    }

    fn calls(&self, mem: &dyn Memory) -> u64 {
        let mut b = [0u8; 8];
        if mem.read_at(self.page + CALLS, &mut b) == 8 {
            u64::from_le_bytes(b)
        } else {
            0
        }
    }
}

/// The `unrandomizer` feature's state: the value, kept across attaches, and the hooks in
/// the attached game, by target id.
#[derive(Default)]
pub(super) struct Unrandom {
    setting: Setting,
    hooks: BTreeMap<&'static str, Installed>,
}

impl Unrandom {
    /// The code ranges the hooks patched.
    pub(super) fn occupied(&self) -> Vec<(u64, usize)> {
        self.hooks.values().map(|h| (h.at, h.patch.len())).collect()
    }

    /// Puts back the code of `mem`, the process being let go; a failure (the game exited,
    /// or changed the bytes since) is logged and the rest still go back. The value stays.
    pub(super) fn release(&mut self, mem: &dyn Memory) {
        for (id, h) in std::mem::take(&mut self.hooks) {
            if let Err(e) = h.remove(mem) {
                eprintln!(
                    "dowserd: unrandomizer {id}: restoring the code at 0x{:x} failed: {e}",
                    h.at
                );
            }
        }
    }
}

#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UnrandomView {
    pub mode: unrandom::Mode,
    pub fraction: f64,
    pub targets: Vec<TargetView>,
    /// Why no Unity or Quantum target is listed (not an IL2CPP game, `unity` off), else
    /// null.
    pub unity_error: Option<String>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct TargetView {
    pub id: &'static str,
    pub kind: Source,
    pub name: &'static str,
    /// What the function returns.
    pub range: &'static str,
    pub address: Option<String>,
    #[serde(rename = "static", skip_serializing_if = "Option::is_none")]
    pub static_name: Option<String>,
    pub installed: bool,
    /// Calls since the hook went in (0 while not installed).
    pub calls: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A target found in the game: its code, or why it cannot be hooked now, and the calling
/// convention its module uses.
type Found = (&'static Target, std::result::Result<u64, String>, Conv);

impl State {
    /// Refuses where the game cannot be patched now: a job (find what writes holds
    /// ptrace), or the game paused by the user.
    fn unrandom_patchable(&self) -> Result<()> {
        self.idle()?;
        self.target()?.require_running()
    }
}

/// Whether the process runs Windows code (Proton): it maps PE images. Its `libc.so.6` is
/// then Wine's and the Steam runtime's, never the game's.
fn windows(mods: &Modules) -> bool {
    mods.images().any(|m| {
        let n = m.name.to_ascii_lowercase();
        n.ends_with(".dll") || n.ends_with(".exe")
    })
}

impl Engine {
    /// The targets this game has: IL2CPP methods found by name, and exports; the reason
    /// when no IL2CPP target can be looked for (not an IL2CPP game, `unity` off).
    fn unrandom_targets(&self) -> Result<(Vec<Found>, Option<String>)> {
        let mut found: Vec<Found> = Vec::new();
        let unity_error = match self.unity() {
            Ok((mem, u, _)) => {
                let conv = Conv::of(u.format());
                let quantum = self.features.has(Feature::Quantum);
                for t in TARGETS {
                    let Find::Method {
                        class,
                        method,
                        params,
                        instance,
                    } = t.find
                    else {
                        continue;
                    };
                    if t.source == Source::Quantum && !quantum {
                        continue;
                    }
                    if let Some(code) = u.method_code(&*mem, class, method, params, instance) {
                        found.push((t, code, conv));
                    }
                }
                None
            }
            Err(Error::BadRequest(e)) => Some(e),
            Err(e) => return Err(e),
        };
        let (mem, mods) = {
            let mut st = self.lock();
            let t = st.target_mut()?;
            (t.mem.clone(), t.modules(std::iter::empty()).clone())
        };
        let windows = windows(&mods);
        // A thunk leads into another module's code; a hook's jump leads out of every
        // module, and is not followed.
        let in_module = |t: u64| mods.images().any(|m| (m.start..m.end).contains(&t));
        for t in TARGETS {
            let Find::Export { module, name } = t.find else {
                continue;
            };
            let elf = module.contains(".so");
            if elf == windows {
                continue;
            }
            let Ok(addr) = exports::export(&*mem, &mods, module, name) else {
                continue;
            };
            let at = through_thunks(&*mem, addr, &in_module);
            let conv = if elf { Conv::SysV } else { Conv::Win64 };
            found.push((t, Ok(at), conv));
        }
        // The compiler folds identical methods into one function (in one game
        // `Range(int,int)` and `RandomRangeInt`), and exports lead to the same code: one
        // hook covers both.
        for i in 1..found.len() {
            let Ok(at) = found[i].1 else { continue };
            if let Some((first, _, _)) = found[..i].iter().find(|(_, c, _)| *c == Ok(at)) {
                found[i].1 = Err(format!(
                    "the same function as {}: its hook covers this one too",
                    first.name
                ));
            }
        }
        Ok((found, unity_error))
    }

    /// The value and every target of the attached game, with its hook's call count.
    pub fn unrandomizer(&self) -> Result<UnrandomView> {
        self.lock().target()?;
        let (found, unity_error) = self.unrandom_targets()?;
        let mut st = self.lock();
        let mods = st.target_mut()?.modules(std::iter::empty()).clone();
        let mem = st.target()?.mem.clone();
        let u = &st.unrandom;
        let mut targets: Vec<TargetView> = found
            .into_iter()
            .map(|(t, code, _)| {
                let h = u.hooks.get(t.id);
                // An installed hook stays listed where it went in.
                let at = h.map(|h| h.at).or(code.as_ref().ok().copied());
                TargetView {
                    id: t.id,
                    kind: t.source,
                    name: t.name,
                    range: t.range,
                    address: at.map(fmt_addr),
                    static_name: at.and_then(|a| mods.static_name(a)),
                    installed: h.is_some(),
                    calls: h.map_or(0, |h| h.calls(&*mem)),
                    error: code.err().filter(|_| h.is_none()),
                }
            })
            .collect();
        // Hooks whose method is not found now still show, so they can be switched off.
        for (&id, h) in &u.hooks {
            if !targets.iter().any(|t| t.id == id) {
                let t = unrandom::target(id).expect("hooks are table targets");
                targets.push(TargetView {
                    id,
                    kind: t.source,
                    name: t.name,
                    range: t.range,
                    address: Some(fmt_addr(h.at)),
                    static_name: mods.static_name(h.at),
                    installed: true,
                    calls: h.calls(&*mem),
                    error: None,
                });
            }
        }
        targets.sort_by_key(|v| TARGETS.iter().position(|t| t.id == v.id));
        Ok(UnrandomView {
            mode: u.setting.mode,
            fraction: u.setting.fraction,
            targets,
            unity_error,
        })
    }

    /// Sets the value every hook returns, written into each hook's page at once: no
    /// ptrace stop, so also while the game is paused or a job runs.
    pub fn set_unrandom(&self, s: Setting) -> Result<()> {
        s.check().map_err(Error::BadRequest)?;
        let mut st = self.lock();
        st.unrandom.setting = s;
        let Some(t) = &st.target else {
            return Ok(());
        };
        for (id, h) in &st.unrandom.hooks {
            t.mem.write_at(h.page + CONFIG, &s.config()).map_err(|e| {
                Error::Failed(format!("writing the value for {id} into the game: {e}"))
            })?;
        }
        Ok(())
    }

    /// Hooks target `id` in the game's code.
    pub fn install_unrandom(&self, id: &str) -> Result<()> {
        let target =
            unrandom::target(id).ok_or_else(|| Error::NotFound(format!("no target {id}")))?;
        let session = {
            let st = self.lock();
            st.unrandom_patchable()?;
            if st.unrandom.hooks.contains_key(target.id) {
                return Ok(());
            }
            st.target()?.session
        };
        // Finding the methods may read megabytes the first time: without the lock.
        let (found, unity_error) = self.unrandom_targets()?;
        let (at, conv) = match found.into_iter().find(|(t, _, _)| t.id == target.id) {
            Some((_, Ok(at), conv)) => (at, conv),
            Some((_, Err(e), _)) => return Err(Error::BadRequest(e)),
            None => {
                return Err(Error::BadRequest(
                    unity_error
                        .filter(|_| target.source != Source::Crt)
                        .unwrap_or_else(|| format!("this game has no {}", target.name)),
                ));
            }
        };
        let mut st = self.lock();
        st.same_session(session)?;
        st.unrandom_patchable()?;
        if st.unrandom.hooks.contains_key(target.id) {
            return Ok(());
        }
        if st.unrandom.hooks.len() >= MAX_HOOKS {
            return Err(Error::BadRequest(format!(
                "at most {MAX_HOOKS} unrandomizer hooks installed"
            )));
        }
        let t = st.target_mut()?;
        // The stub and the jump are 64-bit code; over 32-bit code they would crash it.
        if t.modules(std::iter::empty()).ptr_size == 4 {
            return Err(Error::BadRequest(
                "the unrandomizer needs 64-bit code; this game is 32-bit".into(),
            ));
        }
        let mem = t.mem.clone();
        let near = |&(a, l): &(u64, usize)| at < a + l as u64 && a < at + READ as u64;
        if let Some((other, _)) = st
            .unrandom
            .hooks
            .iter()
            .find(|(_, h)| near(&(h.at, h.patch.len())))
        {
            return Err(Error::BadRequest(format!(
                "the hook for {other} already patched the code there"
            )));
        }
        if st.catchers.occupied().iter().any(near) {
            return Err(Error::BadRequest(
                "a catcher already hooks the code there".into(),
            ));
        }
        if st.scripts.occupied("").iter().any(near) {
            return Err(Error::BadRequest(
                "an enabled script patched the code there".into(),
            ));
        }
        if st.speedhack.occupied().iter().any(near) {
            return Err(Error::BadRequest(
                "the speedhack hooks the code there".into(),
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
        let hook = unrandom::encode(&stolen, page, target, conv).map_err(Error::BadRequest)?;
        // The page is new, so no thread runs it yet: write it before the jump exists.
        mem.write_at(page, &unrandom::header(&st.unrandom.setting))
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
        st.unrandom.hooks.insert(
            target.id,
            Installed {
                at,
                page,
                stolen: hook.stolen,
                patch: hook.patch,
            },
        );
        Ok(())
    }

    /// Takes target `id`'s hook out of the game's code: the function draws its own
    /// numbers again from the next call.
    pub fn uninstall_unrandom(&self, id: &str) -> Result<()> {
        let target =
            unrandom::target(id).ok_or_else(|| Error::NotFound(format!("no target {id}")))?;
        let mut st = self.lock();
        st.target()?;
        if !st.unrandom.hooks.contains_key(target.id) {
            return Ok(());
        }
        st.unrandom_patchable()?;
        let mem = st.target()?.mem.clone();
        let h = st.unrandom.hooks.remove(target.id).expect("checked");
        if let Err(e) = h.remove(&*mem) {
            st.unrandom.hooks.insert(target.id, h);
            return Err(Error::BadRequest(format!("restoring the game's code: {e}")));
        }
        Ok(())
    }
}
