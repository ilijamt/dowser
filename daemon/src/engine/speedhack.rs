//! Feature `speedhack`: the game's clocks at another speed. The time
//! functions are found by their exported names on every request (`targets`); the first
//! `set_speed` hooks them all in one `patch_code`, and later speed changes are two memory
//! writes. Taking the hooks out would turn a clock that ran ahead back, so `remove` and
//! releasing the process leave them in the game (at speed 1) while any clock is ahead; a
//! later attach takes them over from the page behind a hook (`adopt`).

use serde::Serialize;

use super::*;
use crate::inject::{self, PAGE, READ};
use crate::modules::exports::{self, through_thunks};
use crate::speedhack::{
    self as sh, Built, Desc, GEN, Kind, LINES, MAX_HOOKS, P_COUNT, SPEED, TABLE, fake,
};
use crate::trace::{Patch, tracee};

/// Hooks dowser put in the game, and the speed it wants.
struct On {
    /// The state page: header, speed, generation and one line per hook.
    state: u64,
    generation: u64,
    /// Q32.32.
    speed: u64,
    hooks: Vec<Hooked>,
}

struct Hooked {
    desc: Desc,
    patch: Vec<u8>,
    /// Its line on the state page.
    line: usize,
}

/// The `speedhack` feature's state.
#[derive(Default)]
pub(super) struct Speedhack {
    on: Option<On>,
    /// Looked for hooks a previous dowserd left in this process (once per attach).
    looked: bool,
}

/// A time function the game maps, at the code its exports lead to.
struct Target {
    at: u64,
    kind: Kind,
    clock: &'static str,
    /// `module!name` of every table entry that leads here.
    exports: Vec<String>,
    /// The state page, when a speedhack hook is already there.
    hooked: Option<u64>,
    /// Another target this one calls: hooking it too would scale its time twice.
    via: Option<u64>,
}

/// The table's functions in the attached game, and the entries it does not map.
fn targets(mem: &dyn Memory, mods: &Modules) -> (Vec<Target>, Vec<String>) {
    let ours = |t: u64| sh::state_of(mem, t & !(PAGE - 1));
    // A thunk leads to another module's code; a hook's jump (ours, a catcher's, a
    // script's) leads out of every module, and is not followed.
    let in_module = |t: u64| mods.images().any(|m| (m.start..m.end).contains(&t));
    let mut out: Vec<Target> = Vec::new();
    let mut missing = Vec::new();
    for f in TABLE {
        let name = format!("{}!{}", f.module, f.export);
        let Ok(addr) = exports::export(mem, mods, f.module, f.export) else {
            missing.push(name);
            continue;
        };
        let at = through_thunks(mem, addr, &in_module);
        match out.iter_mut().find(|t| t.at == at) {
            Some(t) => t.exports.push(name),
            None => out.push(Target {
                at,
                kind: f.kind,
                clock: f.clock,
                exports: vec![name],
                hooked: exports::jump_target(mem, at).and_then(ours),
                via: None,
            }),
        }
    }
    // Hook the bottom of each chain only.
    let ats: Vec<u64> = out.iter().map(|t| t.at).collect();
    for t in out.iter_mut().filter(|t| t.hooked.is_none()) {
        t.via = sh::walk(mem, t.at).calls.into_iter().find_map(|c| {
            let c = through_thunks(mem, c, &in_module);
            (c != t.at && ats.contains(&c)).then_some(c)
        });
    }
    (out, missing)
}

/// The function's name and module where its code is (the export there, else the first).
fn name_of(t: &Target, mods: &Modules) -> (String, String) {
    let module = mods
        .images()
        .find(|m| (m.start..m.end).contains(&t.at))
        .map(|m| m.name.clone())
        .unwrap_or_default();
    let pick = t
        .exports
        .iter()
        .find(|e| {
            e.split('!')
                .next()
                .is_some_and(|m| m.eq_ignore_ascii_case(&module))
        })
        .unwrap_or(&t.exports[0]);
    let function = pick.split('!').nth(1).unwrap_or(pick).to_string();
    (function, module)
}

/// The bytes a hook at `t` would steal, or why it cannot be hooked. Reads only.
fn plan(
    mem: &dyn Memory,
    t: &Target,
    occupied: &[(u64, usize)],
) -> std::result::Result<inject::Stolen, String> {
    if occupied
        .iter()
        .any(|&(a, l)| t.at < a + l as u64 && a < t.at + READ as u64)
    {
        return Err(
            "a catcher, an enabled script or the unrandomizer patched the code there".into(),
        );
    }
    let mut code = [0u8; READ];
    let n = mem.read_at(t.at, &mut code);
    let stolen = inject::steal(&code[..n], t.at)?;
    sh::check_stolen(&stolen)?;
    let end = t.at + stolen.bytes().len() as u64;
    // A jump back to the start (a retry loop) would run the stub again inside the call and
    // scale the time twice; one into the moved bytes would land in the patch.
    if let Some(b) = sh::walk(mem, t.at)
        .branches
        .into_iter()
        .find(|b| (t.at..end).contains(b))
    {
        return Err(format!(
            "its code jumps back to 0x{b:x}, within the bytes a hook replaces"
        ));
    }
    Ok(stolen)
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct HookView {
    /// Where its code is: the export there, and its module.
    pub function: String,
    pub module: String,
    pub address: String,
    #[serde(rename = "static", skip_serializing_if = "Option::is_none")]
    pub static_name: Option<String>,
    pub clock: &'static str,
    /// Every `module!name` that leads to this code.
    pub exports: Vec<String>,
    pub installed: bool,
    /// Calls since it was hooked (approximate: counted without a lock).
    pub calls: u64,
    /// Why it cannot be hooked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A function left alone because its code calls a hooked one.
#[derive(Serialize, utoipa::ToSchema)]
pub struct CoveredView {
    pub function: String,
    pub module: String,
    /// The hooked function it calls.
    pub via: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct SpeedView {
    pub speed: f64,
    pub installed: bool,
    /// Whether taking the hooks out now would turn a clock of the game back.
    pub ahead: bool,
    pub hooks: Vec<HookView>,
    pub covered: Vec<CoveredView>,
    /// `module!name` of table functions the game does not map.
    pub missing: Vec<String>,
    /// Why this game cannot have the speedhack (native Linux, 32-bit), if so.
    pub unsupported: Option<String>,
}

/// Status `speedhack`, while hooks are in.
#[derive(Serialize, utoipa::ToSchema)]
pub struct SpeedStatus {
    pub speed: f64,
}

/// Why the speedhack does not apply to this game, if it does not.
fn unsupported(mods: &Modules) -> Option<String> {
    if mods.ptr_size == 4 {
        return Some("32-bit games are not supported by the speedhack".into());
    }
    if mods.find("ntdll.dll").is_none() {
        return Some(
            "the speedhack hooks the Windows time functions of Proton games; native Linux games are not supported yet"
                .into(),
        );
    }
    None
}

fn read_line(mem: &dyn Memory, state: u64, line: usize) -> fake::Line {
    let mut b = [0u8; 0x30];
    mem.read_at(sh::line_at(state, line), &mut b);
    fake::read(&b, 0)
}

impl On {
    fn ahead(&self, mem: &dyn Memory) -> bool {
        self.hooks
            .iter()
            .any(|h| read_line(mem, self.state, h.line).ahead(h.desc.kind.wide()))
    }

    /// The wanted speed, then its generation: the stub reads them in the other order.
    fn write_speed(&mut self, mem: &dyn Memory, speed: u64) -> Result<()> {
        let fail = |e: std::io::Error| Error::BadRequest(format!("writing the speed: {e}"));
        mem.write_at(self.state + SPEED, &speed.to_le_bytes())
            .map_err(fail)?;
        self.speed = speed;
        self.generation += 1;
        mem.write_at(self.state + GEN, &self.generation.to_le_bytes())
            .map_err(fail)
    }

    /// Puts every function's original bytes back, threads stepped off the patches past
    /// their first byte. The pages stay: a thread inside a stub returns through it.
    fn remove(&self, mem: &dyn Memory) -> std::io::Result<()> {
        let mut patches = Vec::new();
        let mut avoid = Vec::new();
        for h in &self.hooks {
            let mut now = vec![0u8; h.patch.len()];
            // Not our patch any more (the module was unloaded): nothing to put back.
            if mem.read_at(h.desc.at, &mut now) != now.len() || now != h.patch {
                continue;
            }
            patches.push(Patch {
                at: h.desc.at,
                expect: &h.patch,
                new: &h.desc.stolen,
            });
            avoid.push((h.desc.at + 1, h.desc.at + h.patch.len() as u64));
        }
        if patches.is_empty() {
            return Ok(());
        }
        tracee(mem)?.patch_code(&patches, &avoid)
    }
}

impl Speedhack {
    /// The code ranges the hooks patched.
    pub(super) fn occupied(&self) -> Vec<(u64, usize)> {
        self.on
            .iter()
            .flat_map(|o| o.hooks.iter().map(|h| (h.desc.at, h.patch.len())))
            .collect()
    }

    pub(super) fn status(&self) -> Option<SpeedStatus> {
        self.on.as_ref().map(|o| SpeedStatus {
            speed: sh::from_q32(o.speed),
        })
    }

    /// Lets go of `mem`, the process being released: back to speed 1, and the hooks out
    /// unless a clock is ahead of real time (then they stay until the game exits, logged).
    pub(super) fn release(&mut self, mem: &dyn Memory) {
        let Some(mut on) = self.on.take() else {
            return;
        };
        if let Err(e) = on.write_speed(mem, sh::ONE) {
            eprintln!("dowserd: speedhack: {}", e.message());
        }
        if on.ahead(mem) {
            eprintln!(
                "dowserd: speedhack: the game's clock is ahead of real time; its hooks stay in the game at normal speed until it exits"
            );
            return;
        }
        if let Err(e) = on.remove(mem) {
            eprintln!("dowserd: speedhack: putting the time functions back failed: {e}");
        }
    }
}

impl State {
    /// The attached game's memory and module list, with the time functions' modules
    /// reloaded when one is missing (winmm loads late).
    fn speed_target(&mut self) -> Result<(Arc<dyn Memory>, Arc<Modules>)> {
        let t = self.target_mut()?;
        let mods = t.modules(TABLE.iter().map(|f| f.module)).clone();
        Ok((t.mem.clone(), mods))
    }

    /// Takes over hooks a previous dowserd left in this game (found by the page behind a
    /// hook's jump), once per attach.
    fn adopt_speedhack(&mut self, mem: &dyn Memory, mods: &Modules) {
        if self.speedhack.on.is_some() || self.speedhack.looked {
            return;
        }
        self.speedhack.looked = true;
        let (targets, _) = targets(mem, mods);
        let Some(state) = targets.iter().find_map(|t| t.hooked) else {
            return;
        };
        let q = |at: u64| {
            let mut b = [0u8; 8];
            (mem.read_at(at, &mut b) == 8).then(|| u64::from_le_bytes(b))
        };
        let mut count = [0u8; 4];
        mem.read_at(state + P_COUNT, &mut count);
        let count = (u32::from_le_bytes(count) as usize).min(MAX_HOOKS);
        let hooks: Vec<Hooked> =
            (0..count)
                .filter_map(|line| {
                    let desc = Desc::read(mem, state, line)?;
                    let patch = desc.patch()?;
                    let mut now = vec![0u8; patch.len()];
                    // Only hooks still in place.
                    (mem.read_at(desc.at, &mut now) == now.len() && now == patch)
                        .then_some(Hooked { desc, patch, line })
                })
                .collect();
        if hooks.is_empty() {
            return;
        }
        eprintln!(
            "dowserd: speedhack: took over {} hooks a previous dowserd left in the game",
            hooks.len()
        );
        self.speedhack.on = Some(On {
            state,
            generation: q(state + GEN).unwrap_or(0),
            speed: q(state + SPEED).unwrap_or(sh::ONE),
            hooks,
        });
    }

    fn speed_view(&mut self) -> Result<SpeedView> {
        let (mem, mods) = self.speed_target()?;
        self.adopt_speedhack(&*mem, &mods);
        let (targets, missing) = targets(&*mem, &mods);
        let mut occupied = self.catchers.occupied();
        occupied.extend(self.scripts.occupied(""));
        occupied.extend(self.unrandom.occupied());
        let on = self.speedhack.on.as_ref();
        let by_at: std::collections::HashMap<u64, &Target> =
            targets.iter().map(|t| (t.at, t)).collect();
        let mut hooks = Vec::new();
        let mut covered = Vec::new();
        for t in &targets {
            let (function, module) = name_of(t, &mods);
            if let Some(via) = t.via.and_then(|v| by_at.get(&v)) {
                covered.push(CoveredView {
                    function,
                    module,
                    via: name_of(via, &mods).0,
                });
                continue;
            }
            let hook = on.and_then(|o| o.hooks.iter().find(|h| h.desc.at == t.at));
            hooks.push(HookView {
                function,
                module,
                address: fmt_addr(t.at),
                static_name: mods.static_name(t.at),
                clock: t.clock,
                exports: t.exports.clone(),
                installed: hook.is_some(),
                calls: match (on, hook) {
                    (Some(o), Some(h)) => read_line(&*mem, o.state, h.line).calls,
                    _ => 0,
                },
                error: match (on, hook) {
                    (_, Some(_)) => None,
                    (Some(_), None) => Some("not hooked when the speedhack was installed".into()),
                    (None, None) => plan(&*mem, t, &occupied).err(),
                },
            });
        }
        Ok(SpeedView {
            speed: on.map_or(1.0, |o| sh::from_q32(o.speed)),
            installed: on.is_some(),
            ahead: on.is_some_and(|o| o.ahead(&*mem)),
            hooks,
            covered,
            missing,
            unsupported: unsupported(&mods),
        })
    }

    /// Hooks every time function that can be, at `speed`, all or nothing.
    fn install_speedhack(&mut self, speed: u64) -> Result<()> {
        self.idle()?;
        self.target()?.require_running()?;
        let (mem, mods) = self.speed_target()?;
        if let Some(why) = unsupported(&mods) {
            return Err(Error::BadRequest(why));
        }
        let mut occupied = self.catchers.occupied();
        occupied.extend(self.scripts.occupied(""));
        occupied.extend(self.unrandom.occupied());
        let (targets, _) = targets(&*mem, &mods);
        let mut planned = Vec::new();
        let mut refused = Vec::new();
        for t in targets
            .iter()
            .filter(|t| t.via.is_none() && t.hooked.is_none())
        {
            match plan(&*mem, t, &occupied) {
                Ok(s) => planned.push((t, s)),
                Err(e) => refused.push(format!("{}: {e}", name_of(t, &mods).0)),
            }
        }
        if planned.is_empty() {
            let why = if refused.is_empty() {
                "the game maps none of the time functions".to_string()
            } else {
                refused.join("; ")
            };
            return Err(Error::BadRequest(format!("nothing to hook: {why}")));
        }
        planned.truncate(MAX_HOOKS);
        let t = tracee(&*mem)
            .map_err(|e| Error::BadRequest(format!("hooking the time functions: {e}")))?;
        let fail = |what: &str, e: std::io::Error| Error::BadRequest(format!("{what}: {e}"));

        // The state page near the first function; each hook's code on a page it reaches.
        let state = t
            .alloc_near(planned[0].0.at, PAGE)
            .map_err(|e| fail("allocating memory in the game", e))?;
        // (page, next free byte, its bytes)
        let mut pages: Vec<(u64, u64, Vec<u8>)> =
            vec![(state, sh::STATE_CODE, state_page(state, speed))];
        let mut hooks = Vec::new();
        for (line, (target, stolen)) in planned.iter().enumerate() {
            let build = |page: u64, free: u64| -> Option<Built> {
                let b =
                    sh::hook_code(stolen, target.at, target.kind, state, line, page + free).ok()?;
                let fits = free + b.bytes.len() as u64 <= PAGE;
                let desc = Desc {
                    at: target.at,
                    stub: b.stub,
                    kind: target.kind,
                    stolen: stolen.bytes().to_vec(),
                };
                (fits && desc.patch().is_some()).then_some(b)
            };
            let found = pages
                .iter()
                .position(|(p, free, _)| build(*p, *free).is_some());
            let i = match found {
                Some(i) => i,
                None => {
                    let p = t
                        .alloc_near(target.at, PAGE)
                        .map_err(|e| fail("allocating memory in the game", e))?;
                    let mut bytes = vec![0u8; PAGE as usize];
                    bytes[..0x18].copy_from_slice(&sh::page_header(state));
                    pages.push((p, sh::PAGE_CODE, bytes));
                    pages.len() - 1
                }
            };
            let (page, free, bytes) = &mut pages[i];
            let b = build(*page, *free).ok_or_else(|| {
                Error::BadRequest(format!(
                    "{}: its hook does not fit a page within reach",
                    name_of(target, &mods).0
                ))
            })?;
            let o = *free as usize;
            bytes[o..o + b.bytes.len()].copy_from_slice(&b.bytes);
            *free = (*free + b.bytes.len() as u64).next_multiple_of(16);
            let desc = Desc {
                at: target.at,
                stub: b.stub,
                kind: target.kind,
                stolen: stolen.bytes().to_vec(),
            };
            let d = desc.bytes();
            let at = (LINES + sh::LINE * line as u64) as usize + 0x40;
            pages[0].2[at..at + d.len()].copy_from_slice(&d);
            hooks.push(Hooked {
                patch: desc.patch().expect("checked"),
                desc,
                line,
            });
        }
        pages[0].2[P_COUNT as usize..P_COUNT as usize + 4]
            .copy_from_slice(&(hooks.len() as u32).to_le_bytes());
        // The pages are new, so no thread runs them yet: written before any jump there.
        for (page, _, bytes) in &pages {
            mem.write_at(*page, bytes)
                .map_err(|e| fail("writing the hooks' code", e))?;
        }
        let patches: Vec<Patch> = hooks
            .iter()
            .map(|h| Patch {
                at: h.desc.at,
                expect: &h.desc.stolen,
                new: &h.patch,
            })
            .collect();
        let avoid: Vec<(u64, u64)> = hooks
            .iter()
            .map(|h| (h.desc.at, h.desc.at + h.patch.len() as u64))
            .collect();
        t.patch_code(&patches, &avoid)
            .map_err(|e| fail("patching the game's code", e))?;
        self.speedhack.on = Some(On {
            state,
            generation: 1,
            speed,
            hooks,
        });
        Ok(())
    }
}

/// The state page as it starts: header, `speed` at generation 1, every line unset.
fn state_page(state: u64, speed: u64) -> Vec<u8> {
    let mut p = vec![0u8; PAGE as usize];
    p[..0x18].copy_from_slice(&sh::page_header(state));
    p[SPEED as usize..SPEED as usize + 8].copy_from_slice(&speed.to_le_bytes());
    p[GEN as usize..GEN as usize + 8].copy_from_slice(&1u64.to_le_bytes());
    for i in 0..MAX_HOOKS {
        let l = (LINES + sh::LINE * i as u64) as usize;
        p[l..l + 0x30].copy_from_slice(&sh::line_init());
    }
    p
}

impl Engine {
    /// The time functions of the attached game, hooked or not, and the speed.
    pub fn speedhack(&self) -> Result<SpeedView> {
        self.lock().speed_view()
    }

    /// Sets the game's speed (0.1 to 10), hooking the time functions on first use. A
    /// change once hooked is a memory write: allowed while paused and during jobs.
    pub fn set_speed(&self, speed: f64) -> Result<SpeedView> {
        if !(sh::MIN_SPEED..=sh::MAX_SPEED).contains(&speed) {
            return Err(Error::BadRequest(format!(
                "the speed is from {} to {}",
                sh::MIN_SPEED,
                sh::MAX_SPEED
            )));
        }
        let q = sh::to_q32(speed);
        let mut st = self.lock();
        let (mem, mods) = st.speed_target()?;
        st.adopt_speedhack(&*mem, &mods);
        match st.speedhack.on.as_mut() {
            Some(on) => on.write_speed(&*mem, q)?,
            None => st.install_speedhack(q)?,
        }
        st.speed_view()
    }

    /// Takes the hooks out, at speed 1 first. While a clock is ahead of real time they stay
    /// (taking them out would turn it back): `409` with the reason.
    pub fn remove_speedhack(&self) -> Result<()> {
        let mut st = self.lock();
        let (mem, mods) = st.speed_target()?;
        st.adopt_speedhack(&*mem, &mods);
        if st.speedhack.on.is_none() {
            return Ok(());
        }
        st.idle()?;
        st.target()?.require_running()?;
        let on = st.speedhack.on.as_mut().expect("checked");
        on.write_speed(&*mem, sh::ONE)?;
        if on.ahead(&*mem) {
            return Err(Error::Conflict(
                "the game's clock is ahead of real time (it ran faster), and taking the hooks out would turn it back; they stay in the game at normal speed until it exits".into(),
            ));
        }
        on.remove(&*mem)
            .map_err(|e| Error::BadRequest(format!("putting the time functions back: {e}")))?;
        st.speedhack.on = None;
        Ok(())
    }
}
