//! Pointer scan tabs: each holds one pointer scan's paths, rescanned in place (saved
//! lists: `pointer_files`).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use super::job::{Job, JobGuard};
use super::tabs::{TabItem, Tabs};

use super::{Engine, Error, Result, State, fmt_addr, parse_addr, read_value};
use crate::location::Location;
use crate::memory::Memory;
use crate::modules::Modules;
use crate::pointers::{self, Phase};
use crate::scan::{Ctx, ScanError};
use crate::value::{ValueType, parse_bytes};

/// Longest stability check, in seconds.
pub const MAX_CHECK_SECS: u64 = 300;

/// The `pointers` feature's state. Attach and detach keep it: paths name modules, not
/// addresses, so they apply to the game's next run too (Cheat Engine's pointer rescan
/// after a restart).
pub(super) struct Pointers {
    pub(super) tabs: Tabs<PointerTab>,
}

impl Default for Pointers {
    fn default() -> Self {
        Self {
            tabs: Tabs::new("pointer"),
        }
    }
}

impl Pointers {
    pub(super) fn status(&self, job: Option<Job>) -> PointersStatus {
        PointersStatus {
            pointer_tab: job.and_then(Job::pointer_tab),
            pointers: self.tabs.iter().map(PointerTab::status).collect(),
        }
    }
}

/// Status fields of the `pointers` feature.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PointersStatus {
    /// The pointer tab the pointer job runs in.
    pub pointer_tab: Option<u32>,
    /// Every pointer tab.
    pub pointers: Vec<PointerStatus>,
}

/// One pointer tab: the last scan's (or loaded list's) paths.
pub(super) struct PointerTab {
    id: u32,
    /// The user's label; empty shows the default.
    name: String,
    pub(super) scan: Option<PointerScan>,
}

pub(super) struct PointerScan {
    /// Where the paths led at the scan or the last rescan by address.
    pub(super) address: Option<u64>,
    /// Rescans since the scan or the load.
    pub(super) rescans: u32,
    /// Shared, so the paths can be resolved without holding the engine lock.
    pub(super) paths: Arc<Vec<Location>>,
    truncated: bool,
    stopped: bool,
    entries: u64,
    error: Option<String>,
    duration_ms: u64,
    /// The saved list these paths were loaded from or last saved to.
    pub(super) file: Option<String>,
}

impl PointerScan {
    pub(super) fn new(address: Option<u64>) -> Self {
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

/// What a pointer rescan keeps: the paths that lead to an address (checked again every
/// second for `seconds` when given), or to a value.
#[derive(Deserialize)]
#[serde(
    untagged,
    expecting = "give either the address the paths should lead to (and seconds to keep checking), or a numeric type and value"
)]
pub enum RescanBy {
    Address(ByAddress),
    Value(ByValue),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ByAddress {
    pub address: String,
    pub seconds: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ByValue {
    #[serde(rename = "type")]
    pub ty: ValueType,
    pub value: String,
}

/// What a pointer scan's thread needs.
struct ScanJob {
    tab: u32,
    mem: Arc<dyn Memory>,
    mods: Arc<Modules>,
    target: u64,
    o: pointers::Options,
}

/// What a pointer rescan's thread needs.
struct RescanJob {
    tab: u32,
    mem: Arc<dyn Memory>,
    mods: Arc<Modules>,
    paths: Arc<Vec<Location>>,
    want: pointers::Want,
    /// Keep checking for this long (a stability check).
    run: Option<Duration>,
    /// Where the paths lead after a rescan by address.
    new_address: Option<u64>,
}

impl TabItem for PointerTab {
    fn new(id: u32) -> Self {
        Self {
            id,
            name: String::new(),
            scan: None,
        }
    }

    fn id(&self) -> u32 {
        self.id
    }

    fn name_mut(&mut self) -> &mut String {
        &mut self.name
    }
}

impl PointerTab {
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

impl State {
    /// Pointer tab `id` (the first when None), unless its pointer job is running.
    pub(super) fn idle_ptab(&mut self, id: Option<u32>) -> Result<&mut PointerTab> {
        let job = self.job;
        let pt = self.pointers.tabs.get_mut(id)?;
        match job {
            Some(j) if j.pointer_tab() == Some(pt.id) => Err(j.busy()),
            _ => Ok(pt),
        }
    }

    /// The attached target and pointer tab `id`, both mutable.
    fn target_and_ptab(
        &mut self,
        id: Option<u32>,
    ) -> Result<(&mut super::Target, &mut PointerTab)> {
        self.idle_ptab(id)?;
        let State {
            target, pointers, ..
        } = self;
        let pt = pointers.tabs.get_mut(id)?;
        Ok((target.as_mut().ok_or_else(super::attach_first)?, pt))
    }
}

impl Engine {
    pub fn add_pointer_tab(&self) -> Result<u32> {
        self.lock().pointers.tabs.add()
    }

    /// Labels a pointer tab; renaming is allowed while its job runs.
    pub fn rename_pointer_tab(&self, id: u32, name: &str) -> Result<()> {
        self.lock().pointers.tabs.rename(id, name)
    }

    /// Closes a pointer tab and frees its paths; the last tab stays.
    pub fn delete_pointer_tab(&self, id: u32) -> Result<()> {
        let mut st = self.lock();
        st.idle_ptab(Some(id))?;
        st.pointers.tabs.remove(id)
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
        let tab = pt.id;
        let job = ScanJob {
            tab,
            mem,
            mods,
            target,
            o,
        };
        self.spawn_job(
            st,
            Job::Pointers {
                tab,
                phase: Phase::Map,
            },
            job,
            Self::run_pointers,
            |_, _| {},
        )
    }

    fn run_pointers(&self, job: ScanJob, guard: JobGuard<'_>) {
        let ScanJob {
            tab,
            mem,
            mods,
            target,
            o,
        } = job;
        let budget = self.free_budget();
        let started = Instant::now();
        let ctx = Ctx {
            mem: &*mem,
            pool: &self.pool,
            progress: &self.progress,
            budget,
        };
        let phase = |p| {
            if let Some(Job::Pointers { phase, .. }) = &mut self.lock().job {
                *phase = p;
            }
        };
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
        let mut st = guard.finish();
        // The tab cannot be closed while its job runs.
        if let Ok(pt) = st.pointers.tabs.get_mut(Some(tab)) {
            pt.scan = Some(ps);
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
        let (mem, mods, paths) = {
            let mut st = self.lock();
            let (t, pt) = st.target_and_ptab(tab)?;
            let Some(p) = &pt.scan else {
                return Ok(PathPage {
                    total: 0,
                    items: Vec::new(),
                });
            };
            let paths = p.paths.clone();
            let page = paths.iter().skip(offset as usize).take(limit);
            let mods = t.modules(page.filter_map(|l| l.needs_module())).clone();
            (t.mem.clone(), mods, paths)
        };
        // Resolved without the lock: each path reads a pointer per offset.
        let items = paths
            .iter()
            .skip(offset as usize)
            .take(limit)
            .map(|l| {
                let addr = l.resolve(&*mem, &mods);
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
            total: paths.len() as u64,
            items,
        })
    }

    /// Keeps tab `tab`'s paths that lead to `address`, or to `value` read as `ty`, in the
    /// attached process: run after the game restarts. With `seconds`, keeps checking the
    /// address about once a second for that long and drops every path that misses once.
    /// In the background; poll status.
    pub fn start_pointer_rescan(self: &Arc<Self>, tab: Option<u32>, by: RescanBy) -> Result<()> {
        let (want, new_address, run) = match by {
            RescanBy::Address(ByAddress { address, seconds }) => {
                let a = parse_addr(&address)?;
                let run = match seconds {
                    None => None,
                    Some(s @ 1..=MAX_CHECK_SECS) => Some(Duration::from_secs(s)),
                    Some(_) => {
                        return Err(Error::BadRequest(format!(
                            "keep checking for 1 to {MAX_CHECK_SECS} seconds"
                        )));
                    }
                };
                (pointers::Want::Address(a), Some(a), run)
            }
            RescanBy::Value(ByValue { ty, value }) => {
                if ty.variable() {
                    return Err(Error::BadRequest(
                        "rescan by value needs a numeric type".into(),
                    ));
                }
                let b = parse_bytes(ty, &value).map_err(Error::BadRequest)?;
                (pointers::Want::Value(b.len(), b), None, None)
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
        let job = RescanJob {
            tab: pt.id,
            mem,
            mods,
            // Shared, not taken: status keeps counting the paths while the rescan runs.
            paths: p.paths.clone(),
            want,
            run,
            new_address,
        };
        self.spawn_job(
            st,
            Job::Pointers {
                tab: job.tab,
                phase: Phase::Rescan,
            },
            job,
            Self::run_pointer_rescan,
            |_, _| {},
        )
    }

    fn run_pointer_rescan(&self, job: RescanJob, guard: JobGuard<'_>) {
        let RescanJob {
            tab,
            mem,
            mods,
            paths,
            want,
            run,
            new_address,
        } = job;
        let started = Instant::now();
        let ctx = Ctx {
            mem: &*mem,
            pool: &self.pool,
            progress: &self.progress,
            budget: u64::MAX,
        };
        let (keep, stopped) = match (run, &want) {
            (Some(run), pointers::Want::Address(a)) => {
                let keep = pointers::check_stable(&ctx, &mods, &paths, *a, run);
                (Some(keep), self.progress.cancelled())
            }
            _ => (pointers::rescan(&ctx, &mods, &paths, &want), false),
        };
        let mut st = guard.finish();
        let Ok(pt) = st.pointers.tabs.get_mut(Some(tab)) else {
            return;
        };
        let p = pt.scan.as_mut().expect("kept while the rescan runs");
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
}
