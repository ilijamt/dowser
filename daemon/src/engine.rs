//! Session state behind the HTTP API: attached process, scan lifecycle, writes, watch list.

use std::path::PathBuf;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::features::{Feature, Features};
use crate::location::{Location, Vars};
use crate::memory::{Memory, Paused};
use crate::modules::Modules;
pub use job::{FileOp, JobStatus, Outcome};
use job::{Job, JobGuard};

mod address_list;
mod catchers;
#[cfg(feature = "debugger")]
mod hooks;
#[cfg(feature = "debugger")]
pub use catchers::HookCode;
mod job;
pub mod knowledge;
pub(crate) mod memory_view;
mod pointer_files;
mod pointer_tabs;
pub mod presets;
pub mod saved;
mod scan_files;
#[cfg(feature = "debugger")]
mod scripts;
#[cfg(feature = "debugger")]
pub use scripts::{CheckResult, CodeView, ScriptView, Template};
#[cfg(feature = "debugger")]
mod speedhack;
#[cfg(feature = "debugger")]
pub use speedhack::SpeedView;
pub mod structs;
mod tabs;
#[cfg(feature = "debugger")]
mod trace_job;
#[cfg(feature = "debugger")]
pub use trace_job::TraceView;
pub mod unity;
#[cfg(feature = "debugger")]
pub mod unrandom;
mod vars;
pub use vars::VarItem;
mod watch;
mod watch_ct;
mod watch_files;
use crate::process::{Host, ProcInfo};
use crate::scan::{self, Progress, Request, ScanSet};
pub use crate::value::fmt_addr;
use crate::value::{self, ValueType, format_bytes, parse_bytes};
use address_list::AddressList;
pub use catchers::CatchDef;
use catchers::Catchers;
use pointer_tabs::Pointers;
use tabs::{TabItem, TabKind, Tabs};
use watch::Watch;
pub use watch::{MAX_ENTRIES as MAX_WATCH_ENTRIES, WatchItem, WatchPatch};
pub use watch_files::{SavedEntry, SavedWatch};

pub use pointer_tabs::{ByAddress, ByValue, PathItem, PointerStatus, RescanBy, Targets};
pub use scan_files::FileOutcome;
pub use watch_ct::CtExport;

/// Most matches `write_all` will touch.
pub const WRITE_ALL_MAX: u64 = 10_000;

/// How often a missing module name may reload the module list (a DLL loaded later).
const MODULES_REFRESH: Duration = Duration::from_secs(1);

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// The request itself is wrong (a value, a name, a limit).
    BadRequest(String),
    /// The request conflicts with the state (an entry in use, a full list).
    Conflict(String),
    NotFound(String),
    /// A job runs that excludes this.
    Busy(String),
    /// Nothing is attached.
    NotAttached,
    /// The process was released or replaced while the request ran.
    ProcessChanged,
    /// Reading /proc or the data folder failed.
    Failed(String),
}

impl Error {
    /// A short, stable name for the kind, for clients to match on.
    pub fn code(&self) -> &'static str {
        match self {
            Error::BadRequest(_) => "bad_request",
            Error::Conflict(_) => "conflict",
            Error::NotFound(_) => "not_found",
            Error::Busy(_) => "busy",
            Error::NotAttached => "not_attached",
            Error::ProcessChanged => "process_changed",
            Error::Failed(_) => "failed",
        }
    }

    /// The message, whatever the kind.
    pub fn message(self) -> String {
        match self {
            Error::BadRequest(m)
            | Error::Conflict(m)
            | Error::NotFound(m)
            | Error::Busy(m)
            | Error::Failed(m) => m,
            Error::NotAttached => "attach to a process first".into(),
            Error::ProcessChanged => "the process changed meanwhile".into(),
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
    /// This attach's number (`State::same_session`).
    session: u64,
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
    /// Refuses while the user has the game paused (ptrace and a stopped game do not mix):
    /// a state the user can change, so a conflict.
    #[cfg(feature = "debugger")]
    fn require_running(&self) -> Result<()> {
        if self.paused {
            return Err(Error::Conflict(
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

/// What resolving locations needs, taken from the state under the lock and used after it
/// is released, so pointer reads (and finding a game's IL2CPP classes for a named path)
/// never hold up the engine.
struct Resolver {
    mem: Arc<dyn Memory>,
    mods: Arc<Modules>,
    vars: Arc<Vars>,
    /// The attach it was taken in, for writing back under the lock (`same_session`).
    session: u64,
}

impl Resolver {
    /// From the state's parts: the attached process, with its module list reloaded when
    /// one that `locs` start in is missing.
    fn take<'l>(
        target: &mut Option<Target>,
        vars: &vars::SharedVars,
        locs: impl IntoIterator<Item = &'l Location>,
    ) -> Result<Self> {
        let t = target.as_mut().ok_or_else(attach_first)?;
        let mods = t
            .modules(locs.into_iter().filter_map(|l| l.needs_module_in(vars)))
            .clone();
        Ok(Self {
            mem: t.mem.clone(),
            mods,
            vars: vars.share(),
            session: t.session,
        })
    }

    fn resolve(&self, loc: &Location) -> Option<u64> {
        loc.resolve_in(&*self.mem, &self.mods, &self.vars)
    }

    /// The address `loc` leads to now, or why not.
    fn address(&self, loc: &Location) -> Result<u64> {
        self.resolve(loc).ok_or_else(|| {
            Error::BadRequest(format!(
                "{} does not resolve to an address now: a module is missing, or a pointer on the way is null or unreadable",
                loc.base_string()
            ))
        })
    }

    fn ptr_size(&self) -> usize {
        self.mods.ptr_size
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

/// Like `short_name`, for things that need a name (saved scans, structures).
fn required_name(name: &str, what: &str) -> Result<String> {
    let n = short_name(name, what)?;
    if n.is_empty() {
        return Err(Error::BadRequest(format!("a {what} needs a name")));
    }
    Ok(n)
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
    /// How the last scan ended.
    outcome: Outcome,
    /// The last save or load of a results file, until the next scan.
    file: Option<FileOutcome>,
}

/// The session. Core state first, then one field per feature that keeps any; a feature
/// that is off never fills its field.
struct State {
    target: Option<Target>,
    tabs: Tabs<Tab>,
    /// The background job; one runs at a time.
    job: Option<Job>,
    /// The running (or last) job's number.
    job_id: u64,
    /// The address list, with the variables, presets and structures saved with it.
    list: AddressList,
    /// The last preset applied: its outcome so far.
    preset_run: Option<presets::PresetRun>,
    pointers: Pointers,
    /// Find what writes / accesses: the last one's results.
    #[cfg(feature = "debugger")]
    trace: Option<trace_job::TraceState>,
    catchers: Catchers,
    /// Enabled Auto Assembler scripts.
    #[cfg(feature = "debugger")]
    scripts: scripts::Scripts,
    /// The speedhack's hooks.
    #[cfg(feature = "debugger")]
    speedhack: speedhack::Speedhack,
    /// The unrandomizer's hooks and value.
    #[cfg(feature = "debugger")]
    unrandom: unrandom::Unrandom,
    /// dowserd is stopping or restarting (`Engine::shutdown`): nothing new may start.
    closing: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            target: None,
            tabs: Tabs::new(TabKind::Search),
            job: None,
            job_id: 0,
            list: AddressList::default(),
            preset_run: None,
            pointers: Pointers::default(),
            #[cfg(feature = "debugger")]
            trace: None,
            catchers: Catchers::default(),
            #[cfg(feature = "debugger")]
            scripts: scripts::Scripts::default(),
            #[cfg(feature = "debugger")]
            speedhack: speedhack::Speedhack::default(),
            #[cfg(feature = "debugger")]
            unrandom: unrandom::Unrandom::default(),
            closing: false,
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
    /// Signalled with `state` whenever a job ends, for callers that wait for one.
    job_ended: std::sync::Condvar,
    features: Features,
    /// `--data`: where saved lists go; None (or `files` off) refuses saving and loading.
    data: Option<PathBuf>,
    /// Asset engines whose feature is on (`engines`); tests put in their own.
    asset_engines: Mutex<Vec<&'static crate::engines::AssetEngine>>,
    /// Numbers attaches, so work done outside the lock can tell the process is the same.
    sessions: std::sync::atomic::AtomicU64,
    /// The shared knowledge repositories (`--repo`, the first the default), set once at start.
    #[cfg(feature = "repo")]
    repo: std::sync::OnceLock<Vec<crate::knowledge::repo::Remote>>,
}

/// How the daemon runs, fixed at start.
pub struct Config {
    /// Scan threads.
    pub workers: usize,
    /// Memory a first scan leaves free for the game.
    pub reserve: u64,
    pub features: Features,
    /// The data folder; used only with the `files` feature.
    pub data: Option<PathBuf>,
}

impl Config {
    /// Every feature, no data folder: for tests and tools.
    pub fn with_workers(workers: usize) -> Self {
        Self {
            workers,
            reserve: 0,
            features: Features::new(&[], false),
            data: None,
        }
    }
}

fn attach_first() -> Error {
    Error::NotAttached
}

impl State {
    fn target(&self) -> Result<&Target> {
        self.target.as_ref().ok_or_else(attach_first)
    }

    fn target_mut(&mut self) -> Result<&mut Target> {
        self.target.as_mut().ok_or_else(attach_first)
    }

    /// The attached process, if it is still the one of attach `session`: for work done
    /// outside the lock that writes back under it.
    fn same_session(&mut self, session: u64) -> Result<&mut Target> {
        self.target
            .as_mut()
            .filter(|t| t.session == session)
            .ok_or(Error::ProcessChanged)
    }

    /// A resolver for `locs` (the module list reloaded when one they start in is missing).
    fn resolver_for<'l>(
        &mut self,
        locs: impl IntoIterator<Item = &'l Location>,
    ) -> Result<Resolver> {
        let State { target, list, .. } = self;
        Resolver::take(target, &list.vars, locs)
    }

    /// Resolves `loc`, which may start from a variable, in the attached process, under
    /// the lock: its memory, the address and the pointer size. Prefer
    /// `Engine::resolve_expr`, which resolves without holding the lock.
    fn resolve_expr(&mut self, loc: &Location) -> Result<(Arc<dyn Memory>, u64, usize)> {
        let r = self.resolver_for([loc])?;
        let addr = r.address(loc)?;
        Ok((r.mem.clone(), addr, r.ptr_size()))
    }

    /// Refuses while a job runs, and once dowserd is stopping: attaching, jobs and code
    /// injection all start from here.
    fn idle(&self) -> Result<()> {
        self.open()?;
        self.job.map_or(Ok(()), |j| Err(j.busy()))
    }

    /// Refuses once dowserd is stopping.
    fn open(&self) -> Result<()> {
        if self.closing {
            return Err(Error::Conflict("dowser is stopping".into()));
        }
        Ok(())
    }

    /// Refuses while a script is enabled: `what` would replace or drop it.
    fn no_enabled_scripts(&self, what: &str) -> Result<()> {
        #[cfg(feature = "debugger")]
        if let Some(name) = self.scripts.first_enabled() {
            return Err(Error::Conflict(format!(
                "the script {name:?} is enabled; disable it before {what}"
            )));
        }
        let _ = what;
        Ok(())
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
        self.tabs.idle_mut(id, self.job)
    }

    /// A fresh state for another process (or none): one empty tab, no watch list, no
    /// variables. The old process is let go first. Only the pointer tabs are kept.
    fn released(&mut self, target: Option<Target>) -> Self {
        if let Some(old) = self.target.as_mut() {
            // Never left stopped; then its code is put back.
            old.unpause();
            #[cfg(feature = "debugger")]
            {
                let mem = old.mem.clone();
                self.release_patches(&*mem);
            }
        }
        Self {
            target,
            list: self.list.cleared(),
            pointers: std::mem::take(&mut self.pointers),
            // The unrandomizer's value (its hooks went with the old process).
            #[cfg(feature = "debugger")]
            unrandom: std::mem::take(&mut self.unrandom),
            closing: self.closing,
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
    /// Empties the tab as a new one, keeping its id and name.
    fn fresh(&mut self) {
        *self = Self {
            id: self.id,
            name: std::mem::take(&mut self.name),
            ..Self::default()
        };
    }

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

#[derive(Serialize, utoipa::ToSchema)]
pub struct ProcessStatus {
    pub pid: i32,
    pub name: String,
    pub alive: bool,
}

/// A search tab, as status lists it.
#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TabStatus {
    pub id: u32,
    /// The user's label; empty shows the default.
    pub name: String,
    #[serde(rename = "type")]
    pub ty: Option<ValueType>,
    pub count: u64,
    pub aligned: bool,
    pub scans: u32,
    pub can_undo: bool,
    pub can_compare_first: bool,
    /// Names of the saved scans.
    pub saved: Vec<String>,
    /// How the last scan ended.
    #[serde(flatten)]
    pub outcome: Outcome,
    /// The last save or load of a results file, until the next scan.
    pub file: Option<FileOutcome>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct Status {
    pub process: Option<ProcessStatus>,
    /// The attached process is stopped (Pause).
    pub paused: bool,
    /// The running job; one runs at a time.
    pub job: Option<JobStatus>,
    /// Every search tab.
    pub tabs: Vec<TabStatus>,
    /// Every pointer tab; absent without the `pointers` feature.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pointers: Option<Vec<PointerStatus>>,
    /// The speedhack's speed, while its hooks are in; only with the `speedhack` feature.
    #[cfg(feature = "debugger")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speedhack: Option<speedhack::SpeedStatus>,
    /// The enabled features, in a fixed order.
    pub features: Vec<String>,
}

impl Tab {
    fn status(&self) -> TabStatus {
        let s = self.summary;
        TabStatus {
            id: self.id,
            name: self.name.clone(),
            ty: s.map(|s| s.ty),
            count: s.map_or(0, |s| s.count),
            aligned: s.is_none_or(|s| s.aligned),
            scans: s.map_or(0, |s| s.scans),
            can_undo: self.undo.is_some(),
            can_compare_first: self.first.is_some(),
            saved: self.saved.iter().map(|(n, _)| n.clone()).collect(),
            outcome: self.outcome.clone(),
            file: self.file.clone(),
        }
    }
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct ModuleItem {
    pub name: String,
    pub path: String,
    pub start: String,
    pub end: String,
}

#[derive(Serialize, utoipa::ToSchema)]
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

/// A page of a list: `items` from place `offset` of `total`. Every paged route answers so.
#[derive(Serialize, utoipa::ToSchema)]
pub struct Page<T> {
    pub total: u64,
    pub offset: u64,
    pub items: Vec<T>,
}

impl<T> Page<T> {
    pub fn empty(offset: u64) -> Self {
        Self {
            total: 0,
            offset,
            items: Vec::new(),
        }
    }
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct WriteAll {
    pub written: u64,
    pub failed: u64,
}

fn read_value(mem: &dyn Memory, addr: u64, ty: ValueType, size: usize) -> Option<String> {
    let mut b = vec![0u8; size];
    (mem.read_at(addr, &mut b) == size).then(|| format_bytes(ty, &b))
}

impl Engine {
    pub fn new(host: Arc<dyn Host>, config: Config) -> Arc<Self> {
        Self::with_meminfo(host, config, mem_available)
    }

    pub fn with_meminfo(
        host: Arc<dyn Host>,
        config: Config,
        mem_available: fn() -> Option<u64>,
    ) -> Arc<Self> {
        let Config {
            workers,
            reserve,
            features,
            data,
        } = config;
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
            job_ended: std::sync::Condvar::new(),
            features,
            data: data.filter(|_| features.has(Feature::Files)),
            asset_engines: Mutex::new(crate::engines::enabled(features)),
            sessions: Default::default(),
            #[cfg(feature = "repo")]
            repo: Default::default(),
        })
    }

    /// The features this daemon serves.
    pub fn features(&self) -> Features {
        self.features
    }

    /// Replaces the asset engines tried on an IL2CPP game (tests' fake engines).
    #[cfg(test)]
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

    /// Resolves `loc`, which may start from a variable or be a named path, in the
    /// attached process; the lock is held only to take the resolver.
    fn resolve_expr(&self, loc: &Location) -> Result<(Resolver, u64)> {
        let r = self.lock().resolver_for([loc])?;
        let addr = r.address(loc)?;
        Ok((r, addr))
    }

    /// An address as a request gives it: `0x...`, `module+offset`, `$var+0x10` or a named
    /// path, resolved now.
    fn address(&self, expr: &str) -> Result<(Resolver, u64)> {
        let loc = Location::parse(expr, &[]).map_err(Error::BadRequest)?;
        self.resolve_expr(&loc)
    }

    /// Mapped files of the attached process, with the address range each spans.
    pub fn modules(&self) -> Result<Vec<ModuleItem>> {
        let (mem, name, session) = {
            let st = self.lock();
            let t = st.target()?;
            (t.mem.clone(), t.name.clone(), t.session)
        };
        let mods = Modules::load(&*mem, &name)
            .map_err(|e| Error::Failed(format!("reading the memory map: {e}")))?;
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
        if let Ok(t) = self.lock().same_session(session) {
            t.cache_modules(mods);
        }
        Ok(items)
    }

    pub fn processes(&self) -> Result<Vec<ProcInfo>> {
        self.host
            .processes()
            .map_err(|e| Error::Failed(format!("listing processes: {e}")))
    }

    pub fn attach(&self, pid: i32) -> Result<(i32, String)> {
        let mut st = self.lock();
        st.idle()?;
        let mem = self.host.open(pid).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::NotFound(format!("no process {pid}")),
            std::io::ErrorKind::InvalidInput => Error::BadRequest(e.to_string()),
            _ => Error::Failed(format!("attaching to {pid}: {e}")),
        })?;
        let name = self
            .host
            .processes()
            .ok()
            .and_then(|ps| ps.into_iter().find(|p| p.pid == pid))
            .map_or_else(|| pid.to_string(), |p| p.name);
        let quantum = self
            .asset_engines
            .lock()
            .unwrap()
            .iter()
            .any(|e| e.feature == Feature::Quantum);
        let cell_mem = mem.clone();
        *st = st.released(Some(Target {
            pid,
            name: name.clone(),
            session: self.sessions.fetch_add(1, Relaxed) + 1,
            mem,
            paused: false,
            modules: None,
            unity: self
                .features
                .has(Feature::Unity)
                .then(|| Arc::new(unity::UnityCell::new(pid, cell_mem, quantum))),
        }));
        Ok((pid, name))
    }

    /// The process, the running job, every tab; with the fields of the enabled features.
    pub fn status(&self) -> Status {
        let features = self.features;
        let st = self.lock();
        Status {
            process: st.target.as_ref().map(|t| ProcessStatus {
                pid: t.pid,
                name: t.name.clone(),
                alive: t.mem.alive(),
            }),
            paused: st.target.as_ref().is_some_and(|t| t.paused),
            job: st.job_status(self.progress.fraction()),
            tabs: st.tabs.iter().map(Tab::status).collect(),
            pointers: features
                .has(Feature::Pointers)
                .then(|| st.pointers.status()),
            #[cfg(feature = "debugger")]
            speedhack: features
                .has(Feature::Speedhack)
                .then(|| st.speedhack.status())
                .flatten(),
            features: features.names(),
        }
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
        if on {
            st.open()?;
        }
        let t = st.target_mut()?;
        if on {
            t.mem
                .pause()
                .map_err(|e| Error::Failed(format!("pausing {}: {e}", t.name)))?;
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
            .map_err(|e| Error::Failed(format!("killing {}: {e}", t.name)))
    }

    /// Starts a scan in tab `tab`, in the background; returns the job's id.
    pub fn start_scan(self: &Arc<Self>, tab: Option<u32>, mut req: Request) -> Result<u64> {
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
        t.outcome = Outcome::default();
        t.file = None;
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
            Job::Scan {
                tab: job.tab,
                file: None,
            },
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
                .map_err(|e| Error::Failed(format!("reading the memory map: {e}")))?;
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
        let ctx = self.ctx(&*mem, budget);
        let paused = if req.pause {
            Some(Paused::new(&*mem))
        } else {
            None
        };
        let mut undo = None;
        let mut kept_first = first.clone();
        let (results, err, stop_message) = match prev {
            None => match scan::first_scan_set(&ctx, &req) {
                Ok(r) => {
                    kept_first = self.fits(r.cost()).then(|| Arc::new(r.clone()));
                    (Some(r), None, "stopped")
                }
                Err(e) => (None, Some(e), "stopped"),
            },
            Some(mut r) => {
                if keep_undo {
                    undo = Some(r.clone());
                }
                let err = scan::rescan_set(&ctx, &req, &mut r, base.as_deref()).err();
                (
                    Some(r),
                    err,
                    "stopped before the end; run the same search again to finish it",
                )
            }
        };
        let mut outcome = Outcome::ended(started, err, Some(stop_message));
        match paused {
            Some(Err(e)) => {
                outcome.error.get_or_insert_with(|| {
                    format!("could not pause the game ({e}); it kept running during the scan")
                });
            }
            // Resumes the game before the results are published, unless the user paused
            // it meanwhile.
            p => {
                if self.lock().target.as_ref().is_some_and(|t| t.paused) {
                    std::mem::forget(p);
                } else {
                    drop(p);
                }
            }
        }
        let mut st = guard.finish();
        // The tab cannot be closed, nor the process changed, while its scan runs.
        let Ok(t) = st.idle_tab(Some(tab)) else {
            return;
        };
        t.summary = results.as_ref().map(summarize);
        t.results = results;
        t.undo = undo;
        t.first = kept_first;
        t.outcome = outcome;
    }

    /// Drops tab `tab`'s results, history and saved scans; its label stays.
    pub fn reset(&self, tab: Option<u32>) -> Result<()> {
        let mut st = self.lock();
        st.idle_tab(tab)?.fresh();
        Ok(())
    }

    /// Keeps a named copy of the current results to compare later scans with.
    pub fn save_scan(&self, tab: Option<u32>, name: &str) -> Result<()> {
        let name = required_name(name, "saved scan")?;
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
        t.saved.retain(|(n, _)| *n != name);
        t.saved.push((name, copy));
        Ok(())
    }

    /// Allowed while the tab's scan runs: a scan comparing with it holds its own reference.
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
        t.outcome = Outcome::default();
        t.file = None;
        Ok(())
    }

    /// From now on refuses attaching, pausing, jobs and code injection (`409 conflict`,
    /// "dowser is stopping"), ahead of `shutdown`.
    pub fn close(&self) {
        self.lock().closing = true;
    }

    /// Releases the process: closes its memory, drops results and the watch list.
    /// Lets the process go before dowserd exits: stops the running job, resumes a paused
    /// game and puts back the code catchers patched (a hook left behind keeps running
    /// stubs in the game, and a later install would hook the hook).
    pub fn shutdown(&self) {
        // First, so no job, attach, pause or hook starts from here on.
        self.close();
        self.stop(None);
        // Longer than find what writes may take to let go of the game's threads (2 s), so
        // the catchers' removal below can attach; well inside main's 3.5 s limit, which
        // leaves the removal the rest.
        let until = std::time::Instant::now() + std::time::Duration::from_millis(2500);
        while self.lock().job.is_some() && std::time::Instant::now() < until {
            self.progress.cancel();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let mut st = self.lock();
        if let Some(j) = st.job {
            eprintln!("dowserd: the {} job did not end in time", j.name());
        }
        *st = st.released(None);
    }

    pub fn detach(&self) -> Result<()> {
        let mut st = self.lock();
        st.idle()?;
        *st = st.released(None);
        Ok(())
    }

    pub fn results(&self, tab: Option<u32>, offset: u64, limit: usize) -> Result<Page<Item>> {
        let (mem, mods, total, page) = {
            let mut st = self.lock();
            st.target()?;
            let t = st.idle_tab(tab)?;
            let Some(r) = &t.results else {
                return Ok(Page::empty(offset));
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
        Ok(Page {
            total,
            offset,
            items,
        })
    }

    /// Writes `value` at `address`: `0x...`, `module+offset`, `$var` or a named path.
    pub fn write(&self, address: &str, ty: ValueType, value: &str) -> Result<()> {
        let bytes = parse_bytes(ty, value).map_err(Error::BadRequest)?;
        let (r, addr) = self.address(address)?;
        // Under the lock, so a write racing a detach never reaches the released game.
        let mut st = self.lock();
        st.same_session(r.session)?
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
