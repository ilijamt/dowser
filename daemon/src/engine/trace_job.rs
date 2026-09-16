//! Find what writes / accesses an address: a background job around `Memory::watch`.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use serde::Serialize;

use super::job::{Job, JobGuard};
use super::{Engine, Error, Result, fmt_addr};
use crate::disasm::MAX_LEN;
use crate::location::Location;
use crate::memory::Memory;
use crate::regs::Regs;
use crate::trace::{self, Callers, Hits, Kind, RawHit, Request};

/// Hits after which a trace stops by itself: "access" on a hot address can stop the
/// game thousands of times a second.
pub const MAX_HITS: u64 = 10_000;
pub const MAX_SECONDS: u64 = 60;

pub(super) struct TraceState {
    req: Request,
    seconds: u64,
    running: bool,
    limited: bool,
    error: Option<String>,
    hits: Hits,
}

#[derive(Serialize)]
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

#[derive(Serialize)]
pub struct TraceItem {
    /// The instruction's address; rip after it when it could not be decoded.
    pub address: String,
    /// `module+offset` inside a module's image.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#static: Option<String>,
    pub count: u64,
    /// Intel syntax; null when the bytes before rip did not decode.
    pub instruction: Option<String>,
    pub bytes: Option<String>,
    /// `read`, `write` or `read-write`.
    pub access: Option<&'static str>,
    /// The memory operand's address, from the registers after the instruction.
    pub effective: Option<String>,
    pub first: Vec<Reg>,
    pub latest: Vec<Reg>,
    /// Call stacks at the hits (return addresses found on the stack), most seen first.
    pub stacks: Vec<StackView>,
}

#[derive(Serialize)]
pub struct StackView {
    pub count: u64,
    pub frames: Vec<Frame>,
}

/// A return address: the caller continues there.
#[derive(Serialize)]
pub struct Frame {
    pub address: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#static: Option<String>,
    /// Where it was on the stack, as a catcher's condition names it (`[rsp+0x28]`), seen
    /// after the instruction ran: the same before it unless it moves rsp (push, call).
    pub at: String,
}

#[derive(Serialize)]
pub struct TraceView {
    pub address: String,
    pub size: u64,
    pub kind: Kind,
    pub seconds: u64,
    pub running: bool,
    pub hits: u64,
    /// Stopped at the hit limit.
    pub limited: bool,
    pub error: Option<String>,
    pub items: Vec<TraceItem>,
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
    ) -> Result<()> {
        let seconds = seconds.unwrap_or(10);
        if !(1..=MAX_SECONDS).contains(&seconds) {
            return Err(Error::BadRequest(format!(
                "watch for 1 to {MAX_SECONDS} seconds"
            )));
        }
        let loc = Location::parse(address, &[]).map_err(Error::BadRequest)?;
        let mut st = self.lock();
        st.idle()?;
        st.target()?.require_running()?;
        let (mem, addr, _) = st.resolve_expr(&loc)?;
        let req = Request {
            address: addr,
            size,
            kind,
        };
        req.check().map_err(Error::BadRequest)?;
        st.trace = Some(TraceState {
            req,
            seconds,
            running: true,
            limited: false,
            error: None,
            hits: Hits::default(),
        });
        self.spawn_job(
            st,
            Job::Trace,
            (mem, req, seconds),
            Self::run_trace,
            |st, _| st.trace = None,
        )
    }

    /// Runs on its own thread: ptrace needs every call from the thread that attached.
    fn run_trace(&self, (mem, req, seconds): (Arc<dyn Memory>, Request, u64), guard: JobGuard<'_>) {
        let started = Instant::now();
        let limit = Duration::from_secs(seconds);
        self.progress.set_total(seconds * 1000);
        let total = AtomicU64::new(0);
        let mut callers = Callers::new(&mem.regions().unwrap_or_default());
        let stop = || {
            let el = started.elapsed();
            self.progress
                .set_done(el.as_millis().min(u64::MAX as u128) as u64);
            self.progress.cancelled() || el >= limit || total.load(Relaxed) >= MAX_HITS
        };
        let mut on_hit = |h: RawHit| {
            total.fetch_add(1, Relaxed);
            let code = code_before(&*mem, h.regs.rip);
            // The thread is still stopped, so its stack is as the instruction left it.
            let stack = callers.at(&*mem, h.regs.gpr[4]);
            if let Some(t) = self.lock().trace.as_mut() {
                t.hits.add(&h, &code, stack, &req);
            }
        };
        let res = trace::tracee(&*mem).and_then(|t| t.watch(&req, &stop, &mut on_hit));
        let mut st = guard.finish();
        if let Some(t) = st.trace.as_mut() {
            t.running = false;
            t.limited = total.load(Relaxed) >= MAX_HITS;
            t.error = res.err().map(|e| e.to_string());
        }
    }

    /// The last watch's results, grouped by instruction, most hits first.
    pub fn trace(&self) -> Result<Option<TraceView>> {
        let mut st = self.lock();
        let Some(t) = st.trace.as_ref() else {
            return Ok(None);
        };
        let keys: Vec<u64> = t
            .hits
            .items
            .iter()
            .map(|it| it.found.as_ref().map_or(it.next_ip, |f| f.start))
            .collect();
        let frames: Vec<u64> = t
            .hits
            .items
            .iter()
            .flat_map(|it| it.stacks.iter().flat_map(|s| s.frames.iter().copied()))
            .collect();
        let (names, frame_names): (Vec<Option<String>>, HashMap<u64, String>) =
            match st.target.as_mut() {
                Some(tg) => {
                    let mods = tg.modules(std::iter::empty());
                    (
                        keys.iter().map(|&a| mods.static_name(a)).collect(),
                        frames
                            .iter()
                            .filter_map(|&a| Some((a, mods.static_name(a)?)))
                            .collect(),
                    )
                }
                None => (vec![None; keys.len()], HashMap::new()),
            };
        let t = st.trace.as_ref().expect("checked above");
        let mut items: Vec<TraceItem> = t
            .hits
            .items
            .iter()
            .zip(keys)
            .zip(names)
            .map(|((it, key), name)| {
                let f = it.found.as_ref();
                TraceItem {
                    address: fmt_addr(key),
                    r#static: name,
                    count: it.count,
                    instruction: f.map(|f| f.text.clone()),
                    bytes: f.map(|f| {
                        f.bytes
                            .iter()
                            .map(|b| format!("{b:02x}"))
                            .collect::<Vec<_>>()
                            .join(" ")
                    }),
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
            address: fmt_addr(t.req.address),
            size: t.req.size,
            kind: t.req.kind,
            seconds: t.seconds,
            running: t.running,
            hits: t.hits.total,
            limited: t.limited,
            error: t.error.clone(),
            items,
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
