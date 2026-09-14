//! ptrace on x86-64 Linux: a game's threads stopped for a moment (code patching, an
//! injected syscall) and hardware watchpoints (find what writes). Every call must come
//! from the thread that attached.

use std::collections::{HashMap, HashSet};
use std::io;
use std::mem::{MaybeUninit, offset_of};
use std::time::{Duration, Instant};

use crate::inject::{PAGE, free_near};
use crate::memory::{Memory, ProcMemory};
use crate::regs::Regs;
use crate::trace::{RawHit, Request, Tracee};

// glibc declares the request as unsigned, musl as signed.
#[cfg(target_env = "musl")]
type Req = libc::c_int;
#[cfg(not(target_env = "musl"))]
type Req = libc::c_uint;

const PTRACE_EVENT_STOP: i32 = 128;
const TRAP_HWBKPT: i32 = 4;

fn dr_offset(i: usize) -> usize {
    offset_of!(libc::user, u_debugreg) + i * 8
}

fn check(r: libc::c_long) -> io::Result<libc::c_long> {
    if r == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(r)
    }
}

unsafe fn ptrace(req: Req, tid: i32, addr: usize, data: usize) -> io::Result<libc::c_long> {
    // SAFETY: the caller passes a request whose addr/data match what the kernel expects.
    check(unsafe {
        libc::ptrace(
            req,
            tid,
            addr as *mut libc::c_void,
            data as *mut libc::c_void,
        )
    })
}

fn poke_dr(tid: i32, i: usize, v: u64) -> io::Result<()> {
    // SAFETY: POKEUSER writes one word of the stopped thread's user area.
    unsafe { ptrace(libc::PTRACE_POKEUSER, tid, dr_offset(i), v as usize) }.map(|_| ())
}

fn peek_dr(tid: i32, i: usize) -> io::Result<u64> {
    // PEEKUSER returns the word, so -1 is a valid value: clear errno and check it.
    // SAFETY: errno is thread-local; PEEKUSER reads one word of the user area.
    unsafe { *libc::__errno_location() = 0 };
    let v = unsafe {
        libc::ptrace(
            libc::PTRACE_PEEKUSER,
            tid,
            dr_offset(i) as *mut libc::c_void,
            std::ptr::null_mut::<libc::c_void>(),
        )
    };
    let err = io::Error::last_os_error();
    if v == -1 && err.raw_os_error() != Some(0) {
        return Err(err);
    }
    Ok(v as u64)
}

fn raw_regs(tid: i32) -> io::Result<libc::user_regs_struct> {
    let mut r = MaybeUninit::<libc::user_regs_struct>::zeroed();
    // SAFETY: GETREGS fills a user_regs_struct.
    unsafe { ptrace(libc::PTRACE_GETREGS, tid, 0, r.as_mut_ptr() as usize) }?;
    // SAFETY: zeroed and then filled by the kernel.
    Ok(unsafe { r.assume_init() })
}

fn set_regs(tid: i32, r: &libc::user_regs_struct) -> io::Result<()> {
    // SAFETY: SETREGS reads a user_regs_struct.
    unsafe { ptrace(libc::PTRACE_SETREGS, tid, 0, r as *const _ as usize) }.map(|_| ())
}

impl From<&libc::user_regs_struct> for Regs {
    fn from(r: &libc::user_regs_struct) -> Self {
        Regs {
            gpr: [
                r.rax, r.rcx, r.rdx, r.rbx, r.rsp, r.rbp, r.rsi, r.rdi, r.r8, r.r9, r.r10, r.r11,
                r.r12, r.r13, r.r14, r.r15,
            ],
            rip: r.rip,
            rflags: r.eflags,
            fs_base: r.fs_base,
            gs_base: r.gs_base,
        }
    }
}

fn si_code(tid: i32) -> io::Result<i32> {
    let mut si = MaybeUninit::<libc::siginfo_t>::zeroed();
    // SAFETY: GETSIGINFO fills a siginfo_t.
    unsafe { ptrace(libc::PTRACE_GETSIGINFO, tid, 0, si.as_mut_ptr() as usize) }?;
    // SAFETY: zeroed and then filled by the kernel.
    Ok(unsafe { si.assume_init() }.si_code)
}

/// The thread a stopped `tid` just started, at a `PTRACE_EVENT_CLONE` stop.
fn new_thread(tid: i32) -> Option<i32> {
    let mut child: libc::c_ulong = 0;
    // SAFETY: GETEVENTMSG writes one c_ulong.
    unsafe {
        ptrace(
            libc::PTRACE_GETEVENTMSG,
            tid,
            0,
            &mut child as *mut _ as usize,
        )
    }
    .ok()
    .map(|_| child as i32)
}

fn cont(tid: i32, sig: i32) {
    // A thread that exited meanwhile fails with ESRCH; its exit is reported by waitpid.
    // SAFETY: CONT resumes a ptrace-stopped thread.
    let _ = unsafe { ptrace(libc::PTRACE_CONT, tid, 0, sig as usize) };
}

fn is_group_stop(sig: i32) -> bool {
    matches!(
        sig,
        libc::SIGSTOP | libc::SIGTSTP | libc::SIGTTIN | libc::SIGTTOU
    )
}

/// Threads of `pid`, from /proc.
fn threads(pid: i32) -> io::Result<Vec<i32>> {
    Ok(std::fs::read_dir(format!("/proc/{pid}/task"))?
        .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
        .collect())
}

/// The next `(tid, status)` of any tracee, without blocking; None when nothing happened.
fn wait_any() -> io::Result<Option<(i32, i32)>> {
    let mut status = 0;
    // __WNOTHREAD: only this thread's tracees, never a stop meant for another tracer
    // thread of dowserd.
    // SAFETY: waitpid with WNOHANG on our tracees.
    let tid = unsafe {
        libc::waitpid(
            -1,
            &mut status,
            libc::__WALL | libc::__WNOTHREAD | libc::WNOHANG,
        )
    };
    match tid {
        0 => Ok(None),
        t if t < 0 => Err(io::Error::last_os_error()),
        t => Ok(Some((t, status))),
    }
}

fn exited(status: i32) -> bool {
    libc::WIFEXITED(status) || libc::WIFSIGNALED(status)
}

/// Threads of a process traced by this thread. Dropping it detaches every one and hands
/// back any signal that arrived while it was stopped, so the game never loses one.
pub struct Stopped {
    tids: Vec<i32>,
    pending: HashMap<i32, i32>,
}

impl Stopped {
    /// Every thread of `pid`, ptrace-stopped.
    pub fn new(pid: i32) -> io::Result<Self> {
        let mut s = Self::seize(pid, true)?;
        let all = s.tids.iter().copied().collect();
        s.wait_stopped(all)?;
        Ok(s)
    }

    /// Seizes every thread of `pid` (threads it starts later are traced too) and asks
    /// each to stop, without waiting. A thread that exited meanwhile is skipped; another
    /// error fails when `strict` is set or nothing was seized yet.
    fn seize(pid: i32, strict: bool) -> io::Result<Self> {
        let mut s = Self {
            tids: Vec::new(),
            pending: HashMap::new(),
        };
        for tid in threads(pid)? {
            // SAFETY: SEIZE attaches without stopping; TRACECLONE follows new threads.
            let seized = unsafe {
                ptrace(
                    libc::PTRACE_SEIZE,
                    tid,
                    0,
                    libc::PTRACE_O_TRACECLONE as usize,
                )
            };
            match seized {
                Ok(_) => {
                    s.tids.push(tid);
                    // SAFETY: INTERRUPT stops a seized thread.
                    let _ = unsafe { ptrace(libc::PTRACE_INTERRUPT, tid, 0, 0) };
                }
                Err(e) if e.raw_os_error() == Some(libc::ESRCH) => {}
                Err(e) if strict || s.tids.is_empty() => return Err(e),
                Err(_) => {}
            }
        }
        Ok(s)
    }

    fn add(&mut self, tid: i32) {
        if !self.tids.contains(&tid) {
            self.tids.push(tid);
        }
    }

    /// Waits up to 2 s until every thread in `waiting` has stopped or exited. A thread
    /// started meanwhile is waited for too; a signal for the game is kept for detach.
    fn wait_stopped(&mut self, mut waiting: HashSet<i32>) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !waiting.is_empty() {
            if Instant::now() > deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the game's threads did not stop",
                ));
            }
            let Some((tid, status)) = wait_any()? else {
                std::thread::sleep(Duration::from_micros(200));
                continue;
            };
            if exited(status) {
                waiting.remove(&tid);
                self.tids.retain(|&t| t != tid);
                continue;
            }
            if !libc::WIFSTOPPED(status) {
                continue;
            }
            let sig = libc::WSTOPSIG(status);
            let event = status >> 16;
            if event == libc::PTRACE_EVENT_CLONE {
                // The parent stopped at the clone; the child reports its own stop.
                if let Some(child) = new_thread(tid)
                    && !self.tids.contains(&child)
                {
                    self.tids.push(child);
                    waiting.insert(child);
                }
            } else if event == 0 && sig != libc::SIGTRAP {
                // A signal for the game: keep it for detach.
                self.pending.insert(tid, sig);
            }
            self.add(tid);
            waiting.remove(&tid);
        }
        Ok(())
    }

    /// One instruction of `tid`; a signal that interrupts it is kept for detach.
    fn step(&mut self, tid: i32) -> io::Result<()> {
        for _ in 0..8 {
            // SAFETY: SINGLESTEP runs one instruction of a stopped tracee.
            unsafe { ptrace(libc::PTRACE_SINGLESTEP, tid, 0, 0) }?;
            let mut status = 0;
            // SAFETY: wait for that thread's next stop.
            if unsafe { libc::waitpid(tid, &mut status, libc::__WALL | libc::__WNOTHREAD) } < 0 {
                return Err(io::Error::last_os_error());
            }
            if !libc::WIFSTOPPED(status) {
                self.tids.retain(|&t| t != tid);
                return Err(io::Error::new(io::ErrorKind::NotFound, "the thread exited"));
            }
            let sig = libc::WSTOPSIG(status);
            if sig == libc::SIGTRAP {
                return Ok(());
            }
            self.pending.insert(tid, sig);
        }
        Err(io::Error::other("the thread kept receiving signals"))
    }

    /// Single-steps every thread whose RIP lies in one of `avoid` until it is out.
    pub fn leave(&mut self, avoid: &[(u64, u64)]) -> io::Result<()> {
        let inside = |rip: u64| avoid.iter().any(|&(s, e)| (s..e).contains(&rip));
        for tid in self.tids.clone() {
            let mut steps = 0;
            // A thread whose registers cannot be read has exited.
            while let Ok(r) = raw_regs(tid)
                && inside(r.rip)
            {
                if steps == 256 {
                    return Err(io::Error::other(
                        "a game thread stays inside the code being changed",
                    ));
                }
                self.step(tid)?;
                steps += 1;
            }
        }
        Ok(())
    }

    /// Runs `mmap(addr, len, RWX, PRIVATE|ANONYMOUS|FIXED_NOREPLACE, -1, 0)` in the game
    /// on its first thread, writing `syscall` over the 2 bytes at its RIP for the
    /// moment. Returns the kernel's result (an address, or -errno).
    pub fn mmap(&mut self, mem: &dyn Memory, addr: u64, len: u64) -> io::Result<i64> {
        const MAP_FIXED_NOREPLACE: u64 = 0x100000;
        let tid = *self
            .tids
            .first()
            .ok_or_else(|| io::Error::other("no thread to run the call on"))?;
        let saved = raw_regs(tid)?;
        let mut code = [0u8; 2];
        if mem.read_at(saved.rip, &mut code) != 2 {
            return Err(io::Error::other("cannot read the code at the thread's RIP"));
        }
        mem.write_at(saved.rip, &[0x0f, 0x05])?;
        let mut r = saved;
        r.rax = 9; // mmap
        // -1: not inside a syscall, so the kernel does not restart one around ours.
        r.orig_rax = u64::MAX;
        r.rdi = addr;
        r.rsi = len;
        r.rdx = (libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC) as u64;
        r.r10 = libc::MAP_PRIVATE as u64 | libc::MAP_ANONYMOUS as u64 | MAP_FIXED_NOREPLACE;
        r.r8 = u64::MAX;
        r.r9 = 0;
        let ran = set_regs(tid, &r)
            .and_then(|()| self.step(tid))
            .and_then(|()| raw_regs(tid));
        // Put everything back whatever happened.
        let restored = mem.write_at(saved.rip, &code);
        let reset = set_regs(tid, &saved);
        let out = ran?;
        restored?;
        reset?;
        Ok(out.rax as i64)
    }
}

impl Drop for Stopped {
    fn drop(&mut self) {
        for &tid in &self.tids {
            let give = self.pending.get(&tid).copied().unwrap_or(0);
            // SAFETY: DETACH a stopped tracee, passing on its pending signal.
            let _ = unsafe { ptrace(libc::PTRACE_DETACH, tid, 0, give as usize) };
        }
    }
}

/// A watch in progress. Dropping it stops every thread, clears its watchpoint and
/// detaches, also on panic.
struct Watch {
    threads: Stopped,
    /// Threads whose debug registers are set (set at their first stop).
    armed: HashSet<i32>,
}

impl Watch {
    fn arm(&mut self, tid: i32, req: &Request) {
        if self.armed.insert(tid) {
            // Order matters: the address before enabling it.
            let ok = poke_dr(tid, 0, req.address).and_then(|()| poke_dr(tid, 7, req.dr7()));
            if ok.is_err() {
                self.armed.remove(&tid);
            }
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let t = &mut self.threads;
        for &tid in &t.tids {
            // SAFETY: INTERRUPT asks a seized thread to stop.
            let _ = unsafe { ptrace(libc::PTRACE_INTERRUPT, tid, 0, 0) };
        }
        // Threads that do not stop in time cannot be detached (detaching a running
        // tracee fails), but the kernel detaches everything when dowserd exits.
        let _ = t.wait_stopped(t.tids.iter().copied().collect());
        for &tid in &t.tids {
            let _ = poke_dr(tid, 7, 0);
            let _ = poke_dr(tid, 0, 0);
            let _ = poke_dr(tid, 6, 0);
        }
        // Dropping `threads` detaches them.
    }
}

/// Watches `req` in every thread of `pid` until `stop()` says so, calling `on_hit` for
/// each hit while that thread is stopped (so its memory can be read).
fn watch(
    pid: i32,
    req: &Request,
    stop: &dyn Fn() -> bool,
    on_hit: &mut dyn FnMut(RawHit),
) -> io::Result<()> {
    let mut w = Watch {
        threads: Stopped::seize(pid, false)?,
        armed: HashSet::new(),
    };
    while !stop() {
        let (tid, status) = match wait_any() {
            Ok(Some(s)) => s,
            Ok(None) => {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            Err(e) if e.raw_os_error() == Some(libc::ECHILD) => break, // every thread is gone
            Err(e) => return Err(e),
        };
        if exited(status) {
            w.threads.tids.retain(|&t| t != tid);
            w.armed.remove(&tid);
            continue;
        }
        if !libc::WIFSTOPPED(status) {
            continue;
        }
        w.threads.add(tid);
        w.arm(tid, req);
        let sig = libc::WSTOPSIG(status);
        let event = status >> 16;
        if event == libc::PTRACE_EVENT_CLONE {
            // The new thread is traced already and reports its own first stop.
            cont(tid, 0);
        } else if event == PTRACE_EVENT_STOP {
            if is_group_stop(sig) {
                // Someone stopped the game: stay stopped until they continue it.
                // SAFETY: LISTEN leaves a group-stopped tracee stopped.
                let _ = unsafe { ptrace(libc::PTRACE_LISTEN, tid, 0, 0) };
            } else {
                cont(tid, 0);
            }
        } else if sig == libc::SIGTRAP
            && si_code(tid).ok() == Some(TRAP_HWBKPT)
            && peek_dr(tid, 6).is_ok_and(|dr6| dr6 & 1 != 0)
        {
            if let Ok(r) = raw_regs(tid) {
                on_hit(RawHit {
                    tid,
                    regs: Regs::from(&r),
                });
            }
            let _ = poke_dr(tid, 6, 0);
            cont(tid, 0);
        } else {
            // Not ours: deliver it as if nobody were watching.
            cont(tid, sig);
        }
    }
    Ok(())
}

impl Tracee for ProcMemory {
    fn watch(
        &self,
        req: &Request,
        stop: &dyn Fn() -> bool,
        on_hit: &mut dyn FnMut(RawHit),
    ) -> io::Result<()> {
        self.ensure_alive()?;
        watch(self.pid(), req, stop, on_hit)
    }

    fn alloc_near(&self, near: u64) -> io::Result<u64> {
        on_own_thread(|| self.alloc_near_here(near))
    }

    fn patch_code(&self, writes: &[(u64, &[u8])], avoid: &[(u64, u64)]) -> io::Result<()> {
        on_own_thread(|| self.patch_code_here(writes, avoid))
    }
}

/// Runs a ptrace session on a thread that ends with it: when a session fails halfway,
/// threads interrupted but not yet stopped cannot be detached, and the kernel detaches
/// them only when the tracer thread exits (a pooled thread would keep them stopped).
fn on_own_thread<T: Send>(f: impl FnOnce() -> io::Result<T> + Send) -> io::Result<T> {
    std::thread::scope(|s| {
        s.spawn(f)
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("the ptrace thread panicked")))
    })
}

impl ProcMemory {
    fn alloc_near_here(&self, near: u64) -> io::Result<u64> {
        let mapped: Vec<(u64, u64)> = self.regions()?.iter().map(|r| (r.start, r.end)).collect();
        let mut st = Stopped::new(self.pid())?;
        for at in free_near(near, &mapped).into_iter().take(16) {
            let got = st.mmap(self, at, PAGE)?;
            if got == at as i64 {
                return Ok(at);
            }
            // -EEXIST: something took the gap since maps was read; try the next one.
            if got != -(libc::EEXIST as i64) {
                return Err(io::Error::other(format!(
                    "mapping a page at 0x{at:x} failed ({got})"
                )));
            }
        }
        Err(io::Error::other("no free page within 2 GB of the code"))
    }

    fn patch_code_here(&self, writes: &[(u64, &[u8])], avoid: &[(u64, u64)]) -> io::Result<()> {
        self.ensure_alive()?;
        let mut st = Stopped::new(self.pid())?;
        st.leave(avoid)?;
        for &(at, bytes) in writes {
            self.write_at(at, bytes)?;
        }
        Ok(())
    }
}
