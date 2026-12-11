//! Find what writes / accesses an address: a background job around `Tracee::watch`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Serialize;

use super::job::{Job, JobGuard, Outcome};
use super::{Engine, Error, Result, fmt_addr};
use crate::disasm::{self, MAX_LEN};
use crate::memory::Memory;
use crate::regs::Regs;
use crate::trace::{self, Callers, Hits, Kind, RawHit, Request};
use crate::value::hex_bytes;

/// Hits after which a trace stops by itself: "access" on a hot address can stop the
/// game thousands of times a second.
pub const MAX_HITS: u64 = 10_000;
pub const MAX_SECONDS: u64 = 60;

pub(super) struct TraceState {
    req: Request,
    seconds: u64,
    running: bool,
    limited: bool,
    outcome: Outcome,
    /// Behind a lock of its own: hits are recorded while the hitting game thread is
    /// stopped, which must not wait for the engine's lock.
    hits: Arc<Mutex<Hits>>,
}

fn lock(hits: &Mutex<Hits>) -> MutexGuard<'_, Hits> {
    hits.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct Reg {
    pub name: &'static str,
    pub value: String,
}

fn regs(r: &Regs) -> Vec<Reg> {
    r.named()
        .into_iter()
        .map(|(name, value)| Reg { name, value })
        .collect()
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct TraceItem {
    /// The instruction's address; rip after it when it could not be decoded.
    pub address: String,
    /// `module+offset` inside a module's image.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#static: Option<String>,
    /// Code a catcher's hook moved into its stub: the catcher and where the code is in
    /// the game.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moved: Option<MovedFrom>,
    pub count: u64,
    /// Intel syntax; null when the bytes before rip did not decode.
    pub instruction: Option<String>,
    pub bytes: Option<String>,
    /// The register a catcher here most likely keeps, as the disassembly suggests it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub register: Option<&'static str>,
    /// `read`, `write` or `read-write`.
    pub access: Option<&'static str>,
    /// The memory operand's address, from the registers after the instruction.
    pub effective: Option<String>,
    pub first: Vec<Reg>,
    pub latest: Vec<Reg>,
    /// Call stacks at the hits (return addresses found on the stack), most seen first.
    pub stacks: Vec<StackView>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct MovedFrom {
    /// The catcher variable, without `$`.
    pub var: String,
    pub address: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#static: Option<String>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct StackView {
    pub count: u64,
    pub frames: Vec<Frame>,
}

/// A return address: the caller continues there.
#[derive(Serialize, utoipa::ToSchema)]
pub struct Frame {
    pub address: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#static: Option<String>,
    /// Where it was on the stack, as a catcher's condition names it (`[rsp+0x28]`), seen
    /// after the instruction ran: the same before it unless it moves rsp (push, call).
    pub at: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct TraceView {
    pub address: String,
    pub size: u64,
    pub kind: Kind,
    pub seconds: u64,
    pub running: bool,
    pub hits: u64,
    /// Stopped at the hit limit.
    pub limited: bool,
    /// How it ended; `stopped` by the user before its time.
    #[serde(flatten)]
    pub outcome: Outcome,
    pub items: Vec<TraceItem>,
}

/// What the trace job's thread gets.
struct Run {
    mem: Arc<dyn Memory>,
    req: Request,
    seconds: u64,
    ptr_size: usize,
    hits: Arc<Mutex<Hits>>,
}

/// Up to 15 bytes that end at `rip`; fewer when the page before is unmapped.
fn code_before(mem: &dyn Memory, rip: u64) -> Vec<u8> {
    let mut buf = [0u8; MAX_LEN];
    if let Some(start) = rip.checked_sub(MAX_LEN as u64)
        && mem.read_at(start, &mut buf) == MAX_LEN
    {
        return buf.to_vec();
    }
    // Only the part on rip's own page.
    let k = ((rip & 0xfff) as usize).min(MAX_LEN);
    let n = mem.read_at(rip - k as u64, &mut buf[..k]);
    if n == k {
        buf[..k].to_vec()
    } else {
        Vec::new()
    }
}

impl Engine {
    /// Starts watching `address` (`0x...` or `module+offset`) for `seconds`.
    pub fn start_trace(
        self: &Arc<Self>,
        address: &str,
        size: u64,
        kind: Kind,
        seconds: Option<u64>,
    ) -> Result<u64> {
        let seconds = seconds.unwrap_or(10);
        if !(1..=MAX_SECONDS).contains(&seconds) {
            return Err(Error::BadRequest(format!(
                "watch for 1 to {MAX_SECONDS} seconds"
            )));
        }
        let (r, addr) = self.address(address)?;
        let (mem, ptr_size) = (r.mem.clone(), r.ptr_size());
        let mut st = self.lock();
        st.idle()?;
        st.same_session(r.session)?.require_running()?;
        let req = Request {
            address: addr,
            size,
            kind,
        };
        req.check().map_err(Error::BadRequest)?;
        let hits = Arc::new(Mutex::new(Hits::new(disasm::bitness(ptr_size))));
        st.trace = Some(TraceState {
            req,
            seconds,
            running: true,
            limited: false,
            outcome: Outcome::default(),
            hits: hits.clone(),
        });
        self.spawn_job(
            st,
            Job::Trace,
            Run {
                mem,
                req,
                seconds,
                ptr_size,
                hits,
            },
            Self::run_trace,
            |st, _| st.trace = None,
        )
    }

    /// Runs on its own thread: ptrace needs every call from the thread that attached.
    fn run_trace(&self, run: Run, guard: JobGuard<'_>) {
        let Run {
            mem,
            req,
            seconds,
            ptr_size,
            hits,
        } = run;
        let started = Instant::now();
        let limit = Duration::from_secs(seconds);
        self.progress.set_total(seconds * 1000);
        let total = AtomicU64::new(0);
        let mut callers = Callers::new(&mem.regions().unwrap_or_default(), ptr_size);
        let stop = || {
            let el = started.elapsed();
            self.progress
                .set_done(el.as_millis().min(u64::MAX as u128) as u64);
            self.progress.cancelled() || el >= limit || total.load(Relaxed) >= MAX_HITS
        };
        let mut on_hit = |h: RawHit| {
            total.fetch_add(1, Relaxed);
            let rip = h.regs.rip;
            // Read only for an instruction not seen yet: the game thread waits meanwhile.
            let code = if lock(&hits).contains(rip) {
                Vec::new()
            } else {
                code_before(&*mem, rip)
            };
            // The thread is still stopped, so its stack is as the instruction left it.
            let stack = callers.at(&*mem, h.regs.gpr[4]);
            lock(&hits).add(&h, &code, stack, &req);
        };
        let res = trace::tracee(&*mem).and_then(|t| t.watch(&req, &stop, &mut on_hit));
        let mut st = guard.finish();
        if let Some(t) = st.trace.as_mut() {
            t.running = false;
            t.limited = total.load(Relaxed) >= MAX_HITS;
            t.outcome = Outcome {
                error: res.err().map(|e| e.to_string()),
                stopped: self.progress.cancelled(),
                duration_ms: started.elapsed().as_millis() as u64,
            };
        }
    }

    /// The last watch's results, grouped by instruction, most hits first.
    pub fn trace(&self) -> Result<Option<TraceView>> {
        let (view, hits, mods, moved) = {
            let mut st = self.lock();
            let Some(t) = st.trace.as_ref() else {
                return Ok(None);
            };
            let view = TraceView {
                address: fmt_addr(t.req.address),
                size: t.req.size,
                kind: t.req.kind,
                seconds: t.seconds,
                running: t.running,
                hits: 0,
                limited: t.limited,
                outcome: t.outcome.clone(),
                items: Vec::new(),
            };
            let hits = t.hits.clone();
            let mods = st
                .target
                .as_mut()
                .map(|tg| tg.modules(std::iter::empty()).clone());
            (view, hits, mods, st.catchers.moved())
        };
        let static_name = |a: u64| mods.as_ref().and_then(|m| m.static_name(a));
        let hits = lock(&hits);
        let frame_names: HashMap<u64, String> = hits
            .items
            .iter()
            .flat_map(|it| it.stacks.iter().flat_map(|s| s.frames.iter().copied()))
            .filter_map(|a| Some((a, static_name(a)?)))
            .collect();
        let mut items: Vec<TraceItem> = hits
            .items
            .iter()
            .map(|it| {
                let f = it.found.as_ref();
                let key = f.map_or(it.next_ip, |f| f.start);
                TraceItem {
                    address: fmt_addr(key),
                    r#static: static_name(key),
                    moved: moved.iter().find_map(|m| {
                        let o = m.origin(key)?;
                        Some(MovedFrom {
                            var: m.var.clone(),
                            address: fmt_addr(o),
                            r#static: static_name(o),
                        })
                    }),
                    count: it.count,
                    instruction: f.map(|f| f.text.clone()),
                    bytes: f.map(|f| hex_bytes(&f.bytes, " ")),
                    register: f.and_then(|f| f.register),
                    access: f.map(|f| f.access),
                    effective: f.and_then(|f| f.effective).map(fmt_addr),
                    first: regs(&it.first),
                    latest: regs(&it.latest),
                    stacks: {
                        let mut v: Vec<StackView> = it
                            .stacks
                            .iter()
                            .map(|s| StackView {
                                count: s.count,
                                frames: s
                                    .frames
                                    .iter()
                                    .zip(&s.offsets)
                                    .map(|(&a, &o)| Frame {
                                        address: fmt_addr(a),
                                        r#static: frame_names.get(&a).cloned(),
                                        at: if o == 0 {
                                            "[rsp]".into()
                                        } else {
                                            format!("[rsp+{o:#x}]")
                                        },
                                    })
                                    .collect(),
                            })
                            .collect();
                        v.sort_by_key(|s| std::cmp::Reverse(s.count));
                        v
                    },
                }
            })
            .collect();
        items.sort_by_key(|it| std::cmp::Reverse(it.count));
        Ok(Some(TraceView {
            hits: hits.total,
            items,
            ..view
        }))
    }

    pub fn clear_trace(&self) -> Result<()> {
        let mut st = self.lock();
        if let Some(j) = st.job.filter(|j| *j == Job::Trace) {
            return Err(j.busy());
        }
        st.trace = None;
        Ok(())
    }
}
