//! Session state behind the HTTP API: attached process, scan lifecycle, writes, watch list.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::features::{Feature, Features};
use crate::location::{Location, Vars};
use crate::memory::{Memory, Paused};
use crate::modules::Modules;
use crate::pointers::Phase;
use job::{Job, JobGuard};

mod catchers;
mod job;
mod memory_view;
mod pointer_files;
mod pointer_tabs;
pub mod presets;
pub mod saved;
mod scan_files;
pub mod structs;
mod tabs;
#[cfg(feature = "debugger")]
mod trace_job;
pub mod unity;
mod vars;
mod watch;
mod watch_ct;
mod watch_files;
use crate::process::{Host, ProcInfo};
use crate::scan::{self, Ctx, Progress, Request, ScanError, ScanSet};
pub use crate::value::fmt_addr;
use crate::value::{self, ValueType, format_bytes, parse_bytes};
pub use catchers::CatchDef;
use catchers::Catchers;
use pointer_tabs::Pointers;
use tabs::{TabItem, Tabs};
use watch::{Watch, WatchList};
pub use watch::{WatchItem, WatchPatch};

pub use pointer_tabs::{
    ByAddress, ByValue, PathItem, PathPage, PointerStatus, PointersStatus, RescanBy,
};
pub use scan_files::{LoadedScan, UPLOAD_LIMIT as SCAN_UPLOAD_LIMIT};

/// Most matches `write_all` will touch.
pub const WRITE_ALL_MAX: u64 = 10_000;

/// How often a missing module name may reload the module list (a DLL loaded later).
const MODULES_REFRESH: Duration = Duration::from_secs(1);

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    BadRequest(String),
    Conflict(String),
    NotFound(String),
}

impl Error {
    /// The message, whatever the kind.
    pub fn message(self) -> String {
        match self {
            Error::BadRequest(m) | Error::Conflict(m) | Error::NotFound(m) => m,
        }
    }
}

type Result<T> = std::result::Result<T, Error>;

/// An API address: hex with a required `0x`.
pub fn parse_addr(s: &str) -> Result<u64> {
    value::parse_addr(s).map_err(Error::BadRequest)
}

struct Target {
    pid: i32,
    name: String,
    mem: Arc<dyn Memory>,
    /// Stopped by the user (Pause in the UI), until resumed or released.
    paused: bool,
    /// Loaded on first use; see `Target::modules`.
    modules: Option<(Arc<Modules>, Instant)>,
    /// IL2CPP classes, found on first use (Unity card or a named location); None with
    /// the `unity` feature off.
    unity: Option<Arc<unity::UnityCell>>,
}

impl Target {
    /// The module list, reloaded (at most once a second) when one of `names` is missing.
    fn modules<'a>(&mut self, mut names: impl Iterator<Item = &'a str>) -> &Arc<Modules> {
        let stale = match &self.modules {
            None => true,
            Some((m, at)) => at.elapsed() >= MODULES_REFRESH && names.any(|n| !m.has(n)),
        };
        if stale {
            let m = Modules::load(&*self.mem, &self.name).unwrap_or_else(|_| Modules {
                ptr_size: 8,
                ..Modules::default()
            });
            self.cache_modules(m);
        }
        &self.modules.as_ref().expect("just loaded").0
    }

    /// Keeps `m` as the module list, with the Unity names so named paths resolve through it.
    fn cache_modules(&mut self, mut m: Modules) {
        m.names = self
            .unity
            .clone()
            .map(|c| c as Arc<dyn crate::location::Names>);
        self.modules = Some((Arc::new(m), Instant::now()));
    }
}

impl Target {
    /// Refuses while the user has the game paused (ptrace and a stopped game do not mix).
    #[cfg(feature = "debugger")]
    fn require_running(&self) -> Result<()> {
        if self.paused {
            return Err(Error::BadRequest(
                "the game is paused; resume it first".into(),
            ));
        }
        Ok(())
    }

    fn unpause(&mut self) {
        if self.paused {
            self.mem.resume();
            self.paused = false;
        }
    }
}

impl Drop for Target {
    /// Releasing a process (detach, attaching another) never leaves it stopped.
    fn drop(&mut self) {
        self.unpause();
    }
}

#[derive(Clone, Copy)]
struct Summary {
    ty: ValueType,
    aligned: bool,
    scans: u32,
    count: u64,
}

/// Everything a scan thread needs, taken from the state when the scan starts.
struct ScanJob {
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

/// The session. Core state first, then one field per feature that keeps any; a feature
/// that is off never fills its field.
struct State {
    target: Option<Target>,
    tabs: Tabs<Tab>,
    /// The background job; one runs at a time.
    job: Option<Job>,
    watch: WatchList,
    /// `$name` bases for watch entries; saved and loaded with the watch list.
    vars: Vars,
    /// Edit presets, kept like the variables.
    presets: Vec<presets::Preset>,
    /// The last preset applied: its outcome so far.
    preset_run: Option<presets::PresetRun>,
    /// Auto Assembler scripts from imported Cheat Engine tables: text only, never run.
    scripts: Vec<crate::ct::Script>,
    /// Structure dissector definitions, kept like the presets.
    structs: Vec<structs::StructDef>,
    pointers: Pointers,
    /// Find what writes / accesses: the last one's results.
    #[cfg(feature = "debugger")]
    trace: Option<trace_job::TraceState>,
    catchers: Catchers,
}

impl Default for State {
    fn default() -> Self {
        Self {
            target: None,
            tabs: Tabs::new("search"),
            job: None,
            watch: WatchList::default(),
            vars: Vars::new(),
            presets: Vec::new(),
            preset_run: None,
            scripts: Vec::new(),
            structs: Vec::new(),
            pointers: Pointers::default(),
            #[cfg(feature = "debugger")]
            trace: None,
            catchers: Catchers::default(),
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
    /// The `unity` feature: named locations and the Unity routes.
    unity_on: std::sync::atomic::AtomicBool,
    /// Asset engines whose feature is on (`engines`).
    asset_engines: Mutex<Vec<&'static crate::engines::AssetEngine>>,
}

fn attach_first() -> Error {
    Error::BadRequest("attach to a process first".into())
}

impl State {
    fn target(&self) -> Result<&Target> {
        self.target.as_ref().ok_or_else(attach_first)
    }

    fn target_mut(&mut self) -> Result<&mut Target> {
        self.target.as_mut().ok_or_else(attach_first)
    }

    /// Resolves `loc`, which may start from a variable, in the attached process: its
    /// memory, the address and the pointer size.
    fn resolve_expr(&mut self, loc: &Location) -> Result<(Arc<dyn Memory>, u64, usize)> {
        let State { target, vars, .. } = self;
        let t = target.as_mut().ok_or_else(attach_first)?;
        let mem = t.mem.clone();
        let mods = t.modules(loc.needs_module_in(vars).into_iter());
        let addr = loc
            .resolve_in(&*mem, mods, vars)
            .ok_or_else(|| Error::BadRequest(format!("no module for {:?}", loc.base_string())))?;
        Ok((mem, addr, mods.ptr_size))
    }

    /// Refuses while a job runs.
    fn idle(&self) -> Result<()> {
        self.job.map_or(Ok(()), |j| Err(j.busy()))
    }

    /// Like `idle`, but `own` (the job asking, if any) does not count.
    fn idle_but(&self, own: Option<Job>) -> Result<()> {
        match self.job {
            Some(j) if Some(j) != own => Err(j.busy()),
            _ => Ok(()),
        }
    }

    /// Search tab `id` (the first when None), unless its scan is running.
    fn idle_tab(&mut self, id: Option<u32>) -> Result<&mut Tab> {
        let job = self.job;
        let t = self.tabs.get_mut(id)?;
        match job {
            Some(j) if j.scan_tab() == Some(t.id) => Err(j.busy()),
            _ => Ok(t),
        }
    }

    /// A fresh state for another process (or none): one empty tab, no watch list, no
    /// variables. The old process is let go first. Only the pointer tabs are kept.
    fn released(&mut self, target: Option<Target>) -> Self {
        if let Some(old) = self.target.as_mut() {
            // Never left stopped; then its code is put back (catchers).
            old.unpause();
            self.catchers.release(&*old.mem);
        }
        Self {
            target,
            watch: self.watch.cleared(),
            pointers: std::mem::take(&mut self.pointers),
            ..Self::default()
        }
    }
}

impl TabItem for Tab {
    fn new(id: u32) -> Self {
        Self {
            id,
            ..Self::default()
        }
    }

    fn id(&self) -> u32 {
        self.id
    }

    fn name_mut(&mut self) -> &mut String {
        &mut self.name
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
    /// The running job: `scan`, `pointers`, `trace` or `preset`.
    pub job: Option<&'static str>,
    /// The running pointer job's step: `map` (reading memory), `paths` or `rescan`.
    pub phase: Option<&'static str>,
    /// The enabled features, in a fixed order.
    pub features: Vec<&'static str>,
    /// Absent without the `pointers` feature.
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub pointers: Option<PointersStatus>,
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
            unity_on: std::sync::atomic::AtomicBool::new(true),
            asset_engines: Mutex::new(crate::engines::ALL.iter().collect()),
        })
    }

    pub fn set_data_dir(&self, dir: std::path::PathBuf) {
        let _ = self.data.set(dir);
    }

    /// Switches named locations and IL2CPP detection on or off (the `unity` feature);
    /// takes effect at the next attach.
    pub fn set_unity(&self, on: bool) {
        self.unity_on
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// The asset engines to try on an IL2CPP game, by their features.
    pub fn set_asset_engines(&self, engines: Vec<&'static crate::engines::AssetEngine>) {
        *self.asset_engines.lock().unwrap() = engines;
    }

    /// Free memory after the reserve; unlimited when unknown.
    fn free_budget(&self) -> u64 {
        (self.mem_available)().map_or(u64::MAX, |a| a.saturating_sub(self.reserve))
    }

    /// Whether a copy of `bytes` fits in free memory after the reserve.
    fn fits(&self, bytes: u64) -> bool {
        bytes <= self.free_budget()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Mapped files of the attached process, with the address range each spans.
    pub fn modules(&self) -> Result<Vec<ModuleItem>> {
        let (mem, name) = {
            let st = self.lock();
            let t = st.target()?;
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
            t.cache_modules(mods);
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
            unity: self
                .unity_on
                .load(std::sync::atomic::Ordering::Relaxed)
                .then(|| {
                    let quantum = self
                        .asset_engines
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|e| e.feature == Feature::Quantum);
                    Arc::new(unity::UnityCell::new(pid, quantum))
                }),
        }));
        Ok((pid, name))
    }

    /// The process, the scan in progress, and tab `tab`'s results; with the fields of
    /// `features`.
    pub fn status(&self, tab: Option<u32>, features: Features) -> Result<Status> {
        let st = self.lock();
        let t = st.tabs.get(tab)?;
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
            scanning_tab: st.job.and_then(Job::scan_tab),
            process: st.target.as_ref().map(|t| ProcessStatus {
                pid: t.pid,
                name: t.name.clone(),
                alive: t.mem.alive(),
            }),
            paused: st.target.as_ref().is_some_and(|t| t.paused),
            scanning: st.job.is_some_and(|j| j.scan_tab().is_some()),
            progress: if st.job.is_some() {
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
            job: st.job.map(Job::name),
            phase: st.job.and_then(Job::phase).map(|p| match p {
                Phase::Map => "map",
                Phase::Paths => "paths",
                Phase::Rescan => "rescan",
            }),
            features: features.names(),
            pointers: features
                .has(Feature::Pointers)
                .then(|| st.pointers.status(st.job)),
        })
    }

    pub fn add_tab(&self) -> Result<u32> {
        self.lock().tabs.add()
    }

    /// Labels a search tab; renaming is allowed while its scan runs.
    pub fn rename_tab(&self, id: u32, name: &str) -> Result<()> {
        self.lock().tabs.rename(id, name)
    }

    /// Closes a tab and frees its results; the last tab stays.
    pub fn delete_tab(&self, id: u32) -> Result<()> {
        let mut st = self.lock();
        st.idle_tab(Some(id))?;
        st.tabs.remove(id)
    }

    /// Stops or resumes the attached process.
    pub fn set_paused(&self, on: bool) -> Result<()> {
        let mut st = self.lock();
        #[cfg(feature = "debugger")]
        if let Some(j) = st.job.filter(|j| *j == Job::Trace) {
            return Err(j.busy());
        }
        let t = st.target_mut()?;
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

    /// Ends the attached process (SIGKILL); it then shows as exited, like a game that quit.
    /// Refused while a job runs, which is still reading or tracing it.
    pub fn kill(&self) -> Result<()> {
        let mut st = self.lock();
        st.idle()?;
        let t = st.target_mut()?;
        t.mem
            .kill()
            .map_err(|e| Error::BadRequest(format!("killing {}: {e}", t.name)))
    }

    pub fn start_scan(self: &Arc<Self>, tab: Option<u32>, mut req: Request) -> Result<()> {
        let mut st = self.lock();
        let t = st.target()?;
        let mem = t.mem.clone();
        // Already paused by the user: the scan must not resume it when it ends.
        if t.paused {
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
        let job = ScanJob {
            first: t.first.clone(),
            tab: t.id,
            mem,
            req,
            prev,
            budget,
            keep_undo,
            base,
        };
        self.spawn_job(
            st,
            Job::Scan { tab: job.tab },
            job,
            Self::run_scan,
            |st, job| {
                if let Ok(t) = st.tabs.get_mut(Some(job.tab)) {
                    t.results = job.prev;
                }
            },
        )
    }

    /// Memory a first scan's results may use; an unknown-value scan that would not fit
    /// is refused up front.
    fn first_scan_budget(&self, mem: &dyn Memory, req: &Request) -> Result<u64> {
        let budget = self.free_budget();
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

    fn run_scan(&self, job: ScanJob, guard: JobGuard<'_>) {
        let ScanJob {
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
        let mut st = guard.finish();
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
        self.progress.cancel();
    }

    /// Drops tab `tab`'s results, history and saved scans; its label stays.
    pub fn reset(&self, tab: Option<u32>) -> Result<()> {
        let mut st = self.lock();
        let t = st.idle_tab(tab)?;
        *t = Tab {
            id: t.id,
            name: std::mem::take(&mut t.name),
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
        let t = st.tabs.get_mut(tab)?;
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
    /// Lets the process go before dowserd exits: stops the running job, resumes a paused
    /// game and puts back the code catchers patched (a hook left behind keeps running
    /// stubs in the game, and a later install would hook the hook).
    pub fn shutdown(&self) {
        self.stop();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while self.lock().job.is_some() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let mut st = self.lock();
        *st = st.released(None);
    }

    pub fn detach(&self) -> Result<()> {
        let mut st = self.lock();
        st.idle()?;
        *st = st.released(None);
        Ok(())
    }

    pub fn results(&self, tab: Option<u32>, offset: u64, limit: usize) -> Result<Page> {
        let (mem, mods, total, page) = {
            let mut st = self.lock();
            st.target()?;
            let t = st.idle_tab(tab)?;
            let Some(r) = &t.results else {
                return Ok(Page {
                    total: 0,
                    items: Vec::new(),
                });
            };
            let (total, page) = (r.count(), r.page(offset, limit));
            let t = st.target_mut()?;
            (
                t.mem.clone(),
                t.modules(std::iter::empty()).clone(),
                total,
                page,
            )
        };
        // The current values are read without the lock.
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
        // Under the lock, so a write racing a detach never reaches the released game.
        let st = self.lock();
        st.target()?
            .mem
            .write_at(addr, &bytes)
            .map_err(|e| Error::BadRequest(format!("writing {}: {e}", fmt_addr(addr))))
    }

    pub fn write_all(&self, tab: Option<u32>, value: &str) -> Result<WriteAll> {
        let mut st = self.lock();
        let mem = st.target()?.mem.clone();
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
}
