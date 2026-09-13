//! Pointer scan tabs: each holds one pointer scan's paths, rescanned in place, and can be
//! saved to and loaded from the data folder.

use std::collections::{BTreeSet, HashMap};
use std::io::BufRead;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use rayon::prelude::*;
use serde::Serialize;

use super::{Engine, Error, Result, State, fmt_addr, parse_addr, read_value};
use crate::files::{self, FileInfo};
use crate::location::{Base, Location, Modules};
use crate::memory::Memory;
use crate::pointers::{self, Phase};
use crate::scan::{Ctx, ScanError};
use crate::value::{ValueType, parse_bytes};

/// Most pointer tabs at once.
pub const MAX_PTABS: usize = 8;
/// Longest stability check, in seconds.
pub const MAX_CHECK_SECS: u64 = 300;
const EXT: &str = ".txt";
const HEADER: &str = "# dowser pointer list";

/// One pointer tab: the last scan's (or loaded list's) paths.
pub(super) struct PointerTab {
    id: u32,
    /// The user's label; empty shows the default.
    name: String,
    scan: Option<PointerScan>,
}

struct PointerScan {
    /// Where the paths led at the scan or the last rescan by address.
    address: Option<u64>,
    /// Rescans since the scan or the load.
    rescans: u32,
    /// Shared, so the paths can be resolved without holding the engine lock.
    paths: Arc<Vec<Location>>,
    truncated: bool,
    stopped: bool,
    entries: u64,
    error: Option<String>,
    duration_ms: u64,
    /// The saved list these paths were loaded from or last saved to.
    file: Option<String>,
}

impl PointerScan {
    fn new(address: Option<u64>) -> Self {
        Self {
            address,
            rescans: 0,
            paths: Arc::default(),
            truncated: false,
            stopped: false,
            entries: 0,
            error: None,
            duration_ms: 0,
            file: None,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PointerStatus {
    pub id: u32,
    pub name: String,
    /// The address the paths lead to; null before a scan or for a loaded list without one.
    pub address: Option<String>,
    pub count: u64,
    pub rescans: u32,
    /// Pointers in the map the scan used.
    pub entries: u64,
    /// Stopped at the result limit.
    pub truncated: bool,
    /// Stopped by the user.
    pub stopped: bool,
    pub error: Option<String>,
    pub duration_ms: u64,
    /// The saved list the paths came from or were last saved to.
    pub file: Option<String>,
}

#[derive(Serialize)]
pub struct PathItem {
    pub base: String,
    pub offsets: Vec<String>,
    /// Where the path leads now; null when a pointer on the way is unreadable.
    pub address: Option<String>,
    pub value: Option<String>,
}

#[derive(Serialize)]
pub struct PathPage {
    pub total: u64,
    pub items: Vec<PathItem>,
}

#[derive(Serialize)]
pub struct Target {
    pub address: String,
    pub count: u64,
}

#[derive(Serialize)]
pub struct Targets {
    pub total: u64,
    pub resolved: u64,
    pub unresolved: u64,
    /// Most paths first.
    pub targets: Vec<Target>,
}

impl PointerTab {
    pub(super) fn new(id: u32) -> Self {
        Self {
            id,
            name: String::new(),
            scan: None,
        }
    }

    pub(super) fn status(&self) -> PointerStatus {
        let s = self.scan.as_ref();
        PointerStatus {
            id: self.id,
            name: self.name.clone(),
            address: s.and_then(|s| s.address).map(fmt_addr),
            count: s.map_or(0, |s| s.paths.len() as u64),
            rescans: s.map_or(0, |s| s.rescans),
            entries: s.map_or(0, |s| s.entries),
            truncated: s.is_some_and(|s| s.truncated),
            stopped: s.is_some_and(|s| s.stopped),
            error: s.and_then(|s| s.error.clone()),
            duration_ms: s.map_or(0, |s| s.duration_ms),
            file: s.and_then(|s| s.file.clone()),
        }
    }
}

fn pointer_busy() -> Error {
    Error::Conflict("a pointer scan is running in this tab; stop it first".into())
}

fn attach_first() -> Error {
    Error::BadRequest("attach to a process first".into())
}

impl State {
    fn ptab_index(&self, id: Option<u32>) -> Result<usize> {
        match id {
            None => Ok(0),
            Some(id) => self
                .ptabs
                .iter()
                .position(|t| t.id == id)
                .ok_or_else(|| Error::NotFound(format!("no pointer tab {id}"))),
        }
    }

    /// Pointer tab `id` (the first when None), unless its pointer job is running.
    fn idle_ptab(&mut self, id: Option<u32>) -> Result<&mut PointerTab> {
        let i = self.ptab_index(id)?;
        if self.pointer_job.is_some_and(|(t, _)| t == self.ptabs[i].id) {
            return Err(pointer_busy());
        }
        Ok(&mut self.ptabs[i])
    }

    /// The attached target and pointer tab `id`, both mutable.
    fn target_and_ptab(
        &mut self,
        id: Option<u32>,
    ) -> Result<(&mut super::Target, &mut PointerTab)> {
        let i = self.ptab_index(id)?;
        if self.pointer_job.is_some_and(|(t, _)| t == self.ptabs[i].id) {
            return Err(pointer_busy());
        }
        let State { target, ptabs, .. } = self;
        Ok((target.as_mut().ok_or_else(attach_first)?, &mut ptabs[i]))
    }
}

/// Reads a saved pointer list: `#` comments (`# address 0x...`), one path per line.
fn parse_list(r: impl BufRead, name: &str) -> Result<PointerScan> {
    let mut ps = PointerScan::new(None);
    let mut paths = Vec::new();
    for (n, line) in r.lines().enumerate() {
        let line = line.map_err(|e| Error::BadRequest(format!("reading {name:?}: {e}")))?;
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("# address ") {
            ps.address = parse_addr(rest).ok();
            continue;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_ascii_whitespace();
        let base = parts.next().unwrap_or_default();
        let offsets: Vec<String> = parts.map(Into::into).collect();
        let loc = Location::parse(base, &offsets)
            .map_err(|e| Error::BadRequest(format!("{name:?} line {}: {e}", n + 1)))?;
        if paths.len() >= pointers::MAX_RESULTS {
            return Err(Error::BadRequest(format!(
                "{name:?} holds more than {} paths",
                pointers::MAX_RESULTS
            )));
        }
        paths.push(loc);
    }
    ps.paths = Arc::new(paths);
    Ok(ps)
}

/// Checks an uploaded pointer list.
pub(super) fn check_list(bytes: &[u8], name: &str) -> Result<()> {
    parse_list(bytes, name).map(|_| ())
}

impl Engine {
    pub fn add_pointer_tab(&self) -> Result<u32> {
        let mut st = self.lock();
        if st.ptabs.len() >= MAX_PTABS {
            return Err(Error::BadRequest(format!(
                "at most {MAX_PTABS} pointer tabs"
            )));
        }
        st.next_ptab += 1;
        let id = st.next_ptab;
        st.ptabs.push(PointerTab::new(id));
        Ok(id)
    }

    /// Labels a pointer tab; renaming is allowed while its job runs.
    pub fn rename_pointer_tab(&self, id: u32, name: &str) -> Result<()> {
        let name = super::short_name(name, "tab")?;
        let mut st = self.lock();
        let i = st.ptab_index(Some(id))?;
        st.ptabs[i].name = name;
        Ok(())
    }

    /// Closes a pointer tab and frees its paths; the last tab stays.
    pub fn delete_pointer_tab(&self, id: u32) -> Result<()> {
        let mut st = self.lock();
        st.idle_ptab(Some(id))?;
        if st.ptabs.len() == 1 {
            return Err(Error::BadRequest(
                "the last pointer tab cannot be closed".into(),
            ));
        }
        st.ptabs.retain(|t| t.id != id);
        Ok(())
    }

    /// Starts a pointer scan for `address` in tab `tab`, in the background; poll status.
    pub fn start_pointer_scan(
        self: &Arc<Self>,
        tab: Option<u32>,
        address: &str,
        o: pointers::Options,
    ) -> Result<()> {
        let target = parse_addr(address)?;
        o.check().map_err(Error::BadRequest)?;
        let mut st = self.lock();
        st.idle()?;
        let (t, pt) = st.target_and_ptab(tab)?;
        let mem = t.mem.clone();
        let mods = t.modules(o.module.as_deref().into_iter()).clone();
        if let Some(m) = &o.module
            && mods.find(m).is_none()
        {
            return Err(Error::BadRequest(format!("no module named {m:?}")));
        }
        // Free the old paths before measuring memory for the map.
        pt.scan = None;
        let id = pt.id;
        st.pointer_job = Some((id, Phase::Map));
        self.progress.start(0);
        drop(st);

        let budget = (self.mem_available)().map_or(u64::MAX, |a| a.saturating_sub(self.reserve));
        let me = self.clone();
        std::thread::Builder::new()
            .name("pointers".into())
            .spawn(move || me.run_pointers(id, mem, mods, target, o, budget))
            .map_err(|e| {
                self.lock().pointer_job = None;
                Error::BadRequest(format!("starting the pointer scan: {e}"))
            })?;
        Ok(())
    }

    fn run_pointers(
        &self,
        tab: u32,
        mem: Arc<dyn Memory>,
        mods: Modules,
        target: u64,
        o: pointers::Options,
        budget: u64,
    ) {
        let started = Instant::now();
        let ctx = Ctx {
            mem: &*mem,
            pool: &self.pool,
            progress: &self.progress,
            budget,
        };
        let phase = |p| self.lock().pointer_job = Some((tab, p));
        let res = pointers::scan(&ctx, &mods, target, &o, &phase);
        let mut ps = PointerScan::new(Some(target));
        match res {
            Ok(f) => {
                ps.paths = Arc::new(f.paths);
                ps.truncated = f.truncated;
                ps.stopped = f.stopped;
                ps.entries = f.entries;
            }
            Err(ScanError::Cancelled) => ps.stopped = true,
            Err(e) => ps.error = Some(e.to_string()),
        }
        ps.duration_ms = started.elapsed().as_millis() as u64;
        let mut st = self.lock();
        st.pointer_job = None;
        // The tab cannot be closed while its job runs.
        if let Ok(i) = st.ptab_index(Some(tab)) {
            st.ptabs[i].scan = Some(ps);
        }
    }

    /// A page of tab `tab`'s paths, each resolved now; `ty` reads the value.
    pub fn pointer_paths(
        &self,
        tab: Option<u32>,
        offset: u64,
        limit: usize,
        ty: Option<ValueType>,
    ) -> Result<PathPage> {
        let mut st = self.lock();
        let (t, pt) = st.target_and_ptab(tab)?;
        let Some(p) = &pt.scan else {
            return Ok(PathPage {
                total: 0,
                items: Vec::new(),
            });
        };
        let page: Vec<&Location> = p.paths.iter().skip(offset as usize).take(limit).collect();
        let mem = t.mem.clone();
        let mods = t.modules(page.iter().filter_map(|l| l.needs_module()));
        let items = page
            .into_iter()
            .map(|l| {
                let addr = l.resolve(&*mem, mods);
                PathItem {
                    base: l.base_string(),
                    offsets: l.offset_strings(),
                    address: addr.map(fmt_addr),
                    value: ty.zip(addr).and_then(|(ty, a)| {
                        (!ty.variable())
                            .then(|| read_value(&*mem, a, ty, ty.size()))
                            .flatten()
                    }),
                }
            })
            .collect();
        Ok(PathPage {
            total: p.paths.len() as u64,
            items,
        })
    }

    /// Keeps tab `tab`'s paths that lead to `address`, or to `value` read as `ty`, in the
    /// attached process: run after the game restarts. With `seconds`, keeps checking the
    /// address about once a second for that long and drops every path that misses once.
    /// In the background; poll status.
    pub fn start_pointer_rescan(
        self: &Arc<Self>,
        tab: Option<u32>,
        address: Option<&str>,
        value: Option<(ValueType, &str)>,
        seconds: Option<u64>,
    ) -> Result<()> {
        let (want, new_address) = match (address, value) {
            (Some(a), None) => {
                let a = parse_addr(a)?;
                (pointers::Want::Address(a), Some(a))
            }
            (None, Some((ty, v))) if !ty.variable() => {
                let b = parse_bytes(ty, v).map_err(Error::BadRequest)?;
                (pointers::Want::Value(b.len(), b), None)
            }
            _ => {
                return Err(Error::BadRequest(
                    "give either the address the paths should lead to, or a numeric type and value"
                        .into(),
                ));
            }
        };
        let run = match (seconds, &want) {
            (None, _) => None,
            (Some(s @ 1..=MAX_CHECK_SECS), pointers::Want::Address(_)) => {
                Some(Duration::from_secs(s))
            }
            (Some(_), pointers::Want::Address(_)) => {
                return Err(Error::BadRequest(format!(
                    "keep checking for 1 to {MAX_CHECK_SECS} seconds"
                )));
            }
            (Some(_), pointers::Want::Value(..)) => {
                return Err(Error::BadRequest(
                    "keep checking needs the address the paths lead to".into(),
                ));
            }
        };
        let mut st = self.lock();
        st.idle()?;
        let (t, pt) = st.target_and_ptab(tab)?;
        let p = pt
            .scan
            .as_mut()
            .filter(|p| !p.paths.is_empty())
            .ok_or_else(|| {
                Error::BadRequest("no pointer paths to rescan; run a pointer scan first".into())
            })?;
        let mem = t.mem.clone();
        // A fresh list: the game may have loaded its DLLs at other addresses.
        t.modules = None;
        let mods = t
            .modules(p.paths.iter().filter_map(|l| l.needs_module()))
            .clone();
        // Shared, not taken: status keeps counting the paths while the rescan runs.
        let paths = p.paths.clone();
        let id = pt.id;
        st.pointer_job = Some((id, Phase::Rescan));
        self.progress.start(0);
        drop(st);

        let me = self.clone();
        std::thread::Builder::new()
            .name("pointers".into())
            .spawn(move || {
                let started = Instant::now();
                let ctx = Ctx {
                    mem: &*mem,
                    pool: &me.pool,
                    progress: &me.progress,
                    budget: u64::MAX,
                };
                let (keep, stopped) = match (run, &want) {
                    (Some(run), pointers::Want::Address(a)) => {
                        let keep = pointers::check_stable(&ctx, &mods, &paths, *a, run);
                        (Some(keep), me.progress.cancel.load(Relaxed))
                    }
                    _ => (pointers::rescan(&ctx, &mods, &paths, &want), false),
                };
                let mut st = me.lock();
                st.pointer_job = None;
                let Ok(i) = st.ptab_index(Some(id)) else {
                    return;
                };
                let p = st.ptabs[i]
                    .scan
                    .as_mut()
                    .expect("kept while the rescan runs");
                p.duration_ms = started.elapsed().as_millis() as u64;
                p.stopped = stopped;
                p.truncated = false;
                match keep {
                    Some(keep) => {
                        // Drop the tab's copy first so the filter below does not clone the list.
                        p.paths = Arc::default();
                        p.paths = Arc::new(
                            Arc::unwrap_or_clone(paths)
                                .into_iter()
                                .zip(keep)
                                .filter_map(|(l, k)| k.then_some(l))
                                .collect(),
                        );
                        p.rescans += 1;
                        p.error = None;
                        if new_address.is_some() {
                            p.address = new_address;
                        }
                    }
                    None => {
                        p.paths = paths;
                        p.error = Some("the rescan was stopped; the paths are unchanged".into());
                    }
                }
            })
            .map_err(|e| Error::BadRequest(format!("starting the rescan: {e}")))?;
        Ok(())
    }

    /// Where tab `tab`'s paths lead now: the `limit` addresses most paths resolve to.
    pub fn pointer_targets(&self, tab: Option<u32>, limit: usize) -> Result<Targets> {
        let (mem, mods, paths) = {
            let mut st = self.lock();
            let (t, pt) = st.target_and_ptab(tab)?;
            let paths = pt
                .scan
                .as_ref()
                .map(|p| p.paths.clone())
                .unwrap_or_default();
            let mods = t
                .modules(paths.iter().filter_map(|l| l.needs_module()))
                .clone();
            (t.mem.clone(), mods, paths)
        };
        let counts = self.pool.install(|| {
            paths
                .par_iter()
                .fold(HashMap::new, |mut m: HashMap<Option<u64>, u64>, l| {
                    *m.entry(l.resolve(&*mem, &mods)).or_default() += 1;
                    m
                })
                .reduce(HashMap::new, |mut a, b| {
                    for (k, v) in b {
                        *a.entry(k).or_default() += v;
                    }
                    a
                })
        });
        let unresolved = counts.get(&None).copied().unwrap_or(0);
        let mut targets: Vec<(u64, u64)> = counts
            .into_iter()
            .filter_map(|(a, n)| Some((a?, n)))
            .collect();
        targets.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        Ok(Targets {
            total: paths.len() as u64,
            resolved: paths.len() as u64 - unresolved,
            unresolved,
            targets: targets
                .into_iter()
                .take(limit)
                .map(|(a, count)| Target {
                    address: fmt_addr(a),
                    count,
                })
                .collect(),
        })
    }

    pub fn clear_pointers(&self, tab: Option<u32>) -> Result<()> {
        self.lock().idle_ptab(tab)?.scan = None;
        Ok(())
    }

    /// The attached game's folder for saved pointer lists.
    fn pointer_dir(&self, st: &State) -> Result<PathBuf> {
        self.game_dir(st, "pointers")
    }

    /// `<data>/<game>/<kind>` for the attached game.
    pub(super) fn game_dir(&self, st: &State, kind: &str) -> Result<PathBuf> {
        let data = self.data.get().ok_or_else(|| {
            Error::BadRequest(
                "saving needs a data folder; dowserd was started without --data".into(),
            )
        })?;
        let t = st.target.as_ref().ok_or_else(attach_first)?;
        Ok(data.join(files::game_folder(&t.name)).join(kind))
    }

    /// Saved pointer lists of the attached game.
    pub fn pointer_files(&self) -> Result<Vec<FileInfo>> {
        let dir = self.pointer_dir(&self.lock())?;
        files::list(&dir, EXT).map_err(|e| Error::BadRequest(format!("listing saved lists: {e}")))
    }

    /// Saves tab `tab`'s paths as `name` for the attached game, replacing a list of that
    /// name. Text, one path per line: `Module.dll+0x1a2b 0x18 0x20`.
    pub fn save_pointers(&self, tab: Option<u32>, name: &str) -> Result<()> {
        let name = files::check_name(name).map_err(Error::BadRequest)?;
        let mut st = self.lock();
        let dir = self.pointer_dir(&st)?;
        let pt = st.idle_ptab(tab)?;
        let p = pt
            .scan
            .as_mut()
            .filter(|p| !p.paths.is_empty())
            .ok_or_else(|| Error::BadRequest("no pointer paths to save".into()))?;
        let address = p.address;
        files::write_private(&dir.join(format!("{name}{EXT}")), |w| {
            writeln!(w, "{HEADER}")?;
            if let Some(a) = address {
                writeln!(w, "# address 0x{a:x}")?;
            }
            for l in p.paths.iter() {
                write!(w, "{}", l.base_string())?;
                for o in l.offset_strings() {
                    write!(w, " {o}")?;
                }
                writeln!(w)?;
            }
            Ok(())
        })
        .map_err(|e| Error::BadRequest(format!("saving {name:?}: {e}")))?;
        p.file = Some(name.into());
        Ok(())
    }

    /// Replaces tab `tab`'s paths with the saved list `name` of the attached game.
    pub fn load_pointers(&self, tab: Option<u32>, name: &str) -> Result<()> {
        let name = files::check_name(name).map_err(Error::BadRequest)?;
        let path = {
            let mut st = self.lock();
            st.idle_ptab(tab)?;
            self.pointer_dir(&st)?.join(format!("{name}{EXT}"))
        };
        let f = std::fs::File::open(&path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::NotFound(format!("no saved list {name:?}")),
            _ => Error::BadRequest(format!("opening {name:?}: {e}")),
        })?;
        let mut ps = parse_list(std::io::BufReader::new(f), name)?;
        ps.file = Some(name.into());
        // The tab may have started a job while the file was read.
        self.lock().idle_ptab(tab)?.scan = Some(ps);
        Ok(())
    }

    /// Keeps tab `tab`'s paths that are also in the saved list `name` (same base and
    /// offsets): paths found in two game sessions. Returns how many are kept.
    pub fn compare_pointers(&self, tab: Option<u32>, name: &str) -> Result<u64> {
        let name = files::check_name(name).map_err(Error::BadRequest)?;
        let path = {
            let mut st = self.lock();
            st.idle_ptab(tab)?;
            self.pointer_dir(&st)?.join(format!("{name}{EXT}"))
        };
        let f = std::fs::File::open(&path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::NotFound(format!("no saved list {name:?}")),
            _ => Error::BadRequest(format!("opening {name:?}: {e}")),
        })?;
        // Module names match case-insensitively, as when resolving.
        let key = |l: &Location| {
            let mut l = l.clone();
            if let Base::Module { name, .. } = &mut l.base {
                name.make_ascii_lowercase();
            }
            l
        };
        let other: BTreeSet<Location> = parse_list(std::io::BufReader::new(f), name)?
            .paths
            .iter()
            .map(key)
            .collect();
        let mut st = self.lock();
        let p = st
            .idle_ptab(tab)?
            .scan
            .as_mut()
            .filter(|p| !p.paths.is_empty())
            .ok_or_else(|| Error::BadRequest("no pointer paths to compare".into()))?;
        Arc::make_mut(&mut p.paths).retain(|l| other.contains(&key(l)));
        p.rescans += 1;
        Ok(p.paths.len() as u64)
    }

    pub fn delete_pointer_file(&self, name: &str) -> Result<()> {
        let name = files::check_name(name).map_err(Error::BadRequest)?;
        let path = self.pointer_dir(&self.lock())?.join(format!("{name}{EXT}"));
        std::fs::remove_file(&path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::NotFound(format!("no saved list {name:?}")),
            _ => Error::BadRequest(format!("deleting {name:?}: {e}")),
        })
    }
}
