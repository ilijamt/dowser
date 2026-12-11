//! What the code injection features share: which code each one patched, a hook that
//! moves a function's first instructions to make room for `jmp stub` (catchers, the
//! unrandomizer), and taking such patches out again.

use std::collections::BTreeMap;

use super::{Error, Result, State};
use crate::inject::{self, Hook, JMP_LEN, PAGE, READ, STUB, Stolen};
use crate::memory::Memory;
use crate::trace::{Patch, tracee};

/// Which feature patched a range of the game's code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Owner {
    Catcher(String),
    Script(String),
    Speedhack,
    Unrandom(&'static str),
}

impl Owner {
    /// Why code it patched cannot be patched again.
    fn refusal(&self) -> String {
        match self {
            Owner::Catcher(name) => format!("${name} already hooks the code there"),
            Owner::Script(name) => format!("the script {name:?} already patched the code there"),
            Owner::Speedhack => "the speedhack hooks the code there".into(),
            Owner::Unrandom(id) => {
                format!("the unrandomizer hook for {id} already patched the code there")
            }
        }
    }
}

impl std::fmt::Display for Owner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Owner::Catcher(name) => write!(f, "catcher ${name}"),
            Owner::Script(name) => write!(f, "script {name:?}"),
            Owner::Speedhack => f.write_str("speedhack"),
            Owner::Unrandom(id) => write!(f, "unrandomizer {id}"),
        }
    }
}

/// A range of the game's code a feature patched.
pub(super) struct Patched {
    pub at: u64,
    pub len: usize,
    pub owner: Owner,
}

/// The patched ranges as `(address, length)`, as `resolve` takes them.
pub(super) fn ranges(p: &[Patched]) -> Vec<(u64, usize)> {
    p.iter().map(|p| (p.at, p.len)).collect()
}

/// Refuses `[at, at + len)` where `p` already patched, naming who did.
fn check_free(p: &[Patched], at: u64, len: usize) -> std::result::Result<(), String> {
    match p
        .iter()
        .find(|p| at < p.at + p.len as u64 && p.at < at + len as u64)
    {
        Some(p) => Err(p.owner.refusal()),
        None => Ok(()),
    }
}

/// The instructions a hook at `at` would move, where nothing in `occupied` patched them.
/// When they cannot be moved, the jump's own bytes are checked first, so code another
/// feature patched is refused as such.
pub(super) fn steal(
    mem: &dyn Memory,
    at: u64,
    occupied: &[Patched],
) -> std::result::Result<Stolen, String> {
    let mut code = [0u8; READ];
    let n = mem.read_at(at, &mut code);
    let stolen = inject::steal(&code[..n], at);
    let len = stolen.as_ref().map_or(JMP_LEN, |s| s.bytes().len());
    check_free(occupied, at, len)?;
    stolen
}

impl State {
    /// Every range of the game's code the injection features patched, except `except`'s
    /// (all of the speedhack's for `Owner::Speedhack`). Speedhack hooks a previous dowserd
    /// left in the game are taken over first, so they count too.
    pub(super) fn patched(&mut self, except: Option<&Owner>) -> Vec<Patched> {
        self.adopt_speedhack();
        let mut out = Vec::new();
        out.extend(self.catchers.occupied());
        out.extend(self.scripts.occupied());
        out.extend(self.speedhack.occupied());
        out.extend(self.unrandom.occupied());
        out.retain(|p| Some(&p.owner) != except);
        out
    }

    /// Lets go of the code every injection feature patched in `mem`, the process being
    /// released, in one stop of the game: the speedhack back to speed 1 (its hooks stay
    /// while a clock is ahead), then every patch out. Should that fail as a whole (a
    /// patch changed while the game was being stopped), each owner's goes on its own, so
    /// one cannot keep the others in. Failures are logged; the state is emptied either way.
    pub(super) fn release_patches(&mut self, mem: &dyn Memory) {
        let speedhack = self.speedhack.release(mem);
        let mut undo: Vec<(Owner, Patch<'_>)> = Vec::new();
        undo.extend(self.scripts.undo());
        undo.extend(self.unrandom.undo());
        undo.extend(self.catchers.undo());
        if let Some(on) = &speedhack {
            undo.extend(on.undo().into_iter().map(|p| (Owner::Speedhack, p)));
        }
        let all: Vec<Patch> = undo.iter().map(|&(_, p)| p).collect();
        let log_gone = |gone: &[u64]| {
            for at in gone {
                let owner = undo.iter().find(|(_, p)| p.at == *at).map(|(o, _)| o);
                if let Some(o) = owner {
                    eprintln!("dowserd: {o}: the code at 0x{at:x} changed since; left as it is");
                }
            }
        };
        match unpatch(mem, &all, &[]) {
            Ok(gone) => log_gone(&gone),
            Err(_) => {
                let mut owners: Vec<&Owner> = Vec::new();
                for (o, _) in &undo {
                    if !owners.contains(&o) {
                        owners.push(o);
                    }
                }
                for o in owners {
                    let mine: Vec<Patch> = undo
                        .iter()
                        .filter(|(w, _)| w == o)
                        .map(|&(_, p)| p)
                        .collect();
                    match unpatch(mem, &mine, &[]) {
                        Ok(gone) => log_gone(&gone),
                        Err(e) => eprintln!("dowserd: {o}: restoring the game's code failed: {e}"),
                    }
                }
            }
        }
        drop(undo);
        self.scripts.clear();
        self.unrandom.clear();
        self.catchers.clear();
    }
}

/// A hook in the game's code: `patch` (`jmp` to the stub on `page`, then NOPs) over the
/// `stolen` bytes at `at`.
pub(super) struct Installed {
    pub at: u64,
    pub page: u64,
    pub stolen: Vec<u8>,
    pub patch: Vec<u8>,
    pub stub_len: u64,
    /// Each moved instruction's address in the stub and in the game's code.
    pub moved: Vec<(u64, u64)>,
}

impl Installed {
    /// The stub's code range.
    pub fn stub(&self) -> (u64, u64) {
        (self.page + STUB, self.page + STUB + self.stub_len)
    }

    /// The patch that puts the original bytes back.
    pub fn undo(&self) -> Patch<'_> {
        Patch {
            at: self.at,
            expect: &self.patch,
            new: &self.stolen,
        }
    }
}

/// Takes `key`'s hook out of the game in `mem` and out of `hooks`; one that cannot be
/// taken out stays.
pub(super) fn take_out<K, Q, V>(
    hooks: &mut BTreeMap<K, V>,
    key: &Q,
    mem: &dyn Memory,
    hook: impl Fn(&V) -> &Installed,
) -> Result<()>
where
    K: Ord + std::borrow::Borrow<Q>,
    Q: Ord + ?Sized,
{
    if let Some(h) = hooks.get(key) {
        unpatch(mem, &[hook(h).undo()], &[])
            .map_err(|e| Error::BadRequest(format!("restoring the game's code: {e}")))?;
        hooks.remove(key);
    }
    Ok(())
}

/// Takes patches out: each `undo` (what was written as `expect`, the original bytes as
/// `new`) that is still there, in one `patch_code`. A thread on a patch's first byte is
/// fine (an instruction starts there in both); one past it (on a hook's NOPs, reached by
/// a branch into the stolen bytes) would end up inside an original instruction, so those
/// bytes are avoided, and `avoid` too. A stub needs no avoiding: its page stays mapped,
/// and it jumps back to an instruction boundary. A patch that is gone (the module was
/// unloaded and something else is there, or the game rewrote it) is left alone; their
/// addresses are returned.
pub(super) fn unpatch(
    mem: &dyn Memory,
    undo: &[Patch<'_>],
    avoid: &[(u64, u64)],
) -> std::io::Result<Vec<u64>> {
    let mut patches = Vec::new();
    let mut gone = Vec::new();
    let mut all = avoid.to_vec();
    for p in undo {
        let mut now = vec![0u8; p.expect.len()];
        if mem.read_at(p.at, &mut now) != now.len() || now != p.expect {
            gone.push(p.at);
            continue;
        }
        patches.push(*p);
        all.push((p.at + 1, p.at + p.expect.len() as u64));
    }
    if !patches.is_empty() {
        tracee(mem)?.patch_code(&patches, &all)?;
    }
    Ok(gone)
}

/// Hooks the code at `at` (64-bit, checked by the caller) where nothing in `occupied`
/// patched it: steals the instructions a jump replaces, maps a page near them, lets
/// `encode` build the hook on it (and the bytes that start the page, before the stub at
/// `STUB`), writes the page, then the jump. Returns the hook and its stub's bytes.
pub(super) fn install(
    mem: &dyn Memory,
    at: u64,
    occupied: &[Patched],
    encode: impl FnOnce(Stolen, u64) -> std::result::Result<(Vec<u8>, Hook), String>,
) -> Result<(Installed, Vec<u8>)> {
    let fail = |what: &str, e: std::io::Error| Error::BadRequest(format!("{what}: {e}"));
    // Every refusal comes before the page exists: a refused hook leaves nothing behind.
    let stolen = steal(mem, at, occupied).map_err(Error::BadRequest)?;
    let page = tracee(mem)
        .and_then(|t| t.alloc_near(at, PAGE))
        .map_err(|e| fail("allocating memory in the game", e))?;
    let (header, hook) = encode(stolen, page).map_err(Error::BadRequest)?;
    // The page is new, so no thread runs it yet: write it before the jump exists.
    if !header.is_empty() {
        mem.write_at(page, &header)
            .map_err(|e| fail("writing the stub", e))?;
    }
    mem.write_at(page + STUB, &hook.stub)
        .map_err(|e| fail("writing the stub", e))?;
    let end = at + hook.patch.len() as u64;
    let patch = Patch {
        at,
        expect: &hook.stolen,
        new: &hook.patch,
    };
    tracee(mem)
        .and_then(|t| t.patch_code(&[patch], &[(at, end)]))
        .map_err(|e| fail("patching the game's code", e))?;
    Ok((
        Installed {
            at,
            page,
            stub_len: hook.stub.len() as u64,
            moved: hook.moved,
            stolen: hook.stolen,
            patch: hook.patch,
        },
        hook.stub,
    ))
}
