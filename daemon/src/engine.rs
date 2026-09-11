//! Session state behind the HTTP API: attached process, scan lifecycle, writes, watch list.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::memory::{Memory, Paused};
use crate::process::{Host, ProcInfo};
use crate::scan::{self, Ctx, Progress, Request, ScanError, ScanSet};
use crate::value::{MAX_PATTERN, ValueType, format_bytes, parse_bytes};

/// Most matches `write_all` will touch.
pub const WRITE_ALL_MAX: u64 = 10_000;
const FREEZE_EVERY: Duration = Duration::from_millis(100);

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

pub fn parse_addr(s: &str) -> Result<u64> {
    let t = s.trim();
    t.strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .and_then(|h| u64::from_str_radix(h, 16).ok())
        .ok_or_else(|| Error::BadRequest(format!("{t:?} is not a hex address like 0x7f12ab")))
}

pub fn fmt_addr(a: u64) -> String {
    format!("0x{a:x}")
}

struct Target {
    pid: i32,
    name: String,
    mem: Arc<dyn Memory>,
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
    address: u64,
    ty: ValueType,
    /// Bytes shown and frozen: the type's size, or a byte array's or string's length.
    size: usize,
    label: String,
    /// Bytes the freezer writes every tick.
    frozen: Option<Vec<u8>>,
}

#[derive(Default)]
struct State {
    target: Option<Target>,
    results: Option<ScanSet>,
    summary: Option<Summary>,
    /// Results from before the last next scan, when the copy fitted in free memory.
    undo: Option<ScanSet>,
    /// The first scan's results, for "compare to first scan", when they fitted.
    first: Option<Arc<ScanSet>>,
    /// Named copies of earlier results to compare with (Cheat Engine's saved scans).
    saved: Vec<(String, Arc<ScanSet>)>,
    scanning: bool,
    error: Option<String>,
    duration_ms: u64,
    watch: Vec<Watch>,
    next_id: u64,
}

pub struct Engine {
    host: Arc<dyn Host>,
    pool: rayon::ThreadPool,
    progress: Progress,
    /// Memory left to the game when sizing a first scan's budget.
    reserve: u64,
    mem_available: fn() -> Option<u64>,
    state: Mutex<State>,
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
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub process: Option<ProcessStatus>,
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
    pub address: String,
    #[serde(rename = "type")]
    pub ty: ValueType,
    /// Bytes shown and frozen.
    pub length: usize,
    pub label: String,
    pub frozen: bool,
    pub value: Option<String>,
}

#[derive(Deserialize, Default)]
pub struct WatchPatch {
    pub value: Option<String>,
    pub frozen: Option<bool>,
    pub label: Option<String>,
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
        })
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
        let mem = Self::target_mem(&self.lock())?;
        let regions = mem
            .regions()
            .map_err(|e| Error::BadRequest(format!("reading the memory map: {e}")))?;
        Ok(crate::maps::modules(&regions)
            .into_iter()
            .map(|mut m| {
                if crate::maps::is_pe(&m.path) {
                    let mut header = [0u8; 4096];
                    let n = mem.read_at(m.start, &mut header);
                    if let Some(size) = crate::maps::pe_image_size(&header[..n]) {
                        m.end = m.end.max(m.start + size);
                    }
                }
                m
            })
            .map(|m| ModuleItem {
                name: m.name,
                path: m.path,
                start: fmt_addr(m.start),
                end: fmt_addr(m.end),
            })
            .collect())
    }

    pub fn processes(&self) -> Result<Vec<ProcInfo>> {
        self.host
            .processes()
            .map_err(|e| Error::BadRequest(format!("listing processes: {e}")))
    }

    pub fn attach(&self, pid: i32) -> Result<(i32, String)> {
        let mut st = self.lock();
        if st.scanning {
            return Err(busy());
        }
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
        *st = State {
            target: Some(Target {
                pid,
                name: name.clone(),
                mem,
            }),
            next_id: st.next_id,
            ..State::default()
        };
        Ok((pid, name))
    }

    pub fn status(&self) -> Status {
        let st = self.lock();
        let s = st.summary;
        Status {
            process: st.target.as_ref().map(|t| ProcessStatus {
                pid: t.pid,
                name: t.name.clone(),
                alive: t.mem.alive(),
            }),
            scanning: st.scanning,
            progress: if st.scanning {
                self.progress.fraction()
            } else {
                0.0
            },
            count: s.map_or(0, |s| s.count),
            ty: s.map(|s| s.ty),
            aligned: s.is_none_or(|s| s.aligned),
            scans: s.map_or(0, |s| s.scans),
            can_undo: st.undo.is_some(),
            can_compare_first: st.first.is_some(),
            saved: st.saved.iter().map(|(n, _)| n.clone()).collect(),
            error: st.error.clone(),
            duration_ms: st.duration_ms,
        }
    }

    pub fn start_scan(self: &Arc<Self>, req: Request) -> Result<()> {
        let mut st = self.lock();
        let mem = Self::target_mem(&st)?;
        if st.scanning {
            return Err(busy());
        }
        scan::check(&req, st.results.as_ref()).map_err(Error::BadRequest)?;
        let base = if st.results.is_some() && req.op.relative() {
            let name = req.compare_to.as_deref().filter(|n| !n.is_empty());
            match (req.compare_first, name) {
                (true, Some(_)) => {
                    return Err(Error::BadRequest(
                        "compare to the first scan or to a saved scan, not both".into(),
                    ));
                }
                (true, None) => match &st.first {
                    Some(f) => Some(f.clone()),
                    None => {
                        return Err(Error::BadRequest(
                            "the first scan's values were not kept (not enough free memory)".into(),
                        ));
                    }
                },
                (false, Some(n)) => match st.saved.iter().find(|(s, _)| s == n) {
                    Some((_, s)) => Some(s.clone()),
                    None => {
                        return Err(Error::BadRequest(format!("no saved scan named {n:?}")));
                    }
                },
                (false, None) => None,
            }
        } else {
            None
        };

        let prev = st.results.take();
        // Free the old copy before measuring memory for the new one.
        st.undo = None;
        let keep_undo = prev.as_ref().is_some_and(|r| self.fits(r.cost()));
        if prev.is_none() {
            st.first = None;
        }
        let first = st.first.clone();
        let mut budget = u64::MAX;
        if prev.is_none() {
            if let Some(avail) = (self.mem_available)() {
                budget = avail.saturating_sub(self.reserve);
            }
            if req.op == scan::Op::Any {
                let regions = mem
                    .regions()
                    .map_err(|e| Error::BadRequest(format!("reading the memory map: {e}")))?;
                let need = scan::snapshot_cost(&regions, &req);
                if need > budget {
                    return Err(Error::BadRequest(format!(
                        "not enough free memory for an unknown-value scan: it needs {} MB, {} MB are free after leaving {} MB to the game",
                        need >> 20,
                        budget >> 20,
                        self.reserve >> 20
                    )));
                }
            }
        }
        st.scanning = true;
        st.error = None;
        self.progress.start(0);
        drop(st);

        let me = self.clone();
        std::thread::Builder::new()
            .name("scan".into())
            .spawn(move || me.run_scan(mem, req, prev, budget, keep_undo, first, base))
            .map_err(|e| Error::BadRequest(format!("starting the scan: {e}")))?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn run_scan(
        &self,
        mem: Arc<dyn Memory>,
        req: Request,
        prev: Option<ScanSet>,
        budget: u64,
        keep_undo: bool,
        first: Option<Arc<ScanSet>>,
        base: Option<Arc<ScanSet>>,
    ) {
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
            // Resumes the game before the results are published.
            p => {
                drop(p);
                error
            }
        };
        let mut st = self.lock();
        st.summary = results.as_ref().map(summarize);
        st.results = results;
        st.undo = undo;
        st.first = kept_first;
        st.error = error;
        st.duration_ms = started.elapsed().as_millis() as u64;
        st.scanning = false;
    }

    pub fn stop(&self) {
        self.progress
            .cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn reset(&self) -> Result<()> {
        let mut st = self.lock();
        if st.scanning {
            return Err(busy());
        }
        st.results = None;
        st.summary = None;
        st.undo = None;
        st.first = None;
        st.saved.clear();
        st.error = None;
        Ok(())
    }

    /// Keeps a named copy of the current results to compare later scans with.
    pub fn save_scan(&self, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 40 {
            return Err(Error::BadRequest(
                "give the saved scan a name of 1 to 40 characters".into(),
            ));
        }
        let mut st = self.lock();
        if st.scanning {
            return Err(busy());
        }
        let r = st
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
        st.saved.retain(|(n, _)| n != name);
        st.saved.push((name.to_string(), copy));
        Ok(())
    }

    pub fn delete_saved(&self, name: &str) -> Result<()> {
        let mut st = self.lock();
        let before = st.saved.len();
        st.saved.retain(|(n, _)| n != name);
        if st.saved.len() == before {
            return Err(Error::NotFound(format!("no saved scan named {name:?}")));
        }
        Ok(())
    }

    /// Restores the results from before the last next scan.
    pub fn undo(&self) -> Result<()> {
        let mut st = self.lock();
        if st.scanning {
            return Err(busy());
        }
        let prev = st.undo.take().ok_or_else(|| {
            Error::BadRequest("nothing to undo: no next scan was kept since the last change".into())
        })?;
        st.summary = Some(summarize(&prev));
        st.results = Some(prev);
        st.error = None;
        Ok(())
    }

    /// Releases the process: closes its memory, drops results and the watch list.
    pub fn detach(&self) -> Result<()> {
        let mut st = self.lock();
        if st.scanning {
            return Err(busy());
        }
        *st = State {
            next_id: st.next_id,
            ..State::default()
        };
        Ok(())
    }

    pub fn results(&self, offset: u64, limit: usize) -> Result<Page> {
        let st = self.lock();
        if st.scanning {
            return Err(busy());
        }
        let Some(r) = &st.results else {
            return Ok(Page {
                total: 0,
                items: Vec::new(),
            });
        };
        let mem = Self::target_mem(&st)?;
        let items = r
            .page(offset, limit)
            .into_iter()
            .map(|(ty, size, addr, prev)| Item {
                address: fmt_addr(addr),
                ty,
                value: read_value(&*mem, addr, ty, size),
                previous: format_bytes(ty, &prev),
            })
            .collect();
        Ok(Page {
            total: r.count(),
            items,
        })
    }

    pub fn write(&self, address: &str, ty: ValueType, value: &str) -> Result<()> {
        let addr = parse_addr(address)?;
        let bytes = parse_bytes(ty, value).map_err(Error::BadRequest)?;
        let mem = Self::target_mem(&self.lock())?;
        mem.write_at(addr, &bytes)
            .map_err(|e| Error::BadRequest(format!("writing {}: {e}", fmt_addr(addr))))
    }

    pub fn write_all(&self, value: &str) -> Result<WriteAll> {
        let st = self.lock();
        if st.scanning {
            return Err(busy());
        }
        let r = st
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
        let mem = Self::target_mem(&st)?;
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

    pub fn watch_list(&self) -> Vec<WatchItem> {
        let st = self.lock();
        let Some(t) = &st.target else {
            return Vec::new();
        };
        st.watch
            .iter()
            .map(|w| WatchItem {
                id: w.id,
                address: fmt_addr(w.address),
                ty: w.ty,
                length: w.size,
                label: w.label.clone(),
                frozen: w.frozen.is_some(),
                value: read_value(&*t.mem, w.address, w.ty, w.size),
            })
            .collect()
    }

    /// `size`: needed for byte arrays and strings unless the current results have their type.
    pub fn watch_add(
        &self,
        address: &str,
        ty: ValueType,
        size: Option<usize>,
        label: String,
    ) -> Result<u64> {
        let address = parse_addr(address)?;
        let mut st = self.lock();
        Self::target_mem(&st)?;
        let size = match (ty.variable(), size) {
            (false, _) => ty.size(),
            (true, Some(n)) if (1..=MAX_PATTERN).contains(&n) => n,
            (true, Some(_)) => {
                return Err(Error::BadRequest(format!(
                    "the length must be 1 to {MAX_PATTERN} bytes"
                )));
            }
            (true, None) => st
                .results
                .as_ref()
                .and_then(|r| r.size_of(ty))
                .ok_or_else(|| Error::BadRequest("give the length in bytes".into()))?,
        };
        st.next_id += 1;
        let id = st.next_id;
        st.watch.push(Watch {
            id,
            address,
            ty,
            size,
            label,
            frozen: None,
        });
        Ok(id)
    }

    pub fn watch_patch(&self, id: u64, patch: WatchPatch) -> Result<()> {
        let mut st = self.lock();
        let mem = Self::target_mem(&st)?;
        let w = st
            .watch
            .iter_mut()
            .find(|w| w.id == id)
            .ok_or_else(|| Error::NotFound(format!("no watch entry {id}")))?;
        let value = patch
            .value
            .as_deref()
            .map(|v| parse_bytes(w.ty, v).map_err(Error::BadRequest))
            .transpose()?;
        if let Some(bytes) = &value {
            mem.write_at(w.address, bytes)
                .map_err(|e| Error::BadRequest(format!("writing {}: {e}", fmt_addr(w.address))))?;
        }
        if let Some(label) = patch.label {
            w.label = label;
        }
        let freeze = patch.frozen.unwrap_or(w.frozen.is_some());
        w.frozen = match (freeze, value) {
            (false, _) => None,
            (true, Some(bytes)) => Some(bytes),
            (true, None) if w.frozen.is_some() => w.frozen.take(),
            // Freezing without a value keeps the current one.
            (true, None) => {
                let mut b = vec![0u8; w.size];
                if mem.read_at(w.address, &mut b) != b.len() {
                    return Err(Error::BadRequest(format!(
                        "cannot read {} to freeze it",
                        fmt_addr(w.address)
                    )));
                }
                Some(b)
            }
        };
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
            let st = self.lock();
            let Some(t) = &st.target else { return };
            let writes: Vec<(u64, Vec<u8>)> = st
                .watch
                .iter()
                .filter_map(|w| w.frozen.clone().map(|b| (w.address, b)))
                .collect();
            (t.mem.clone(), writes)
        };
        for (addr, bytes) in writes {
            let _ = mem.write_at(addr, &bytes);
        }
    }
}
