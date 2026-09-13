//! Session state behind the HTTP API: attached process, scan lifecycle, writes, watch list.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::location::{Location, Modules, Vars};
use crate::memory::{Memory, Paused};
use crate::pointers::Phase;

mod catchers;
mod memory_view;
mod pointer_tabs;
pub mod saved;
mod trace_job;
mod vars;
mod watch_files;
use crate::process::{Host, ProcInfo};
use crate::scan::{self, Ctx, Progress, Request, ScanError, ScanSet};
use crate::value::{MAX_PATTERN, ValueType, format_bytes, parse_bytes, parse_hex};
pub use catchers::CatchDef;
use pointer_tabs::PointerTab;
pub use pointer_tabs::{PathItem, PathPage, PointerStatus};

/// Most matches `write_all` will touch.
pub const WRITE_ALL_MAX: u64 = 10_000;
const FREEZE_EVERY: Duration = Duration::from_millis(100);
/// How often a missing module name may reload the module list (a DLL loaded later).
const MODULES_REFRESH: Duration = Duration::from_secs(1);

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    BadRequest(String),
    Conflict(String),
    NotFound(String),
}

type Result<T> = std::result::Result<T, Error>;

fn busy() -> Error {
    Error::Conflict("a scan is running; stop it first".into())
}

fn pointer_busy() -> Error {
    Error::Conflict("a pointer scan is running; stop it first".into())
}

/// An API address: hex with a required `0x`, so a decimal number is never misread.
pub fn parse_addr(s: &str) -> Result<u64> {
    let t = s.trim();
    let bad = || Error::BadRequest(format!("{t:?} is not a hex address like 0x7f12ab"));
    if !(t.starts_with("0x") || t.starts_with("0X")) {
        return Err(bad());
    }
    parse_hex(t).map_err(|_| bad())
}

pub fn fmt_addr(a: u64) -> String {
    format!("0x{a:x}")
}

struct Target {
    pid: i32,
    name: String,
    mem: Arc<dyn Memory>,
    /// Stopped by the user (Pause in the UI), until resumed or released.
    paused: bool,
    /// Loaded on first use; see `Target::modules`.
    modules: Option<(Modules, Instant)>,
    /// Pointer catchers installed in the game, by variable name.
    hooks: BTreeMap<String, catchers::Installed>,
}

impl Target {
    /// The module list, reloaded (at most once a second) when one of `names` is missing.
    fn modules<'a>(&mut self, mut names: impl Iterator<Item = &'a str>) -> &Modules {
        let stale = match &self.modules {
            None => true,
            Some((m, at)) => at.elapsed() >= MODULES_REFRESH && names.any(|n| m.find(n).is_none()),
        };
        if stale {
            let m = Modules::load(&*self.mem, &self.name).unwrap_or_else(|_| Modules {
                ptr_size: 8,
                ..Modules::default()
            });
            self.modules = Some((m, Instant::now()));
        }
        &self.modules.as_ref().expect("just loaded").0
    }
}

impl Drop for Target {
    /// Releasing a process (detach, attaching another) never leaves it stopped.
    fn drop(&mut self) {
        if self.paused {
            self.mem.resume();
        }
        // Put the game's code back; a game that exited has nothing to restore.
        for h in self.hooks.values() {
            let _ = h.remove(&*self.mem);
        }
    }
}

#[derive(Clone, Copy)]
struct Summary {
    ty: ValueType,
    aligned: bool,
    scans: u32,
    count: u64,
}

struct Watch {
    id: u64,
    loc: Location,
    ty: ValueType,
    /// Bytes shown and frozen: the type's size, or a byte array's or string's length.
    size: usize,
    label: String,
    /// The group (folder) the entry is shown in; empty for none.
    group: String,
    /// Bytes the freezer writes every tick.
    frozen: Option<Vec<u8>>,
}

/// The target's memory and each watch entry's address (None: unresolved).
type Resolved = (Arc<dyn Memory>, Vec<Option<u64>>);

/// Everything a scan thread needs, taken from the state when the scan starts.
struct Job {
    mem: Arc<dyn Memory>,
    req: Request,
    /// The results to filter; None for a first scan.
    prev: Option<ScanSet>,
    budget: u64,
    keep_undo: bool,
    first: Option<Arc<ScanSet>>,
    /// What relative searches compare with instead of the previous values.
    base: Option<Arc<ScanSet>>,
    /// The tab the results go to.
    tab: u32,
}

/// A tab or group name: trimmed, at most 32 characters, no control characters; empty
/// means none.
fn short_name(name: &str, what: &str) -> Result<String> {
    let n = name.trim();
    if n.chars().count() > 32 || n.chars().any(char::is_control) {
        return Err(Error::BadRequest(format!(
            "{what} names are at most 32 characters, without control characters"
        )));
    }
    Ok(n.into())
}

/// Most search tabs at once.
pub const MAX_TABS: usize = 8;

/// One search (Cheat Engine's scan tab): its own results and history.
#[derive(Default)]
struct Tab {
    id: u32,
    /// The user's label; empty shows the default.
    name: String,
    results: Option<ScanSet>,
    summary: Option<Summary>,
    /// Results from before the last next scan, when the copy fitted in free memory.
    undo: Option<ScanSet>,
    /// The first scan's results, for "compare to first scan", when they fitted.
    first: Option<Arc<ScanSet>>,
    /// Named copies of earlier results to compare with (Cheat Engine's saved scans).
    saved: Vec<(String, Arc<ScanSet>)>,
    error: Option<String>,
    duration_ms: u64,
}

struct State {
    target: Option<Target>,
    /// Never empty.
    tabs: Vec<Tab>,
    next_tab: u32,
    /// The tab whose scan is running; one scan runs at a time.
    scanning: Option<u32>,
    /// The running pointer job's tab and step; it shares the one-job-at-a-time rule
    /// with scans.
    pointer_job: Option<(u32, Phase)>,
    /// Pointer scan tabs; never empty.
    ptabs: Vec<PointerTab>,
    next_ptab: u32,
    /// Find what writes / accesses: the last one's results, and whether it runs.
    trace: Option<trace_job::TraceState>,
    tracing: bool,
    watch: Vec<Watch>,
    /// `$name` bases for watch entries; saved and loaded with the watch list.
    vars: Vars,
    /// Variables that are pointer catchers: their definition (installed ones live in
    /// `Target::hooks`).
    catches: BTreeMap<String, catchers::CatchDef>,
    next_id: u64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            target: None,
            tabs: vec![Tab {
                id: 1,
                ..Tab::default()
            }],
            next_tab: 1,
            scanning: None,
            pointer_job: None,
            ptabs: vec![PointerTab::new(1)],
            next_ptab: 1,
            trace: None,
            tracing: false,
            watch: Vec::new(),
            vars: Vars::new(),
            catches: BTreeMap::new(),
            next_id: 0,
        }
    }
}

pub struct Engine {
    host: Arc<dyn Host>,
    pool: rayon::ThreadPool,
    progress: Progress,
    /// Memory left to the game when sizing a first scan's budget.
    reserve: u64,
    mem_available: fn() -> Option<u64>,
    state: Mutex<State>,
    /// `--data`: where saved lists go; unset, saving and loading are refused.
    data: std::sync::OnceLock<std::path::PathBuf>,
}

impl State {
    /// Refuses while a scan or pointer scan runs.
    fn idle(&self) -> Result<()> {
        if self.scanning.is_some() {
            return Err(busy());
        }
        if self.pointer_job.is_some() {
            return Err(pointer_busy());
        }
        if self.tracing {
            return Err(trace_job::busy());
        }
        Ok(())
    }

    /// Index of tab `id`, or of the first tab when None.
    fn tab_index(&self, id: Option<u32>) -> Result<usize> {
        match id {
            None => Ok(0),
            Some(id) => self
                .tabs
                .iter()
                .position(|t| t.id == id)
                .ok_or_else(|| Error::NotFound(format!("no search tab {id}"))),
        }
    }

    fn tab(&self, id: Option<u32>) -> Result<&Tab> {
        Ok(&self.tabs[self.tab_index(id)?])
    }

    /// Tab `id`, unless its scan is running.
    fn idle_tab(&mut self, id: Option<u32>) -> Result<&mut Tab> {
        let i = self.tab_index(id)?;
        if self.scanning == Some(self.tabs[i].id) {
            return Err(busy());
        }
        Ok(&mut self.tabs[i])
    }

    /// A watch location may only name a variable that exists.
    fn check_var(&self, loc: &Location) -> Result<()> {
        match loc.var() {
            Some(v) if !self.vars.contains_key(v) => {
                Err(Error::BadRequest(format!("no variable ${v}")))
            }
            _ => Ok(()),
        }
    }

    /// A fresh state for another process (or none): one empty tab, no watch list.
    /// Pointer paths are kept: they name modules, not addresses, so they apply to the
    /// game's next run too (Cheat Engine's pointer rescan after a restart).
    fn released(&mut self, target: Option<Target>) -> Self {
        Self {
            target,
            next_id: self.next_id,
            ptabs: std::mem::take(&mut self.ptabs),
            next_ptab: self.next_ptab,
            ..Self::default()
        }
    }
}

impl Tab {
    /// The first scan or the saved scan a relative next scan compares with, if any.
    fn compare_base(&self, req: &Request) -> Result<Option<Arc<ScanSet>>> {
        if self.results.is_none() || !req.op.relative() {
            return Ok(None);
        }
        let name = req.compare_to.as_deref().filter(|n| !n.is_empty());
        match (req.compare_first, name) {
            (true, Some(_)) => Err(Error::BadRequest(
                "compare to the first scan or to a saved scan, not both".into(),
            )),
            (true, None) => self.first.clone().map(Some).ok_or_else(|| {
                Error::BadRequest(
                    "the first scan's values were not kept (not enough free memory)".into(),
                )
            }),
            (false, Some(n)) => self
                .saved
                .iter()
                .find(|(s, _)| s == n)
                .map(|(_, s)| Some(s.clone()))
                .ok_or_else(|| Error::BadRequest(format!("no saved scan named {n:?}"))),
            (false, None) => Ok(None),
        }
    }
}

/// `MemAvailable` from /proc/meminfo, in bytes.
pub fn mem_available() -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = info.lines().find(|l| l.starts_with("MemAvailable:"))?;
    let kb: u64 = line.split_ascii_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

fn summarize(r: &ScanSet) -> Summary {
    Summary {
        ty: r.ty,
        aligned: r.aligned,
        scans: r.scans,
        count: r.count(),
    }
}

#[derive(Serialize)]
pub struct ProcessStatus {
    pub pid: i32,
    pub name: String,
    pub alive: bool,
}

#[derive(Serialize)]
pub struct TabInfo {
    pub id: u32,
    pub name: String,
    #[serde(rename = "type")]
    pub ty: Option<ValueType>,
    pub count: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// The tab the rest of the fields describe.
    pub tab: u32,
    pub tabs: Vec<TabInfo>,
    /// The tab whose scan is running.
    pub scanning_tab: Option<u32>,
    pub process: Option<ProcessStatus>,
    /// The attached process is stopped (Pause).
    pub paused: bool,
    pub scanning: bool,
    pub progress: f64,
    pub count: u64,
    #[serde(rename = "type")]
    pub ty: Option<ValueType>,
    pub aligned: bool,
    pub scans: u32,
    pub can_undo: bool,
    pub can_compare_first: bool,
    /// Names of the saved scans.
    pub saved: Vec<String>,
    pub error: Option<String>,
    pub duration_ms: u64,
    /// The running job: `scan` or `pointers`.
    pub job: Option<&'static str>,
    /// The running pointer job's step: `map` (reading memory), `paths` or `rescan`.
    pub phase: Option<&'static str>,
    /// The pointer tab the pointer job runs in.
    pub pointer_tab: Option<u32>,
    /// Every pointer tab.
    pub pointers: Vec<PointerStatus>,
}

#[derive(Serialize)]
pub struct ModuleItem {
    pub name: String,
    pub path: String,
    pub start: String,
    pub end: String,
}

#[derive(Serialize)]
pub struct Item {
    pub address: String,
    /// `module+offset` when the address is inside a module's image: the same after a restart.
    #[serde(rename = "static", skip_serializing_if = "Option::is_none")]
    pub static_name: Option<String>,
    /// The match's own type: differs per item after an "All" scan.
    #[serde(rename = "type")]
    pub ty: ValueType,
    pub value: Option<String>,
    pub previous: String,
}

#[derive(Serialize)]
pub struct Page {
    pub total: u64,
    pub items: Vec<Item>,
}

#[derive(Serialize)]
pub struct WatchItem {
    pub id: u64,
    /// The resolved address; null when a module or pointer on the way is missing.
    pub address: Option<String>,
    pub base: String,
    pub offsets: Vec<String>,
    #[serde(rename = "type")]
    pub ty: ValueType,
    /// Bytes shown and frozen.
    pub length: usize,
    pub label: String,
    pub group: String,
    pub frozen: bool,
    pub value: Option<String>,
}

#[derive(Deserialize, Default)]
pub struct WatchPatch {
    pub value: Option<String>,
    /// A new location: `base`, with `offsets` (kept when only `base` is given).
    pub base: Option<String>,
    pub offsets: Option<Vec<String>>,
    pub frozen: Option<bool>,
    pub label: Option<String>,
    pub group: Option<String>,
}

#[derive(Serialize)]
pub struct WriteAll {
    pub written: u64,
    pub failed: u64,
}

fn read_value(mem: &dyn Memory, addr: u64, ty: ValueType, size: usize) -> Option<String> {
    let mut b = vec![0u8; size];
    (mem.read_at(addr, &mut b) == size).then(|| format_bytes(ty, &b))
}

impl Engine {
    pub fn new(host: Arc<dyn Host>, workers: usize, reserve: u64) -> Arc<Self> {
        Self::with_meminfo(host, workers, reserve, mem_available)
    }

    pub fn with_meminfo(
        host: Arc<dyn Host>,
        workers: usize,
        reserve: u64,
        mem_available: fn() -> Option<u64>,
    ) -> Arc<Self> {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(workers.max(1))
            .thread_name(|i| format!("scan-{i}"))
            .build()
            .expect("building the scan thread pool");
        Arc::new(Self {
            host,
            pool,
            progress: Progress::default(),
            reserve,
            mem_available,
            state: Mutex::default(),
            data: std::sync::OnceLock::new(),
        })
    }

    pub fn set_data_dir(&self, dir: std::path::PathBuf) {
        let _ = self.data.set(dir);
    }

    /// Whether a copy of `bytes` fits in free memory after the reserve.
    fn fits(&self, bytes: u64) -> bool {
        (self.mem_available)().is_none_or(|a| bytes <= a.saturating_sub(self.reserve))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn target_mem(st: &State) -> Result<Arc<dyn Memory>> {
        st.target
            .as_ref()
            .map(|t| t.mem.clone())
            .ok_or_else(|| Error::BadRequest("attach to a process first".into()))
    }

    /// Mapped files of the attached process, with the address range each spans.
    pub fn modules(&self) -> Result<Vec<ModuleItem>> {
        let (mem, name) = {
            let st = self.lock();
            let t = st
                .target
                .as_ref()
                .ok_or_else(|| Error::BadRequest("attach to a process first".into()))?;
            (t.mem.clone(), t.name.clone())
        };
        let mods = Modules::load(&*mem, &name)
            .map_err(|e| Error::BadRequest(format!("reading the memory map: {e}")))?;
        let items = mods
            .list
            .iter()
            .map(|m| ModuleItem {
                name: m.name.clone(),
                path: m.path.clone(),
                start: fmt_addr(m.start),
                end: fmt_addr(m.end),
            })
            .collect();
        if let Some(t) = self
            .lock()
            .target
            .as_mut()
            .filter(|t| Arc::ptr_eq(&t.mem, &mem))
        {
            t.modules = Some((mods, Instant::now()));
        }
        Ok(items)
    }

    pub fn processes(&self) -> Result<Vec<ProcInfo>> {
        self.host
            .processes()
            .map_err(|e| Error::BadRequest(format!("listing processes: {e}")))
    }

    pub fn attach(&self, pid: i32) -> Result<(i32, String)> {
        let mut st = self.lock();
        st.idle()?;
        let mem = self.host.open(pid).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::NotFound(format!("no process {pid}")),
            _ => Error::BadRequest(format!("attaching to {pid}: {e}")),
        })?;
        let name = self
            .host
            .processes()
            .ok()
            .and_then(|ps| ps.into_iter().find(|p| p.pid == pid))
            .map_or_else(|| pid.to_string(), |p| p.name);
        *st = st.released(Some(Target {
            pid,
            name: name.clone(),
            mem,
            paused: false,
            modules: None,
            hooks: BTreeMap::new(),
        }));
        Ok((pid, name))
    }

    /// The process, the scan in progress, and tab `tab`'s results.
    pub fn status(&self, tab: Option<u32>) -> Result<Status> {
        let st = self.lock();
        let t = st.tab(tab)?;
        let s = t.summary;
        Ok(Status {
            tab: t.id,
            tabs: st
                .tabs
                .iter()
                .map(|t| TabInfo {
                    id: t.id,
                    name: t.name.clone(),
                    ty: t.summary.map(|s| s.ty),
                    count: t.summary.map_or(0, |s| s.count),
                })
                .collect(),
            scanning_tab: st.scanning,
            process: st.target.as_ref().map(|t| ProcessStatus {
                pid: t.pid,
                name: t.name.clone(),
                alive: t.mem.alive(),
            }),
            paused: st.target.as_ref().is_some_and(|t| t.paused),
            scanning: st.scanning.is_some(),
            progress: if st.scanning.is_some() || st.pointer_job.is_some() || st.tracing {
                self.progress.fraction()
            } else {
                0.0
            },
            count: s.map_or(0, |s| s.count),
            ty: s.map(|s| s.ty),
            aligned: s.is_none_or(|s| s.aligned),
            scans: s.map_or(0, |s| s.scans),
            can_undo: t.undo.is_some(),
            can_compare_first: t.first.is_some(),
            saved: t.saved.iter().map(|(n, _)| n.clone()).collect(),
            error: t.error.clone(),
            duration_ms: t.duration_ms,
            job: if st.scanning.is_some() {
                Some("scan")
            } else if st.tracing {
                Some("trace")
            } else {
                st.pointer_job.map(|_| "pointers")
            },
            phase: st.pointer_job.map(|(_, p)| match p {
                Phase::Map => "map",
                Phase::Paths => "paths",
                Phase::Rescan => "rescan",
            }),
            pointer_tab: st.pointer_job.map(|(t, _)| t),
            pointers: st.ptabs.iter().map(PointerTab::status).collect(),
        })
    }

    pub fn add_tab(&self) -> Result<u32> {
        let mut st = self.lock();
        if st.tabs.len() >= MAX_TABS {
            return Err(Error::BadRequest(format!("at most {MAX_TABS} search tabs")));
        }
        st.next_tab += 1;
        let id = st.next_tab;
        st.tabs.push(Tab {
            id,
            ..Tab::default()
        });
        Ok(id)
    }

    /// Labels a search tab; renaming is allowed while its scan runs.
    pub fn rename_tab(&self, id: u32, name: &str) -> Result<()> {
        let name = short_name(name, "tab")?;
        let mut st = self.lock();
        let i = st.tab_index(Some(id))?;
        st.tabs[i].name = name;
        Ok(())
    }

    /// Closes a tab and frees its results; the last tab stays.
    pub fn delete_tab(&self, id: u32) -> Result<()> {
        let mut st = self.lock();
        st.idle_tab(Some(id))?;
        if st.tabs.len() == 1 {
            return Err(Error::BadRequest(
                "the last search tab cannot be closed".into(),
            ));
        }
        st.tabs.retain(|t| t.id != id);
        Ok(())
    }

    /// Stops or resumes the attached process.
    pub fn set_paused(&self, on: bool) -> Result<()> {
        let mut st = self.lock();
        if st.tracing {
            return Err(trace_job::busy());
        }
        let t = st
            .target
            .as_mut()
            .ok_or_else(|| Error::BadRequest("attach to a process first".into()))?;
        if on {
            t.mem
                .pause()
                .map_err(|e| Error::BadRequest(format!("pausing {}: {e}", t.name)))?;
        } else {
            t.mem.resume();
        }
        t.paused = on;
        Ok(())
    }

    pub fn start_scan(self: &Arc<Self>, tab: Option<u32>, mut req: Request) -> Result<()> {
        let mut st = self.lock();
        let mem = Self::target_mem(&st)?;
        // Already paused by the user: the scan must not resume it when it ends.
        if st.target.as_ref().is_some_and(|t| t.paused) {
            req.pause = false;
        }
        st.idle()?;
        let t = st.idle_tab(tab)?;
        scan::check(&req, t.results.as_ref()).map_err(Error::BadRequest)?;
        let base = t.compare_base(&req)?;
        let budget = match t.results {
            None => self.first_scan_budget(&*mem, &req)?,
            Some(_) => u64::MAX,
        };

        let prev = t.results.take();
        // Free the old copy before measuring memory for the new one.
        t.undo = None;
        let keep_undo = prev.as_ref().is_some_and(|r| self.fits(r.cost()));
        if prev.is_none() {
            t.first = None;
        }
        t.error = None;
        let job = Job {
            first: t.first.clone(),
            tab: t.id,
            mem,
            req,
            prev,
            budget,
            keep_undo,
            base,
        };
        st.scanning = Some(job.tab);
        self.progress.start(0);
        drop(st);

        let me = self.clone();
        std::thread::Builder::new()
            .name("scan".into())
            .spawn(move || me.run_scan(job))
            .map_err(|e| Error::BadRequest(format!("starting the scan: {e}")))?;
        Ok(())
    }

    /// Memory a first scan's results may use; an unknown-value scan that would not fit
    /// is refused up front.
    fn first_scan_budget(&self, mem: &dyn Memory, req: &Request) -> Result<u64> {
        let budget = (self.mem_available)().map_or(u64::MAX, |a| a.saturating_sub(self.reserve));
        if req.op == scan::Op::Any {
            let regions = mem
                .regions()
                .map_err(|e| Error::BadRequest(format!("reading the memory map: {e}")))?;
            let need = scan::snapshot_cost(&regions, req);
            if need > budget {
                return Err(Error::BadRequest(format!(
                    "not enough free memory for an unknown-value scan: it needs {} MB, {} MB are free after leaving {} MB to the game",
                    need >> 20,
                    budget >> 20,
                    self.reserve >> 20
                )));
            }
        }
        Ok(budget)
    }

    fn run_scan(&self, job: Job) {
        let Job {
            mem,
            req,
            prev,
            budget,
            keep_undo,
            first,
            base,
            tab,
        } = job;
        let started = Instant::now();
        let ctx = Ctx {
            mem: &*mem,
            pool: &self.pool,
            progress: &self.progress,
            budget,
        };
        let paused = if req.pause {
            Some(Paused::new(&*mem))
        } else {
            None
        };
        let mut undo = None;
        let mut kept_first = first.clone();
        let (results, error) = match prev {
            None => match scan::first_scan_set(&ctx, &req) {
                Ok(r) => {
                    kept_first = self.fits(r.cost()).then(|| Arc::new(r.clone()));
                    (Some(r), None)
                }
                Err(e) => (None, Some(e.to_string())),
            },
            Some(mut r) => {
                if keep_undo {
                    undo = Some(r.clone());
                }
                let err = scan::rescan_set(&ctx, &req, &mut r, base.as_deref())
                    .err()
                    .map(|e| match e {
                        ScanError::Cancelled => {
                            "stopped before the end; run the same search again to finish it".into()
                        }
                        e => e.to_string(),
                    });
                (Some(r), err)
            }
        };
        let error = match paused {
            Some(Err(e)) => error.or(Some(format!(
                "could not pause the game ({e}); it kept running during the scan"
            ))),
            // Resumes the game before the results are published, unless the user paused
            // it meanwhile.
            p => {
                if self.lock().target.as_ref().is_some_and(|t| t.paused) {
                    std::mem::forget(p);
                } else {
                    drop(p);
                }
                error
            }
        };
        let mut st = self.lock();
        st.scanning = None;
        // The tab cannot be closed, nor the process changed, while its scan runs.
        let Ok(t) = st.idle_tab(Some(tab)) else {
            return;
        };
        t.summary = results.as_ref().map(summarize);
        t.results = results;
        t.undo = undo;
        t.first = kept_first;
        t.error = error;
        t.duration_ms = started.elapsed().as_millis() as u64;
    }

    pub fn stop(&self) {
        self.progress
            .cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Drops tab `tab`'s results, history and saved scans.
    pub fn reset(&self, tab: Option<u32>) -> Result<()> {
        let mut st = self.lock();
        let t = st.idle_tab(tab)?;
        *t = Tab {
            id: t.id,
            ..Tab::default()
        };
        Ok(())
    }

    /// Keeps a named copy of the current results to compare later scans with.
    pub fn save_scan(&self, tab: Option<u32>, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 40 {
            return Err(Error::BadRequest(
                "give the saved scan a name of 1 to 40 characters".into(),
            ));
        }
        let mut st = self.lock();
        let t = st.idle_tab(tab)?;
        let r = t
            .results
            .as_ref()
            .ok_or_else(|| Error::BadRequest("no results to save".into()))?;
        if !self.fits(r.cost()) {
            return Err(Error::BadRequest(format!(
                "not enough free memory for a copy of the results ({} MB)",
                r.cost() >> 20
            )));
        }
        let copy = Arc::new(r.clone());
        t.saved.retain(|(n, _)| n != name);
        t.saved.push((name.to_string(), copy));
        Ok(())
    }

    pub fn delete_saved(&self, tab: Option<u32>, name: &str) -> Result<()> {
        let mut st = self.lock();
        let i = st.tab_index(tab)?;
        let t = &mut st.tabs[i];
        let before = t.saved.len();
        t.saved.retain(|(n, _)| n != name);
        if t.saved.len() == before {
            return Err(Error::NotFound(format!("no saved scan named {name:?}")));
        }
        Ok(())
    }

    /// Restores the results from before the last next scan.
    pub fn undo(&self, tab: Option<u32>) -> Result<()> {
        let mut st = self.lock();
        let t = st.idle_tab(tab)?;
        let prev = t.undo.take().ok_or_else(|| {
            Error::BadRequest("nothing to undo: no next scan was kept since the last change".into())
        })?;
        t.summary = Some(summarize(&prev));
        t.results = Some(prev);
        t.error = None;
        Ok(())
    }

    /// Releases the process: closes its memory, drops results and the watch list.
    pub fn detach(&self) -> Result<()> {
        let mut st = self.lock();
        st.idle()?;
        *st = st.released(None);
        Ok(())
    }

    pub fn results(&self, tab: Option<u32>, offset: u64, limit: usize) -> Result<Page> {
        let mut st = self.lock();
        let mem = Self::target_mem(&st)?;
        let t = st.idle_tab(tab)?;
        let Some(r) = &t.results else {
            return Ok(Page {
                total: 0,
                items: Vec::new(),
            });
        };
        let (total, page) = (r.count(), r.page(offset, limit));
        let mods = st
            .target
            .as_mut()
            .expect("attached")
            .modules(std::iter::empty());
        let items = page
            .into_iter()
            .map(|(ty, size, addr, prev)| Item {
                address: fmt_addr(addr),
                static_name: mods.static_name(addr),
                ty,
                value: read_value(&*mem, addr, ty, size),
                previous: format_bytes(ty, &prev),
            })
            .collect();
        Ok(Page { total, items })
    }

    pub fn write(&self, address: &str, ty: ValueType, value: &str) -> Result<()> {
        let addr = parse_addr(address)?;
        let bytes = parse_bytes(ty, value).map_err(Error::BadRequest)?;
        let mem = Self::target_mem(&self.lock())?;
        mem.write_at(addr, &bytes)
            .map_err(|e| Error::BadRequest(format!("writing {}: {e}", fmt_addr(addr))))
    }

    pub fn write_all(&self, tab: Option<u32>, value: &str) -> Result<WriteAll> {
        let mut st = self.lock();
        let mem = Self::target_mem(&st)?;
        let r = st
            .idle_tab(tab)?
            .results
            .as_ref()
            .ok_or_else(|| Error::BadRequest("no results to write".into()))?;
        if r.count() > WRITE_ALL_MAX {
            return Err(Error::BadRequest(format!(
                "{} matches; narrow down to {WRITE_ALL_MAX} or fewer before writing all",
                r.count()
            )));
        }
        // After an "All" scan each type needs the value in its own encoding; types the
        // value does not fit are skipped.
        let mut bytes = Vec::new();
        for p in &r.parts {
            if let Ok(b) = parse_bytes(p.ty, value) {
                bytes.push((p.ty, b));
            }
        }
        if bytes.is_empty() {
            return Err(Error::BadRequest(
                parse_bytes(r.parts.first().map_or(r.ty, |p| p.ty), value)
                    .err()
                    .unwrap_or_else(|| "the value fits none of the types".into()),
            ));
        }
        let mut out = WriteAll {
            written: 0,
            failed: 0,
        };
        for (ty, _, addr, _) in r.page(0, r.count() as usize) {
            let Some((_, b)) = bytes.iter().find(|(t, _)| *t == ty) else {
                continue;
            };
            match mem.write_at(addr, b) {
                Ok(()) => out.written += 1,
                Err(_) => out.failed += 1,
            }
        }
        Ok(out)
    }

    /// Resolves every watch entry's location in one go (one module lookup).
    fn resolve_watch(st: &mut State) -> Option<Resolved> {
        let State {
            target,
            watch,
            vars,
            ..
        } = st;
        let t = target.as_mut()?;
        let mem = t.mem.clone();
        let mods = t.modules(watch.iter().filter_map(|w| w.loc.needs_module_in(vars)));
        let addrs = watch
            .iter()
            .map(|w| w.loc.resolve_in(&*mem, mods, vars))
            .collect();
        Some((mem, addrs))
    }

    pub fn watch_list(&self) -> Vec<WatchItem> {
        let mut st = self.lock();
        let Some((mem, addrs)) = Self::resolve_watch(&mut st) else {
            return Vec::new();
        };
        st.watch
            .iter()
            .zip(addrs)
            .map(|(w, addr)| WatchItem {
                id: w.id,
                address: addr.map(fmt_addr),
                base: w.loc.base_string(),
                offsets: w.loc.offset_strings(),
                ty: w.ty,
                length: w.size,
                label: w.label.clone(),
                group: w.group.clone(),
                frozen: w.frozen.is_some(),
                value: addr.and_then(|a| read_value(&*mem, a, w.ty, w.size)),
            })
            .collect()
    }

    /// `size`: needed for byte arrays and strings unless the current results have their type.
    pub fn watch_add(
        &self,
        base: &str,
        offsets: &[String],
        ty: ValueType,
        size: Option<usize>,
        label: String,
        group: &str,
    ) -> Result<u64> {
        let loc = Location::parse(base, offsets).map_err(Error::BadRequest)?;
        let group = short_name(group, "group")?;
        let mut st = self.lock();
        Self::target_mem(&st)?;
        st.check_var(&loc)?;
        let size = match (ty.variable(), size) {
            (false, _) => ty.size(),
            (true, Some(n)) if (1..=MAX_PATTERN).contains(&n) => n,
            (true, Some(_)) => {
                return Err(Error::BadRequest(format!(
                    "the length must be 1 to {MAX_PATTERN} bytes"
                )));
            }
            // The length from whichever search found a value of this type.
            (true, None) => st
                .tabs
                .iter()
                .find_map(|t| t.results.as_ref()?.size_of(ty))
                .ok_or_else(|| Error::BadRequest("give the length in bytes".into()))?,
        };
        st.next_id += 1;
        let id = st.next_id;
        st.watch.push(Watch {
            id,
            loc,
            ty,
            size,
            label,
            group,
            frozen: None,
        });
        Ok(id)
    }

    pub fn watch_patch(&self, id: u64, patch: WatchPatch) -> Result<()> {
        let group = patch
            .group
            .as_deref()
            .map(|g| short_name(g, "group"))
            .transpose()?;
        let mut st = self.lock();
        let i = st
            .watch
            .iter()
            .position(|w| w.id == id)
            .ok_or_else(|| Error::NotFound(format!("no watch entry {id}")))?;
        if patch.base.is_some() || patch.offsets.is_some() {
            let w = &st.watch[i];
            let base = patch.base.clone().unwrap_or_else(|| w.loc.base_string());
            let offsets = patch
                .offsets
                .clone()
                .unwrap_or_else(|| w.loc.offset_strings());
            let loc = Location::parse(&base, &offsets).map_err(Error::BadRequest)?;
            st.check_var(&loc)?;
            st.watch[i].loc = loc;
        }
        let (mem, addrs) = Self::resolve_watch(&mut st)
            .ok_or_else(|| Error::BadRequest("attach to a process first".into()))?;
        let addr = addrs[i];
        let w = &mut st.watch[i];
        let unresolved = || {
            Error::BadRequest(format!(
                "{} does not resolve to an address now",
                w.loc.base_string()
            ))
        };
        let value = patch
            .value
            .as_deref()
            .map(|v| parse_bytes(w.ty, v).map_err(Error::BadRequest))
            .transpose()?;
        if let Some(bytes) = &value {
            let a = addr.ok_or_else(unresolved)?;
            mem.write_at(a, bytes)
                .map_err(|e| Error::BadRequest(format!("writing {}: {e}", fmt_addr(a))))?;
        }
        let freeze = patch.frozen.unwrap_or(w.frozen.is_some());
        let frozen = match (freeze, value) {
            (false, _) => None,
            (true, Some(bytes)) => Some(bytes),
            (true, None) if w.frozen.is_some() => w.frozen.clone(),
            // Freezing without a value keeps the current one.
            (true, None) => {
                let a = addr.ok_or_else(unresolved)?;
                let mut b = vec![0u8; w.size];
                if mem.read_at(a, &mut b) != b.len() {
                    return Err(Error::BadRequest(format!(
                        "cannot read {} to freeze it",
                        fmt_addr(a)
                    )));
                }
                Some(b)
            }
        };
        w.frozen = frozen;
        if let Some(label) = patch.label {
            w.label = label;
        }
        if let Some(g) = group {
            w.group = g;
        }
        Ok(())
    }

    /// Puts the watch list in the order of `ids`, which must name every entry once.
    pub fn watch_order(&self, ids: &[u64]) -> Result<()> {
        let mut st = self.lock();
        let mut sorted = ids.to_vec();
        sorted.sort_unstable();
        let mut have: Vec<u64> = st.watch.iter().map(|w| w.id).collect();
        have.sort_unstable();
        if sorted != have {
            return Err(Error::Conflict(
                "the address list changed meanwhile; reload it".into(),
            ));
        }
        st.watch
            .sort_by_key(|w| ids.iter().position(|&id| id == w.id));
        Ok(())
    }

    pub fn watch_delete(&self, id: u64) -> Result<()> {
        let mut st = self.lock();
        let before = st.watch.len();
        st.watch.retain(|w| w.id != id);
        if st.watch.len() == before {
            return Err(Error::NotFound(format!("no watch entry {id}")));
        }
        Ok(())
    }

    /// Writes frozen values every 100 ms, for the life of the process.
    pub fn start_freezer(self: &Arc<Self>) {
        let me = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("freeze".into())
            .spawn(move || {
                while let Some(engine) = me.upgrade() {
                    engine.freeze_tick();
                    drop(engine);
                    std::thread::sleep(FREEZE_EVERY);
                }
            })
            .expect("starting the freeze thread");
    }

    fn freeze_tick(&self) {
        let (mem, writes) = {
            let mut st = self.lock();
            if !st.watch.iter().any(|w| w.frozen.is_some()) {
                return;
            }
            // Resolved every tick, so a freeze follows the pointer when the game moves it.
            let Some((mem, addrs)) = Self::resolve_watch(&mut st) else {
                return;
            };
            let writes: Vec<(u64, Vec<u8>)> = st
                .watch
                .iter()
                .zip(addrs)
                .filter_map(|(w, a)| Some((a?, w.frozen.clone()?)))
                .collect();
            (mem, writes)
        };
        for (addr, bytes) in writes {
            let _ = mem.write_at(addr, &bytes);
        }
    }
}
