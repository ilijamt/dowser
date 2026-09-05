//! Session state behind the HTTP API: attached process, scan lifecycle, writes, watch list.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::memory::Memory;
use crate::process::{Host, ProcInfo};
use crate::scan::{self, Ctx, Progress, Request, Results, ScanError};
use crate::value::{ValueType, format_bytes, parse_bytes};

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
    label: String,
    /// Bytes the freezer writes every tick.
    frozen: Option<Vec<u8>>,
}

#[derive(Default)]
struct State {
    target: Option<Target>,
    results: Option<Results>,
    summary: Option<Summary>,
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
    pub error: Option<String>,
    pub duration_ms: u64,
}

#[derive(Serialize)]
pub struct Item {
    pub address: String,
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

fn read_value(mem: &dyn Memory, addr: u64, ty: ValueType) -> Option<String> {
    let mut buf = [0u8; 8];
    let b = &mut buf[..ty.size()];
    (mem.read_at(addr, b) == b.len()).then(|| format_bytes(ty, b))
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

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn target_mem(st: &State) -> Result<Arc<dyn Memory>> {
        st.target
            .as_ref()
            .map(|t| t.mem.clone())
            .ok_or_else(|| Error::BadRequest("attach to a process first".into()))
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

        let prev = st.results.take();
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
            .spawn(move || me.run_scan(mem, req, prev, budget))
            .map_err(|e| Error::BadRequest(format!("starting the scan: {e}")))?;
        Ok(())
    }

    fn run_scan(&self, mem: Arc<dyn Memory>, req: Request, prev: Option<Results>, budget: u64) {
        let started = Instant::now();
        let ctx = Ctx {
            mem: &*mem,
            pool: &self.pool,
            progress: &self.progress,
            budget,
        };
        let (results, error) = match prev {
            None => match scan::first_scan(&ctx, &req) {
                Ok(r) => (Some(r), None),
                Err(e) => (None, Some(e.to_string())),
            },
            Some(mut r) => {
                let err = scan::rescan(&ctx, &req, &mut r).err().map(|e| match e {
                    ScanError::Cancelled => {
                        "stopped before the end; run the same search again to finish it".into()
                    }
                    e => e.to_string(),
                });
                (Some(r), err)
            }
        };
        let mut st = self.lock();
        st.summary = results.as_ref().map(|r| Summary {
            ty: r.ty,
            aligned: r.aligned,
            scans: r.scans,
            count: r.count(),
        });
        st.results = results;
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
        st.error = None;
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
            .map(|(addr, prev)| Item {
                address: fmt_addr(addr),
                value: read_value(&*mem, addr, r.ty),
                previous: format_bytes(r.ty, &prev),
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
        let bytes = parse_bytes(r.ty, value).map_err(Error::BadRequest)?;
        let mem = Self::target_mem(&st)?;
        let mut out = WriteAll {
            written: 0,
            failed: 0,
        };
        for (addr, _) in r.page(0, r.count() as usize) {
            match mem.write_at(addr, &bytes) {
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
                label: w.label.clone(),
                frozen: w.frozen.is_some(),
                value: read_value(&*t.mem, w.address, w.ty),
            })
            .collect()
    }

    pub fn watch_add(&self, address: &str, ty: ValueType, label: String) -> Result<u64> {
        let address = parse_addr(address)?;
        let mut st = self.lock();
        Self::target_mem(&st)?;
        st.next_id += 1;
        let id = st.next_id;
        st.watch.push(Watch {
            id,
            address,
            ty,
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
                let mut b = vec![0u8; w.ty.size()];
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
