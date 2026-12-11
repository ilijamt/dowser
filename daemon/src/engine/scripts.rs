//! Feature `scripts`: Auto Assembler scripts as named text, checked, enabled and disabled
//! in the game. They are the address list's kept scripts (`ct.rs`), so a table's scripts
//! show up here and a saved address list keeps them; whether one is enabled is never saved.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;

use super::*;
use crate::auto_assembler::{self, Node};
use crate::cave;
use crate::ct::Script;
use crate::disasm::{self, Row};
use crate::inject::READ;
use crate::location::{Base, check_var_name};
use crate::resolve::{self, Plan, Write};
use crate::trace::{Patch, Tracee, tracee};

pub const MAX_SCRIPTS: usize = 64;
pub const MAX_TEXT: usize = 32 << 10;
/// Most scripts enabled at once.
pub const MAX_ENABLED: usize = 16;
/// Most `alloc`s in one script's `[ENABLE]`.
pub const MAX_ALLOCS: usize = 8;

/// A script as the API lists it.
#[derive(Serialize, utoipa::ToSchema)]
pub struct ScriptView {
    pub name: String,
    pub enabled: bool,
    pub error: Option<String>,
    /// What the enabled script wrote.
    pub writes: Vec<WriteView>,
    pub symbols: Vec<String>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct WriteView {
    address: String,
    length: usize,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct CheckAlloc {
    name: String,
    address: String,
    size: u64,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct CheckWrite {
    address: String,
    #[serde(rename = "static", skip_serializing_if = "Option::is_none")]
    static_name: Option<String>,
    original: String,
    new: String,
    before: Vec<Row>,
    after: Vec<Row>,
}

/// What enabling a script would do. Allocation addresses are planned; the real ones
/// may differ.
#[derive(Serialize, utoipa::ToSchema)]
pub struct CheckResult {
    allocs: Vec<CheckAlloc>,
    writes: Vec<CheckWrite>,
    symbols: Vec<String>,
    note: &'static str,
}

/// One write of an enabled script, disassembled: what was there (nothing in its own
/// pages) and what it wrote.
#[derive(Serialize, utoipa::ToSchema)]
pub struct CodeView {
    address: String,
    #[serde(rename = "static", skip_serializing_if = "Option::is_none")]
    static_name: Option<String>,
    original: Vec<Row>,
    new: Vec<Row>,
}

/// A new script's text and a name for it (`New script here`).
#[derive(Serialize, utoipa::ToSchema)]
pub struct Template {
    name: String,
    script: String,
}

/// What an enabled script changed in the game.
struct Enabled {
    /// Its allocations by lowercase name, at the addresses they got: `[DISABLE]` names
    /// them (`dealloc`).
    allocs: HashMap<String, u64>,
    /// Every write, with the bytes it replaced (empty inside its own allocations).
    writes: Vec<Write>,
    /// `registersymbol` names and addresses, also variables while it is enabled.
    symbols: Vec<(String, u64)>,
}

/// The `scripts` feature's state: the enabled scripts. Letting the process go restores
/// them (`release`).
#[derive(Default)]
pub(super) struct Scripts {
    enabled: BTreeMap<String, Enabled>,
}

impl Scripts {
    pub(super) fn first_enabled(&self) -> Option<&str> {
        self.enabled.keys().next().map(String::as_str)
    }

    /// The code ranges the enabled scripts (other than `except`) wrote.
    pub(super) fn occupied(&self, except: &str) -> Vec<(u64, usize)> {
        self.enabled
            .iter()
            .filter(|(n, _)| *n != except)
            .flat_map(|(_, e)| e.writes.iter().map(|w| (w.address, w.new.len())))
            .collect()
    }

    /// Puts back what every enabled script replaced in `mem`, the process being let go;
    /// a failure (a game that exited, bytes it changed since) is logged and the rest
    /// still go back. Code ranges never overlap a catcher's or each other's, so the order
    /// does not matter.
    pub(super) fn release(&mut self, mem: &dyn Memory) {
        for (name, en) in std::mem::take(&mut self.enabled) {
            if let Err(e) = restore(mem, &en) {
                eprintln!("dowserd: script {name:?}: {e}");
            }
        }
    }

    /// The symbols the enabled scripts (other than `except`) registered.
    fn symbols(&self, except: &str) -> HashMap<String, u64> {
        self.enabled
            .iter()
            .filter(|(n, _)| *n != except)
            .flat_map(|(_, e)| e.symbols.iter().cloned())
            .collect()
    }
}

type Outcome<T> = std::result::Result<T, String>;

fn fail<E: std::fmt::Display>(what: &str) -> impl FnOnce(E) -> String + '_ {
    move |e| format!("{what}: {e}")
}

fn hex_bytes(b: &[u8]) -> String {
    b.iter()
        .map(|x| format!("{x:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Writes `writes` (`new` over `original`) in one `patch_code`, with every thread stepped
/// out of the ranges written. Nothing to write is fine.
fn patch(t: &dyn Tracee, writes: &[(u64, &[u8], &[u8])]) -> Outcome<()> {
    if writes.is_empty() {
        return Ok(());
    }
    let patches: Vec<Patch> = writes
        .iter()
        .map(|&(at, expect, new)| Patch { at, expect, new })
        .collect();
    let avoid: Vec<(u64, u64)> = writes
        .iter()
        .map(|&(at, _, new)| (at, at + new.len() as u64))
        .collect();
    t.patch_code(&patches, &avoid)
        .map_err(fail("patching the game's code"))
}

/// Puts back what the enable replaced, where the game still holds what it wrote. Its
/// own pages need nothing.
fn restore(mem: &dyn Memory, en: &Enabled) -> Outcome<()> {
    let t = tracee(mem).map_err(fail("writing the game's code"))?;
    let back: Vec<_> = en
        .writes
        .iter()
        .filter(|w| !w.original.is_empty())
        .map(|w| (w.address, &w.new[..], &w.original[..]))
        .collect();
    patch(t, &back).map_err(|e| format!("putting the original bytes back: {e}"))
}

/// The assembler writes 64-bit code; over 32-bit code it would crash the game.
fn check_64(r: &Resolver) -> Result<()> {
    if r.ptr_size() == 4 {
        return Err(Error::BadRequest(
            "32-bit games are not supported by scripts yet".into(),
        ));
    }
    Ok(())
}

/// What enable and disable resolve with, taken under the lock.
struct Run<'a> {
    r: Resolver,
    /// Other enabled scripts' symbols.
    symbols: HashMap<String, u64>,
    /// Code installed catchers and other enabled scripts patched.
    occupied: Vec<(u64, usize)>,
    vars: &'a Vars,
}

impl Run<'_> {
    /// Resolves `[ENABLE]`, maps its pages, links it again at their real addresses and
    /// writes it: nothing is written unless all of that worked, and the game's code
    /// changes in one `patch_code`, all or nothing.
    fn enable(&self, text: &str) -> Outcome<Enabled> {
        let mem = &*self.r.mem;
        let script = auto_assembler::parse(text).map_err(|e| e.to_string())?;
        let resolve_at = |fixed: &resolve::Fixed| {
            resolve::resolve_at(
                &script.enable,
                mem,
                &self.r.mods,
                &self.symbols,
                &self.r.vars,
                &self.occupied,
                fixed,
            )
            .map_err(|e| e.to_string())
        };
        let plan = resolve_at(&resolve::Fixed::default())?;
        if plan.allocs.len() > MAX_ALLOCS {
            return Err(format!("at most {MAX_ALLOCS} allocations per script"));
        }
        self.check_symbols(&plan)?;
        let t = tracee(mem).map_err(fail("writing the game's code"))?;

        // Each planned run of pages is mapped once; allocations keep their place in it.
        // Scans and reads are not repeated.
        let mut fixed = resolve::Fixed::from_plan(&plan);
        let mut runs: Vec<(u64, u64, u64)> = Vec::new();
        for &(planned, size) in &plan.runs {
            let real = t
                .alloc_near(planned, size)
                .map_err(fail("allocating memory in the game"))?;
            runs.push((planned, size, real));
        }
        for a in &plan.allocs {
            let Some(&(planned, _, real)) = runs
                .iter()
                .find(|&&(p, n, _)| (p..p + n).contains(&a.address))
            else {
                return Err(format!("alloc '{}' lies in no planned page", a.name));
            };
            fixed
                .names
                .insert(a.name.to_ascii_lowercase(), real + (a.address - planned));
        }
        let plan = resolve_at(&fixed).map_err(|e| format!("{e} (linked at the pages mapped)"))?;

        // The pages are new, so no thread runs them yet: written before any jump there.
        for w in plan.writes.iter().filter(|w| w.original.is_empty()) {
            mem.write_at(w.address, &w.new)
                .map_err(fail("writing allocated memory"))?;
        }
        let code: Vec<_> = plan
            .writes
            .iter()
            .filter(|w| !w.original.is_empty())
            .map(|w| (w.address, &w.original[..], &w.new[..]))
            .collect();
        patch(t, &code)?;
        Ok(Enabled {
            allocs: plan
                .allocs
                .iter()
                .map(|a| (a.name.to_ascii_lowercase(), a.address))
                .collect(),
            writes: plan.writes,
            symbols: plan.symbols,
        })
    }

    /// A registered symbol becomes `$name`: it may not be a variable (catchers are too)
    /// or another script's symbol, case ignored, as Auto Assembler names are.
    fn check_symbols(&self, plan: &Plan) -> Outcome<()> {
        for (name, _) in &plan.symbols {
            check_var_name(name).map_err(fail("registersymbol"))?;
            if self.symbols.keys().any(|s| s.eq_ignore_ascii_case(name)) {
                return Err(format!(
                    "registersymbol: another enabled script registered {name:?}"
                ));
            }
            if self.vars.keys().any(|v| v.eq_ignore_ascii_case(name)) {
                return Err(format!("registersymbol: ${name} is already a variable"));
            }
        }
        Ok(())
    }

    /// Runs `[DISABLE]`; `Ok(false)` when it has nothing to write, so the caller puts the
    /// original bytes back instead.
    fn disable(&self, text: &str, en: &Enabled) -> Outcome<bool> {
        let mem = &*self.r.mem;
        let script = auto_assembler::parse(text).map_err(|e| e.to_string())?;
        let Some(section) = script.disable else {
            return Ok(false);
        };
        if let Some(line) = section.nodes.iter().find_map(|n| match n {
            Node::Alloc { line, .. } => Some(*line),
            _ => None,
        }) {
            return Err(format!("line {line}: [DISABLE] cannot alloc"));
        }
        // It names this script's allocations and symbols, and other scripts' symbols.
        let mut names = self.symbols.clone();
        names.extend(en.allocs.iter().map(|(n, a)| (n.clone(), *a)));
        names.extend(en.symbols.iter().cloned());
        let plan = resolve::resolve(
            &section,
            mem,
            &self.r.mods,
            &names,
            &self.r.vars,
            &self.occupied,
        )
        .map_err(|e| e.to_string())?;
        if plan.writes.is_empty() {
            return Ok(false);
        }
        let t = tracee(mem).map_err(fail("writing the game's code"))?;
        let writes: Vec<_> = plan
            .writes
            .iter()
            .map(|w| (w.address, &w.original[..], &w.new[..]))
            .collect();
        patch(t, &writes)?;
        Ok(true)
    }

    fn restore(&self, en: &Enabled) -> Outcome<()> {
        restore(&*self.r.mem, en)
    }
}

impl State {
    /// Refuses to change `name` while it is enabled.
    fn not_enabled(&self, name: &str) -> Result<()> {
        if self.scripts.enabled.contains_key(name) {
            return Err(Error::Conflict(format!(
                "the script {name:?} is enabled; disable it first"
            )));
        }
        Ok(())
    }

    /// The text of script `name`, or a 404.
    fn script_text(&self, name: &str) -> Result<String> {
        self.list
            .scripts
            .iter()
            .find(|s| s.name == name)
            .map(|s| s.script.clone())
            .ok_or_else(|| Error::NotFound(format!("no script {name:?}")))
    }

    /// The checks enable and disable share (no job, since find what writes holds ptrace;
    /// a running 64-bit game), then what they resolve with.
    fn script_run(&mut self, name: &str) -> Result<Run<'_>> {
        self.idle()?;
        self.target()?.require_running()?;
        let r = self.resolver_for([])?;
        check_64(&r)?;
        let mut occupied = self.catchers.occupied();
        occupied.extend(self.scripts.occupied(name));
        occupied.extend(self.speedhack.occupied());
        occupied.extend(self.unrandom.occupied());
        Ok(Run {
            r,
            symbols: self.scripts.symbols(name),
            occupied,
            vars: &self.list.vars,
        })
    }

    /// Keeps `msg` as the script's error while its text is `text`, or clears it.
    fn script_error(&mut self, name: &str, text: String, msg: Option<String>) {
        match msg {
            Some(m) => {
                self.list.script_errors.insert(name.into(), (text, m));
            }
            None => {
                self.list.script_errors.remove(name);
            }
        }
    }
}

impl Engine {
    pub fn scripts(&self) -> Vec<ScriptView> {
        let st = self.lock();
        st.list
            .scripts
            .iter()
            .map(|s| {
                let en = st.scripts.enabled.get(&s.name);
                ScriptView {
                    name: s.name.clone(),
                    enabled: en.is_some(),
                    error: st
                        .list
                        .script_errors
                        .get(&s.name)
                        .filter(|(text, _)| *text == s.script)
                        .map(|(_, e)| e.clone()),
                    writes: en
                        .map(|e| {
                            e.writes
                                .iter()
                                .map(|w| WriteView {
                                    address: fmt_addr(w.address),
                                    length: w.new.len(),
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                    symbols: en
                        .map(|e| e.symbols.iter().map(|(n, _)| n.clone()).collect())
                        .unwrap_or_default(),
                }
            })
            .collect()
    }

    /// Script `name`'s text, for the editor (the list leaves it out).
    pub fn script(&self, name: &str) -> Result<String> {
        self.lock().script_text(name)
    }

    /// Creates or replaces script `name`; refused while it is enabled.
    pub fn put_script(&self, name: &str, text: String) -> Result<()> {
        check_var_name(name).map_err(Error::BadRequest)?;
        if text.len() > MAX_TEXT {
            return Err(Error::BadRequest(format!(
                "a script is at most {} KB",
                MAX_TEXT >> 10
            )));
        }
        let mut st = self.lock();
        st.target()?;
        st.not_enabled(name)?;
        let scripts = &mut st.list.scripts;
        let at = scripts.iter().position(|s| s.name == name);
        match at {
            Some(i) => scripts[i].script = text,
            None if scripts.len() >= MAX_SCRIPTS => {
                return Err(Error::BadRequest(format!(
                    "at most {MAX_SCRIPTS} scripts are kept"
                )));
            }
            None => scripts.push(Script {
                name: name.into(),
                script: text,
            }),
        }
        Ok(())
    }

    pub fn delete_script(&self, name: &str) -> Result<()> {
        let mut st = self.lock();
        st.not_enabled(name)?;
        let scripts = &mut st.list.scripts;
        let i = scripts
            .iter()
            .position(|s| s.name == name)
            .ok_or_else(|| Error::NotFound(format!("no script {name:?}")))?;
        scripts.remove(i);
        Ok(())
    }

    /// Parses and resolves script `name`'s `[ENABLE]` section against the attached
    /// process and says what it would write. Reads only; the error is kept for `scripts`.
    pub fn check_script(&self, name: &str) -> Result<CheckResult> {
        let (text, r, occupied, symbols) = {
            let mut st = self.lock();
            st.target()?;
            let text = st.script_text(name)?;
            let mut occupied = st.catchers.occupied();
            occupied.extend(st.scripts.occupied(name));
            occupied.extend(st.speedhack.occupied());
            occupied.extend(st.unrandom.occupied());
            let symbols = st.scripts.symbols(name);
            (text, st.resolver_for([])?, occupied, symbols)
        };
        check_64(&r)?;
        let outcome = (|| {
            let script = auto_assembler::parse(&text).map_err(|e| (e.line, e.message))?;
            resolve::resolve(
                &script.enable,
                &*r.mem,
                &r.mods,
                &symbols,
                &r.vars,
                &occupied,
            )
            .map_err(|e| (e.line, e.message))
        })();
        let mut st = self.lock();
        match outcome {
            Err((line, message)) => {
                let msg = format!("line {line}: {message}");
                if st
                    .list
                    .scripts
                    .iter()
                    .any(|s| s.name == name && s.script == text)
                {
                    st.list
                        .script_errors
                        .insert(name.into(), (text, msg.clone()));
                }
                Err(Error::BadRequest(msg))
            }
            Ok(plan) => {
                st.list.script_errors.remove(name);
                drop(st);
                let rows = |code: &[u8], at: u64| disasm::rows(&*r.mem, &r.mods, code, at);
                Ok(CheckResult {
                    allocs: plan
                        .allocs
                        .iter()
                        .map(|a| CheckAlloc {
                            name: a.name.clone(),
                            address: format!("0x{:x}", a.address),
                            size: a.size,
                        })
                        .collect(),
                    writes: plan
                        .writes
                        .iter()
                        .map(|w| CheckWrite {
                            address: format!("0x{:x}", w.address),
                            static_name: r.mods.static_name(w.address),
                            original: hex_bytes(&w.original),
                            new: hex_bytes(&w.new),
                            before: rows(&w.original, w.address),
                            after: rows(&w.new, w.address),
                        })
                        .collect(),
                    symbols: plan.symbols.into_iter().map(|(n, _)| n).collect(),
                    note: "allocation addresses are planned; the real ones may differ",
                })
            }
        }
    }

    /// The code-cave template at `address` (as the memory viewer takes it) and a free
    /// script name for it. Refused where a catcher could not hook (the same `steal`), in a
    /// 32-bit game, and where a catcher or an enabled script already patched the code.
    pub fn script_template(&self, address: &str) -> Result<Template> {
        let (r, at) = self.address(address)?;
        check_64(&r)?;
        let taken: Vec<String> = {
            let st = self.lock();
            let mut occupied = st.catchers.occupied();
            occupied.extend(st.scripts.occupied(""));
            occupied.extend(st.speedhack.occupied());
            occupied.extend(st.unrandom.occupied());
            if occupied
                .iter()
                .any(|&(a, l)| at < a + l as u64 && a < at + READ as u64)
            {
                return Err(Error::BadRequest(
                    "a catcher, an enabled script, the speedhack or the unrandomizer already patched the code there"
                        .into(),
                ));
            }
            st.list.scripts.iter().map(|s| s.name.clone()).collect()
        };
        let mut code = [0u8; READ];
        let n = r.mem.read_at(at, &mut code);
        let script = cave::code_cave(&code[..n], at, &r.mods).map_err(Error::BadRequest)?;
        let taken: Vec<&str> = taken.iter().map(String::as_str).collect();
        Ok(Template {
            name: cave::suggest_name(at, &r.mods, &taken),
            script,
        })
    }

    /// What enabled script `name` wrote, disassembled; a 404 while it is not enabled.
    pub fn script_code(&self, name: &str) -> Result<Vec<CodeView>> {
        let (writes, r) = {
            let mut st = self.lock();
            let writes = st
                .scripts
                .enabled
                .get(name)
                .map(|e| e.writes.clone())
                .ok_or_else(|| Error::NotFound(format!("the script {name:?} is not enabled")))?;
            (writes, st.resolver_for([])?)
        };
        let rows = |code: &[u8], at: u64| disasm::rows(&*r.mem, &r.mods, code, at);
        Ok(writes
            .iter()
            .map(|w| CodeView {
                address: fmt_addr(w.address),
                static_name: r.mods.static_name(w.address),
                original: rows(&w.original, w.address),
                new: rows(&w.new, w.address),
            })
            .collect())
    }

    /// Runs script `name`'s `[ENABLE]` in the game. Enabling an enabled script does
    /// nothing.
    pub fn enable_script(&self, name: &str) -> Result<()> {
        let mut st = self.lock();
        let text = st.script_text(name)?;
        st.target()?;
        if st.scripts.enabled.contains_key(name) {
            return Ok(());
        }
        if st.scripts.enabled.len() >= MAX_ENABLED {
            return Err(Error::BadRequest(format!(
                "at most {MAX_ENABLED} scripts enabled"
            )));
        }
        let outcome = st.script_run(name)?.enable(&text);
        let en = match outcome {
            Ok(en) => en,
            Err(m) => {
                st.script_error(name, text, Some(m.clone()));
                return Err(Error::BadRequest(m));
            }
        };
        st.script_error(name, text, None);
        for (s, at) in &en.symbols {
            let loc = Location {
                base: Base::Abs(*at),
                offsets: Vec::new(),
            };
            st.list.vars.insert(s.clone(), loc);
            st.list.symbols.insert(s.clone());
        }
        st.scripts.enabled.insert(name.into(), en);
        Ok(())
    }

    /// Runs script `name`'s `[DISABLE]` in the game. When it is missing, has nothing to
    /// write or fails, the bytes the enable replaced are put back instead (a failure is
    /// kept as the script's error). Its symbols go either way. Its pages stay mapped
    /// (`dealloc` frees nothing): a thread may still return into them. Disabling a script
    /// that is not enabled does nothing.
    pub fn disable_script(&self, name: &str) -> Result<()> {
        let mut st = self.lock();
        let text = st.script_text(name)?;
        st.target()?;
        let Some(en) = st.scripts.enabled.remove(name) else {
            return Ok(());
        };
        let outcome = match st.script_run(name) {
            Ok(run) => {
                let mut error = None;
                let done = run.disable(&text, &en).unwrap_or_else(|e| {
                    error = Some(format!(
                        "[DISABLE] failed, the original bytes were put back instead: {e}"
                    ));
                    false
                });
                let restored = if done { Ok(()) } else { run.restore(&en) };
                match restored {
                    Ok(()) => Ok(error),
                    Err(e) => Err(match error {
                        Some(d) => format!("{d}; {e}"),
                        None => e,
                    }),
                }
            }
            Err(e) => {
                st.scripts.enabled.insert(name.into(), en);
                return Err(e);
            }
        };
        match outcome {
            Ok(error) => {
                for (s, _) in &en.symbols {
                    st.list.vars.remove(s);
                    st.list.symbols.remove(s);
                }
                st.script_error(name, text, error);
                Ok(())
            }
            Err(m) => {
                // Its code is still in the game: it stays enabled.
                st.scripts.enabled.insert(name.into(), en);
                st.script_error(name, text, Some(m.clone()));
                Err(Error::BadRequest(m))
            }
        }
    }
}
