//! ptrace on x86-64 Linux: a game's threads stopped for a moment (code patching, an
//! injected syscall) and hardware watchpoints (find what writes). Every call must come
//! from the thread that attached.

use std::collections::{HashMap, HashSet};
use std::io;
use std::mem::{MaybeUninit, offset_of};
use std::time::{Duration, Instant};

use super::ProcMemory;
use crate::inject::free_near;
use crate::maps::Region;
use crate::memory::Memory;
use crate::regs::Regs;
use crate::trace::{Patch, RawHit, Request, Tracee, apply};

// glibc declares the request as unsigned, musl as signed.
#[cfg(target_env = "musl")]
type Req = libc::c_int;
#[cfg(not(target_env = "musl"))]
type Req = libc::c_uint;

const PTRACE_EVENT_STOP: i32 = 128;
const PTRACE_GET_SYSCALL_USER_DISPATCH_CONFIG: Req = 0x4210;
const PTRACE_SET_SYSCALL_USER_DISPATCH_CONFIG: Req = 0x4211;
const TRAP_BRKPT: i32 = 1;
const TRAP_TRACE: i32 = 2;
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

/// What one waitpid status of a tracee says. Every wait in this file goes through it, so
/// the rules for each kind of stop are written once per caller, on the same events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    /// The thread is gone.
    Exited,
    /// Not a stop (nothing to resume).
    Running,
    /// It started a thread (`PTRACE_EVENT_CLONE`), which is traced already and reports
    /// its own first stop.
    Clone(Option<i32>),
    /// A `PTRACE_EVENT_STOP`: the stop `PTRACE_INTERRUPT` asked for, or a group stop
    /// (someone stopped the game) when `group`.
    Stop { group: bool },
    /// SIGTRAP, with its `si_code`: a step, a watchpoint or the game's own breakpoint.
    Trap(i32),
    /// Any other signal, for the game.
    Signal(i32),
    /// Another ptrace event: resumed without a signal.
    Other,
}

fn event(tid: i32, status: i32) -> Event {
    if libc::WIFEXITED(status) || libc::WIFSIGNALED(status) {
        return Event::Exited;
    }
    if !libc::WIFSTOPPED(status) {
        return Event::Running;
    }
    let sig = libc::WSTOPSIG(status);
    match status >> 16 {
        libc::PTRACE_EVENT_CLONE => Event::Clone(new_thread(tid)),
        PTRACE_EVENT_STOP => Event::Stop {
            group: is_group_stop(sig),
        },
        0 if sig == libc::SIGTRAP => Event::Trap(si_code(tid).unwrap_or(0)),
        0 => Event::Signal(sig),
        _ => Event::Other,
    }
}

/// The next event of `who` (-1: any tracee of this thread); with `block` false, None
/// when nothing happened.
fn wait(who: i32, block: bool) -> io::Result<Option<(i32, Event)>> {
    let mut status = 0;
    // __WNOTHREAD: only this thread's tracees, never a stop meant for another tracer
    // thread of dowserd.
    let flags = libc::__WALL | libc::__WNOTHREAD | if block { 0 } else { libc::WNOHANG };
    // SAFETY: waitpid on our tracees.
    let tid = unsafe { libc::waitpid(who, &mut status, flags) };
    match tid {
        0 => Ok(None),
        t if t < 0 => Err(io::Error::last_os_error()),
        t => Ok(Some((t, event(t, status)))),
    }
}

/// The next event of `tid`; if none comes within `limit` it is interrupted, so a thread
/// is never left running when a stop was expected. `true` with the event when it came
/// after the interrupt. None when waiting failed.
fn wait_for(tid: i32, limit: Duration) -> Option<(Event, bool)> {
    let deadline = Instant::now() + limit;
    loop {
        match wait(tid, false) {
            Ok(Some((_, ev))) => return Some((ev, false)),
            Ok(None) => {}
            Err(_) => return None,
        }
        if Instant::now() > deadline {
            // SAFETY: INTERRUPT stops a seized thread; then wait for that stop.
            let _ = unsafe { ptrace(libc::PTRACE_INTERRUPT, tid, 0, 0) };
            return match wait(tid, true) {
                Ok(Some((_, ev))) => Some((ev, true)),
                _ => None,
            };
        }
        std::thread::sleep(Duration::from_micros(100));
    }
}

/// How long one single step may take: it is one instruction (a system call among the
/// code a hook moves is refused), so this only passes when something blocks it.
const STEP_TIME: Duration = Duration::from_millis(500);

/// Threads of a process traced by this thread. Dropping it detaches every one and sends
/// again any signal that arrived while one was being stepped, so the game never loses one.
pub struct Stopped {
    pid: i32,
    tids: Vec<i32>,
    pending: HashMap<i32, i32>,
    /// Threads single-stepped in this session, checked for a trap left queued at detach.
    stepped: HashSet<i32>,
}

/// Signals raised by the instruction itself: running it again raises them again, so they
/// are not sent a second time.
fn synchronous(sig: i32) -> bool {
    matches!(
        sig,
        libc::SIGSEGV | libc::SIGBUS | libc::SIGILL | libc::SIGFPE | libc::SIGTRAP | libc::SIGSYS
    )
}

/// A thread's syscall user dispatch setting (`struct ptrace_sud_config`).
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SudConfig {
    mode: u64,
    selector: u64,
    offset: u64,
    len: u64,
}

/// Wine can turn on syscall user dispatch to catch system calls made by Windows code;
/// then a `syscall` outside its allowed range raises SIGSYS instead of running. None when
/// the kernel has no such setting or it is off.
fn sud_config(tid: i32) -> Option<SudConfig> {
    let mut c = SudConfig::default();
    // SAFETY: GET writes a ptrace_sud_config of the size passed as addr.
    let got = unsafe {
        ptrace(
            PTRACE_GET_SYSCALL_USER_DISPATCH_CONFIG,
            tid,
            size_of::<SudConfig>(),
            &mut c as *mut _ as usize,
        )
    };
    (got.is_ok() && c.mode != 0).then_some(c)
}

fn set_sud_config(tid: i32, c: &SudConfig) -> io::Result<()> {
    // SAFETY: SET reads a ptrace_sud_config of the size passed as addr.
    unsafe {
        ptrace(
            PTRACE_SET_SYSCALL_USER_DISPATCH_CONFIG,
            tid,
            size_of::<SudConfig>(),
            c as *const _ as usize,
        )
    }
    .map(|_| ())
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
            pid,
            tids: Vec::new(),
            pending: HashMap::new(),
            stepped: HashSet::new(),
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

    /// Waits up to 2 s until every thread in `waiting` has stopped at the stop
    /// `PTRACE_INTERRUPT` asked for, or exited. Only that stop counts: a seized thread
    /// reports a signal or a new thread first when one comes before it, and the asked-for
    /// stop is still queued then, so stepping such a thread would only run into it. A
    /// signal for the game is delivered at once; a thread started meanwhile is waited for
    /// too.
    fn wait_stopped(&mut self, mut waiting: HashSet<i32>) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !waiting.is_empty() {
            if Instant::now() > deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the game's threads did not stop",
                ));
            }
            let Some((tid, ev)) = wait(-1, false)? else {
                std::thread::sleep(Duration::from_micros(200));
                continue;
            };
            match ev {
                Event::Exited => {
                    waiting.remove(&tid);
                    self.tids.retain(|&t| t != tid);
                    continue;
                }
                Event::Running => continue,
                _ => self.add(tid),
            }
            match ev {
                Event::Stop { .. } => {
                    waiting.remove(&tid);
                }
                Event::Clone(child) => {
                    if let Some(child) = child
                        && !self.tids.contains(&child)
                    {
                        self.tids.push(child);
                        waiting.insert(child);
                    }
                    cont(tid, 0);
                }
                // A step or watchpoint trap of ours that was still on its way.
                Event::Trap(code) if self.ours(tid, code) => cont(tid, 0),
                Event::Trap(_) => cont(tid, libc::SIGTRAP),
                Event::Signal(sig) => cont(tid, sig),
                _ => cont(tid, 0),
            }
        }
        Ok(())
    }

    /// Whether a SIGTRAP with `code` comes from dowser: a watchpoint (no other tracer can
    /// set one meanwhile), or a step of a thread this session stepped. Any other one (the
    /// game's own `int3`) is the game's.
    fn ours(&self, tid: i32, code: i32) -> bool {
        code == TRAP_HWBKPT
            || (self.stepped.contains(&tid) && matches!(code, TRAP_BRKPT | TRAP_TRACE))
    }

    /// One instruction of `tid`; a signal that interrupts it is kept for detach. Fails
    /// when the instruction does not finish within `STEP_TIME` (the thread is stopped
    /// again then, never left running).
    fn step(&mut self, tid: i32) -> io::Result<()> {
        self.stepped.insert(tid);
        let start = raw_regs(tid)?.rip;
        for _ in 0..16 {
            // SAFETY: SINGLESTEP runs one instruction of a stopped tracee.
            unsafe { ptrace(libc::PTRACE_SINGLESTEP, tid, 0, 0) }?;
            let (ev, late) = wait_for(tid, STEP_TIME)
                .ok_or_else(|| io::Error::other("waiting for a stepped thread failed"))?;
            match ev {
                Event::Exited => {
                    self.tids.retain(|&t| t != tid);
                    return Err(io::Error::new(io::ErrorKind::NotFound, "the thread exited"));
                }
                // The step trap. (Stepping over `syscall` reports TRAP_BRKPT, other
                // instructions TRAP_TRACE, so si_code does not tell them apart.)
                Event::Trap(_) => return Ok(()),
                // A signal for the game: kept, and sent again after detach. When the
                // instruction ran already (it may have raised the signal, as a blocked
                // syscall does), the step is over: stepping again would run the next one.
                Event::Signal(sig) => {
                    self.pending.insert(tid, sig);
                    if raw_regs(tid)?.rip != start {
                        return Ok(());
                    }
                }
                Event::Clone(child) => {
                    // The instruction started a thread: stop that one too, then finish.
                    if let Some(child) = child
                        && !self.tids.contains(&child)
                    {
                        self.tids.push(child);
                        self.wait_stopped(HashSet::from([child]))?;
                    }
                }
                // Any other stop (an interrupt or group-stop) came before the step ran.
                _ => {}
            }
            if late {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "a game thread did not finish one instruction",
                ));
            }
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
    pub fn mmap(&mut self, syscall_at: u64, addr: u64, len: u64) -> io::Result<i64> {
        let tid = *self
            .tids
            .first()
            .ok_or_else(|| io::Error::other("no thread to run the call on"))?;
        let saved = raw_regs(tid)?;
        // Off for this one call, then exactly as it was, whatever happens.
        let sud = sud_config(tid);
        if sud.is_some() {
            set_sud_config(tid, &SudConfig::default())?;
        }
        let out = self.run_mmap(tid, &saved, syscall_at, addr, len);
        if let Some(c) = &sud {
            set_sud_config(tid, c)?;
        }
        out
    }

    fn run_mmap(
        &mut self,
        tid: i32,
        saved: &libc::user_regs_struct,
        syscall_at: u64,
        addr: u64,
        len: u64,
    ) -> io::Result<i64> {
        const MAP_FIXED_NOREPLACE: u64 = 0x100000;
        let mut r = *saved;
        r.rip = syscall_at;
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
        // Put the registers back whatever happened.
        let reset = set_regs(tid, saved);
        let out = ran?;
        reset?;
        let sig = self.pending.get(&tid).copied();
        if out.rip != syscall_at + 2 || sig == Some(libc::SIGSYS) {
            if sig == Some(libc::SIGSYS) {
                self.pending.remove(&tid);
            }
            let msg = format!(
                "the injected mmap did not run (thread {tid}, rip {:+}, rax {:#x}, signal {}); nothing was changed in the game",
                out.rip.wrapping_sub(syscall_at) as i64,
                out.rax,
                sig.unwrap_or(0),
            );
            eprintln!("dowserd: {msg}");
            return Err(io::Error::other(msg));
        }
        Ok(out.rax as i64)
    }

    /// Takes a SIGTRAP or SIGSYS that stepping left queued for `tid`, so the game never
    /// gets it: the kernel queues a step trap after a `syscall` even when a seccomp
    /// filter refused the call, and under Wine that trap becomes an unhandled
    /// EXCEPTION_SINGLE_STEP that kills the game.
    fn drain(&mut self, tid: i32) {
        let ours = (1u64 << (libc::SIGTRAP - 1)) | (1u64 << (libc::SIGSYS - 1));
        for _ in 0..4 {
            if deliverable_signals(self.pid, tid) & ours == 0 {
                return;
            }
            // With one of them queued and not blocked, the resumed thread stops to take
            // it before it runs an instruction.
            cont(tid, 0);
            match wait_for(tid, Duration::from_millis(100)) {
                None => return,
                Some((Event::Exited, _)) => {
                    self.tids.retain(|&t| t != tid);
                    return;
                }
                Some((Event::Signal(sig), _)) if sig != libc::SIGSYS => {
                    self.pending.insert(tid, sig);
                }
                _ => {}
            }
        }
    }
}

/// Signals queued for one thread and not blocked by it, as a mask (bit `sig - 1`).
fn deliverable_signals(pid: i32, tid: i32) -> u64 {
    let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/task/{tid}/status")) else {
        return 0;
    };
    let field = |name: &str| {
        status
            .lines()
            .find_map(|l| l.strip_prefix(name))
            .and_then(|v| u64::from_str_radix(v.trim(), 16).ok())
            .unwrap_or(0)
    };
    field("SigPnd:") & !field("SigBlk:")
}

/// A `syscall` instruction (0f 05) in Linux code of the process, to run an injected call
/// from. Proton's Wine has a seccomp filter that refuses system calls made from Windows
/// code, so the call must not run at a game thread's RIP; jumping to an existing one also
/// means no game code is written. A Linux library (`.so`) comes first; a process without
/// one (a static binary) uses any file-backed code that is not a Windows image.
fn find_syscall(mem: &dyn Memory, regions: &[Region]) -> io::Result<u64> {
    let windows = |p: &str| {
        let p = p.to_ascii_lowercase();
        [
            ".dll", ".exe", ".drv", ".sys", ".ocx", ".cpl", ".acm", ".ax",
        ]
        .iter()
        .any(|e| p.ends_with(e))
    };
    let code: Vec<&Region> = regions
        .iter()
        .filter(|r| r.read && r.exec && r.path.starts_with('/') && !windows(&r.path))
        .collect();
    let libs = code.iter().filter(|r| r.path.contains(".so"));
    let rest = code.iter().filter(|r| !r.path.contains(".so"));
    let mut buf = vec![0u8; 64 << 10];
    for r in libs.chain(rest) {
        let mut at = r.start;
        while at < r.end {
            let want = ((r.end - at) as usize).min(buf.len());
            let got = mem.read_at(at, &mut buf[..want]);
            if got < 2 {
                break;
            }
            if let Some(i) = buf[..got].windows(2).position(|w| w == [0x0f, 0x05]) {
                return Ok(at + i as u64);
            }
            // Overlap by one byte so a pair across two reads is still seen.
            at += got as u64 - 1;
        }
    }
    Err(io::Error::other(
        "no syscall instruction in the game's Linux code",
    ))
}

impl Drop for Stopped {
    fn drop(&mut self) {
        for tid in self.stepped.clone() {
            if self.tids.contains(&tid) {
                self.drain(tid);
            }
        }
        for &tid in &self.tids {
            // SAFETY: DETACH a stopped tracee.
            let _ = unsafe { ptrace(libc::PTRACE_DETACH, tid, 0, 0) };
        }
        // A signal passed with DETACH is dropped unless the thread sits in that signal's
        // own stop, which a stepped thread does not; so send it again instead.
        for (&tid, &sig) in &self.pending {
            if !synchronous(sig) {
                // SAFETY: tgkill sends a signal to one thread of the game.
                unsafe { libc::syscall(libc::SYS_tgkill, self.pid, tid, sig) };
            }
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
        if let Err(e) = t.wait_stopped(t.tids.iter().copied().collect()) {
            eprintln!("dowserd: ending find what writes: {e}");
        }
        let mut armed = Vec::new();
        for &tid in &t.tids {
            if poke_dr(tid, 7, 0).is_err() {
                armed.push(tid);
            }
            let _ = poke_dr(tid, 0, 0);
            let _ = poke_dr(tid, 6, 0);
        }
        if !armed.is_empty() {
            eprintln!(
                "dowserd: the watchpoint could not be cleared in threads {armed:?}; they stay traced until dowserd lets the process go"
            );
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
        let (tid, ev) = match wait(-1, false) {
            Ok(Some(s)) => s,
            Ok(None) => {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            Err(e) if e.raw_os_error() == Some(libc::ECHILD) => break, // every thread is gone
            Err(e) => return Err(e),
        };
        match ev {
            Event::Exited => {
                w.threads.tids.retain(|&t| t != tid);
                w.armed.remove(&tid);
                continue;
            }
            Event::Running => continue,
            _ => {}
        }
        w.threads.add(tid);
        w.arm(tid, req);
        match ev {
            // Someone stopped the game: stay stopped until they continue it.
            // SAFETY: LISTEN leaves a group-stopped tracee stopped.
            Event::Stop { group: true } => {
                let _ = unsafe { ptrace(libc::PTRACE_LISTEN, tid, 0, 0) };
            }
            // Every watchpoint trap is ours (no other tracer can set one meanwhile), so
            // the game never gets one; only DR6 bit 0 (our slot) makes it a hit.
            Event::Trap(TRAP_HWBKPT) => {
                if peek_dr(tid, 6).is_ok_and(|dr6| dr6 & 1 != 0)
                    && let Ok(r) = raw_regs(tid)
                {
                    on_hit(RawHit {
                        tid,
                        regs: Regs::from(&r),
                    });
                }
                let _ = poke_dr(tid, 6, 0);
                cont(tid, 0);
            }
            // Not ours: deliver it as if nobody were watching.
            Event::Trap(_) => cont(tid, libc::SIGTRAP),
            Event::Signal(sig) => cont(tid, sig),
            _ => cont(tid, 0),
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

    fn alloc_near(&self, near: u64, size: u64) -> io::Result<u64> {
        on_own_thread(|| self.alloc_near_here(near, size))
    }

    fn patch_code(&self, patches: &[Patch<'_>], avoid: &[(u64, u64)]) -> io::Result<()> {
        on_own_thread(|| self.patch_code_here(patches, avoid))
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
    fn alloc_near_here(&self, near: u64, size: u64) -> io::Result<u64> {
        let regions = self.regions()?;
        let mapped: Vec<(u64, u64)> = regions.iter().map(|r| (r.start, r.end)).collect();
        let syscall_at = find_syscall(self, &regions)?;
        let mut st = Stopped::new(self.pid())?;
        for at in free_near(near, &mapped, size).into_iter().take(16) {
            let got = st.mmap(syscall_at, at, size)?;
            if got == at as i64 {
                return Ok(at);
            }
            // -EEXIST: something took the gap since maps was read; try the next one.
            if got != -(libc::EEXIST as i64) {
                return Err(io::Error::other(format!(
                    "mapping {size} bytes at 0x{at:x} failed ({got})"
                )));
            }
        }
        Err(io::Error::other(format!(
            "no free {size} bytes within 2 GB of the code"
        )))
    }

    fn patch_code_here(&self, patches: &[Patch<'_>], avoid: &[(u64, u64)]) -> io::Result<()> {
        self.ensure_alive()?;
        let mut st = Stopped::new(self.pid())?;
        st.leave(avoid)?;
        apply(self, patches)
    }
}
