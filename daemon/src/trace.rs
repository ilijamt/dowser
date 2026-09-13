//! Find what writes / accesses an address: hardware data watchpoints set with ptrace on
//! every thread of the target for a few seconds, then removed.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::disasm::{self, Found};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Write,
    /// Reads and writes: x86 cannot watch reads alone.
    Access,
}

/// What to watch.
#[derive(Clone, Copy, Debug)]
pub struct Request {
    pub address: u64,
    /// 1, 2, 4 or 8, and `address` a multiple of it.
    pub size: u64,
    pub kind: Kind,
}

impl Request {
    pub fn check(&self) -> Result<(), String> {
        if ![1, 2, 4, 8].contains(&self.size) {
            return Err("the size must be 1, 2, 4 or 8 bytes".into());
        }
        if !self.address.is_multiple_of(self.size) {
            return Err(format!(
                "a {}-byte watch needs an address that is a multiple of {}",
                self.size, self.size
            ));
        }
        Ok(())
    }

    /// DR7 for this watch in slot 0: local enable, the access type and the length.
    pub fn dr7(&self) -> u64 {
        let rw: u64 = match self.kind {
            Kind::Write => 0b01,
            Kind::Access => 0b11,
        };
        // LEN: 1 byte 00, 2 bytes 01, 8 bytes 10, 4 bytes 11.
        let len: u64 = match self.size {
            1 => 0b00,
            2 => 0b01,
            8 => 0b10,
            _ => 0b11,
        };
        1 | (rw << 16) | (len << 18)
    }
}

/// General registers in iced-x86's order (rax, rcx, rdx, rbx, rsp, rbp, rsi, rdi,
/// r8..r15), plus rip, rflags and the fs/gs bases.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Regs {
    pub gpr: [u64; 16],
    pub rip: u64,
    pub rflags: u64,
    pub fs_base: u64,
    pub gs_base: u64,
}

const NAMES: [&str; 16] = [
    "rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13",
    "r14", "r15",
];

impl Regs {
    /// Name and value, in the order a debugger shows them.
    pub fn named(&self) -> Vec<(&'static str, String)> {
        let hex = |v: u64| format!("0x{v:x}");
        let mut out: Vec<_> = NAMES
            .iter()
            .zip(self.gpr)
            .map(|(n, v)| (*n, hex(v)))
            .collect();
        out.push(("rip", hex(self.rip)));
        out.push(("rflags", hex(self.rflags)));
        out
    }
}

/// One watchpoint hit: the thread's registers after the instruction ran.
#[derive(Clone, Copy, Debug)]
pub struct RawHit {
    pub tid: i32,
    pub regs: Regs,
}

/// Hits grouped by instruction.
#[derive(Default)]
pub struct Hits {
    pub items: Vec<Item>,
    index: HashMap<u64, usize>,
    pub total: u64,
}

pub struct Item {
    /// The instruction, when it could be decoded from the bytes before rip.
    pub found: Option<Found>,
    /// rip after the instruction: the key when the instruction is unknown.
    pub next_ip: u64,
    pub count: u64,
    pub first: Regs,
    pub latest: Regs,
}

impl Hits {
    /// Records a hit; `code` is the up to 15 bytes that end at its rip.
    pub fn add(&mut self, hit: &RawHit, code: &[u8], req: &Request) {
        self.total += 1;
        let rip = hit.regs.rip;
        if let Some(&i) = self.index.get(&rip) {
            let it = &mut self.items[i];
            it.count += 1;
            it.latest = hit.regs;
            return;
        }
        let watch = (req.address, req.address + req.size);
        self.index.insert(rip, self.items.len());
        self.items.push(Item {
            found: disasm::before(code, rip, &hit.regs, watch),
            next_ip: rip,
            count: 1,
            first: hit.regs,
            latest: hit.regs,
        });
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub mod linux {
    //! The ptrace loop. Every call must come from the thread that attached.

    use std::collections::{HashMap, HashSet};
    use std::io;
    use std::mem::{MaybeUninit, offset_of};
    use std::time::Duration;

    use super::{RawHit, Regs, Request};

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

    fn regs(tid: i32) -> io::Result<Regs> {
        let mut r = MaybeUninit::<libc::user_regs_struct>::zeroed();
        // SAFETY: GETREGS fills a user_regs_struct.
        unsafe { ptrace(libc::PTRACE_GETREGS, tid, 0, r.as_mut_ptr() as usize) }?;
        // SAFETY: zeroed and then filled by the kernel.
        let r = unsafe { r.assume_init() };
        Ok(Regs {
            gpr: [
                r.rax, r.rcx, r.rdx, r.rbx, r.rsp, r.rbp, r.rsi, r.rdi, r.r8, r.r9, r.r10, r.r11,
                r.r12, r.r13, r.r14, r.r15,
            ],
            rip: r.rip,
            rflags: r.eflags,
            fs_base: r.fs_base,
            gs_base: r.gs_base,
        })
    }

    fn si_code(tid: i32) -> io::Result<i32> {
        let mut si = MaybeUninit::<libc::siginfo_t>::zeroed();
        // SAFETY: GETSIGINFO fills a siginfo_t.
        unsafe { ptrace(libc::PTRACE_GETSIGINFO, tid, 0, si.as_mut_ptr() as usize) }?;
        // SAFETY: zeroed and then filled by the kernel.
        Ok(unsafe { si.assume_init() }.si_code)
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

    /// The traced threads; dropping it removes the watchpoints and detaches, also on panic.
    struct Session {
        traced: HashSet<i32>,
        /// Threads whose debug registers are set (set at their first stop).
        armed: HashSet<i32>,
    }

    impl Session {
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

    impl Drop for Session {
        fn drop(&mut self) {
            // Stop every thread, clear its watchpoint and detach. A signal that arrives
            // meanwhile is handed back on detach so the game never loses one.
            let mut pending: HashMap<i32, i32> = HashMap::new();
            for &tid in &self.traced {
                // SAFETY: INTERRUPT asks a seized thread to stop.
                let _ = unsafe { ptrace(libc::PTRACE_INTERRUPT, tid, 0, 0) };
            }
            let mut left: HashSet<i32> = self.traced.clone();
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while !left.is_empty() && std::time::Instant::now() < deadline {
                let mut status = 0;
                // SAFETY: waitpid with WNOHANG on our tracees.
                let tid = unsafe { libc::waitpid(-1, &mut status, libc::__WALL | libc::WNOHANG) };
                if tid <= 0 {
                    if tid < 0 {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                if !left.contains(&tid) {
                    // A thread started during teardown: detach it too.
                    if libc::WIFSTOPPED(status) {
                        let _ = poke_dr(tid, 7, 0);
                        // SAFETY: DETACH a stopped tracee.
                        let _ = unsafe { ptrace(libc::PTRACE_DETACH, tid, 0, 0) };
                    }
                    continue;
                }
                if libc::WIFEXITED(status) || libc::WIFSIGNALED(status) {
                    left.remove(&tid);
                    continue;
                }
                if libc::WIFSTOPPED(status) {
                    let sig = libc::WSTOPSIG(status);
                    let event = status >> 16;
                    // A plain signal stop (not ours) carries a signal to give back.
                    if event == 0 && sig != libc::SIGTRAP {
                        pending.insert(tid, sig);
                    }
                    let _ = poke_dr(tid, 7, 0);
                    let _ = poke_dr(tid, 0, 0);
                    let _ = poke_dr(tid, 6, 0);
                    let give = pending.get(&tid).copied().unwrap_or(0);
                    // SAFETY: DETACH a stopped tracee, passing on its pending signal.
                    let _ = unsafe { ptrace(libc::PTRACE_DETACH, tid, 0, give as usize) };
                    left.remove(&tid);
                }
            }
            // Threads that never stopped in time: detaching a running tracee fails, but
            // the kernel detaches everything when dowserd exits.
        }
    }

    /// Watches `req` in every thread of `pid` until `stop()` says so, calling `on_hit`
    /// for each hit while that thread is stopped (so its memory can be read).
    pub fn watch(
        pid: i32,
        req: &Request,
        stop: &dyn Fn() -> bool,
        on_hit: &mut dyn FnMut(RawHit),
    ) -> io::Result<()> {
        let mut s = Session {
            traced: HashSet::new(),
            armed: HashSet::new(),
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
                    s.traced.insert(tid);
                    // SAFETY: INTERRUPT stops it so its debug registers can be set.
                    let _ = unsafe { ptrace(libc::PTRACE_INTERRUPT, tid, 0, 0) };
                }
                Err(e) if e.raw_os_error() == Some(libc::ESRCH) => {}
                Err(e) if s.traced.is_empty() => return Err(e),
                Err(_) => {}
            }
        }
        while !stop() {
            let mut status = 0;
            // SAFETY: waitpid with WNOHANG on our tracees.
            let tid = unsafe { libc::waitpid(-1, &mut status, libc::__WALL | libc::WNOHANG) };
            if tid == 0 {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            if tid < 0 {
                let e = io::Error::last_os_error();
                if e.raw_os_error() == Some(libc::ECHILD) {
                    break; // every thread is gone
                }
                return Err(e);
            }
            if libc::WIFEXITED(status) || libc::WIFSIGNALED(status) {
                s.traced.remove(&tid);
                s.armed.remove(&tid);
                continue;
            }
            if !libc::WIFSTOPPED(status) {
                continue;
            }
            s.traced.insert(tid);
            s.arm(tid, req);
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
                if let Ok(r) = regs(tid) {
                    on_hit(RawHit { tid, regs: r });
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

    // ---- Code patching for the pointer catcher: every thread stopped for a moment. ----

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

    /// Every thread of a process, ptrace-stopped; dropping it lets them run again and
    /// hands back any signal that arrived meanwhile.
    pub struct Stopped {
        tids: Vec<i32>,
        pending: HashMap<i32, i32>,
    }

    impl Stopped {
        pub fn new(pid: i32) -> io::Result<Self> {
            let mut s = Self {
                tids: Vec::new(),
                pending: HashMap::new(),
            };
            let mut waiting: HashSet<i32> = HashSet::new();
            for tid in threads(pid)? {
                // SAFETY: SEIZE attaches; TRACECLONE makes a thread started now stop too.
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
                        waiting.insert(tid);
                        // SAFETY: INTERRUPT stops a seized thread.
                        let _ = unsafe { ptrace(libc::PTRACE_INTERRUPT, tid, 0, 0) };
                    }
                    Err(e) if e.raw_os_error() == Some(libc::ESRCH) => {}
                    Err(e) => return Err(e),
                }
            }
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while !waiting.is_empty() {
                if std::time::Instant::now() > deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "the game's threads did not stop",
                    ));
                }
                let mut status = 0;
                // SAFETY: waitpid with WNOHANG on our tracees.
                let tid = unsafe { libc::waitpid(-1, &mut status, libc::__WALL | libc::WNOHANG) };
                if tid <= 0 {
                    std::thread::sleep(Duration::from_micros(200));
                    continue;
                }
                if libc::WIFEXITED(status) || libc::WIFSIGNALED(status) {
                    waiting.remove(&tid);
                    s.tids.retain(|&t| t != tid);
                    continue;
                }
                if !libc::WIFSTOPPED(status) {
                    continue;
                }
                let sig = libc::WSTOPSIG(status);
                let event = status >> 16;
                if event == libc::PTRACE_EVENT_CLONE {
                    // The parent stopped at the clone; the child reports its own stop.
                    // SAFETY: GETEVENTMSG gives the new thread's id.
                    let mut child: libc::c_ulong = 0;
                    if unsafe {
                        ptrace(
                            libc::PTRACE_GETEVENTMSG,
                            tid,
                            0,
                            &mut child as *mut _ as usize,
                        )
                    }
                    .is_ok()
                    {
                        let child = child as i32;
                        if !s.tids.contains(&child) {
                            s.tids.push(child);
                            waiting.insert(child);
                        }
                    }
                } else if event == 0 && sig != libc::SIGTRAP {
                    // A signal for the game: keep it for detach.
                    s.pending.insert(tid, sig);
                }
                if !s.tids.contains(&tid) {
                    s.tids.push(tid);
                }
                waiting.remove(&tid);
            }
            Ok(s)
        }

        /// One instruction of `tid`; a signal that interrupts it is kept for detach.
        fn step(&mut self, tid: i32) -> io::Result<()> {
            for _ in 0..8 {
                // SAFETY: SINGLESTEP runs one instruction of a stopped tracee.
                unsafe { ptrace(libc::PTRACE_SINGLESTEP, tid, 0, 0) }?;
                let mut status = 0;
                // SAFETY: wait for that thread's next stop.
                if unsafe { libc::waitpid(tid, &mut status, libc::__WALL) } < 0 {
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
            for tid in self.tids.clone() {
                for _ in 0..256 {
                    let rip = match raw_regs(tid) {
                        Ok(r) => r.rip,
                        Err(_) => break,
                    };
                    if !avoid.iter().any(|&(s, e)| (s..e).contains(&rip)) {
                        break;
                    }
                    self.step(tid)?;
                }
                let rip = raw_regs(tid).map(|r| r.rip).unwrap_or(0);
                if avoid.iter().any(|&(s, e)| (s..e).contains(&rip)) {
                    return Err(io::Error::other(
                        "a game thread stays inside the code being changed",
                    ));
                }
            }
            Ok(())
        }

        /// Runs `mmap(addr, len, RWX, PRIVATE|ANONYMOUS|FIXED_NOREPLACE, -1, 0)` in the
        /// game on its first thread, writing `syscall` over the 2 bytes at its RIP for
        /// the moment. Returns the kernel's result (an address, or -errno).
        pub fn mmap(
            &mut self,
            mem: &dyn crate::memory::Memory,
            addr: u64,
            len: u64,
        ) -> io::Result<i64> {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dr7_encoding() {
        let r = |size, kind| Request {
            address: 0x1000,
            size,
            kind,
        };
        assert_eq!(r(4, Kind::Write).dr7(), 1 | (0b01 << 16) | (0b11 << 18));
        assert_eq!(r(8, Kind::Access).dr7(), 1 | (0b11 << 16) | (0b10 << 18));
        assert_eq!(r(1, Kind::Write).dr7(), 1 | (0b01 << 16));
        assert_eq!(r(2, Kind::Access).dr7(), 1 | (0b11 << 16) | (0b01 << 18));
        assert!(r(3, Kind::Write).check().is_err());
        let mut q = r(4, Kind::Write);
        q.address = 0x1002;
        assert!(q.check().is_err());
    }

    #[test]
    fn hits_group_by_instruction() {
        let req = Request {
            address: 0x5000,
            size: 4,
            kind: Kind::Write,
        };
        // mov [rax], edx at 0x2000, so rip after it is 0x2002.
        let code = [0x89, 0x10];
        let mut regs = Regs {
            rip: 0x2002,
            ..Regs::default()
        };
        regs.gpr[0] = 0x5000;
        let mut h = Hits::default();
        h.add(&RawHit { tid: 1, regs }, &code, &req);
        regs.gpr[2] = 7;
        h.add(&RawHit { tid: 2, regs }, &code, &req);
        assert_eq!((h.total, h.items.len(), h.items[0].count), (2, 1, 2));
        let f = h.items[0].found.as_ref().unwrap();
        assert_eq!((f.start, f.text.as_str()), (0x2000, "mov [rax],edx"));
        assert_eq!(h.items[0].latest.gpr[2], 7);
        assert_eq!(h.items[0].first.gpr[2], 0);
    }
}
