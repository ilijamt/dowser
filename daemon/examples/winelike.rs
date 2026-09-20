//! A target that behaves like a game under Wine/Proton toward ptrace, for checking pointer
//! catchers and Auto Assembler scripts on the Deck (`e2e/deck-scripts.sh`). Catchers
//! crashed a Proton game through syscall user dispatch, signals arriving around a step,
//! and threads starting while every thread was stopped; this reproduces those three,
//! without a game:
//!
//! - hot threads with syscall user dispatch on, as Wine sets it for Windows code: the
//!   selector is BLOCK while they run, so a system call dowser injects on one of them
//!   raises SIGSYS unless dowser switches dispatch off for it
//!   (`PTRACE_SET_SYSCALL_USER_DISPATCH_CONFIG`). There is no SIGSYS handler, so such a
//!   miss kills the target, which is the failure to see;
//! - a SIGUSR1 storm on the hot threads (`tgkill`, thousands a second), as Wine uses
//!   signals for its own exception handling;
//! - threads starting and ending all the time.
//!
//! Each hot thread calls `bump` in a loop; its first instructions are the hook point
//! (`bump=0x...` at start). Every second it prints the totals; a stall or a death shows
//! there. Runs until killed. Linux only: `make deck-targets` builds it for x86-64; on
//! arm64, which has no syscall user dispatch, `--no-dispatch` runs the rest (to check it
//! in Docker). `cargo build --example winelike` elsewhere builds a stub that says so.

#[cfg(target_os = "linux")]
fn main() {
    linux::main();
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("winelike runs on Linux only");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
mod linux {
    use std::cell::Cell;
    use std::io::Write;
    use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
    use std::time::Duration;

    const HOT_THREADS: usize = 4;
    /// Pause between two rounds of signals (one per hot thread).
    const STORM_PAUSE: Duration = Duration::from_micros(200);

    // linux/prctl.h; not every libc crate version has them.
    const PR_SET_SYSCALL_USER_DISPATCH: libc::c_int = 59;
    const PR_SYS_DISPATCH_ON: libc::c_ulong = 1;
    const SYSCALL_DISPATCH_FILTER_ALLOW: u8 = 0;
    const SYSCALL_DISPATCH_FILTER_BLOCK: u8 = 1;

    thread_local! {
        /// The selector the kernel reads on every system call of this thread.
        static SELECTOR: Cell<u8> = const { Cell::new(SYSCALL_DISPATCH_FILTER_ALLOW) };
    }

    static TIDS: [AtomicI32; HOT_THREADS] = [const { AtomicI32::new(0) }; HOT_THREADS];
    static COUNTS: [AtomicU64; HOT_THREADS] = [const { AtomicU64::new(0) }; HOT_THREADS];
    static SIGNALS: AtomicU64 = AtomicU64::new(0);
    static SPAWNED: AtomicU64 = AtomicU64::new(0);

    /// The hook point: a load, an add and a store. Written out because the compiler folds
    /// them into `inc qword ptr [rdi]; ret`, 4 bytes, too short for a 5-byte jump; here
    /// the first two instructions are 7 bytes and no branch.
    #[cfg(target_arch = "x86_64")]
    #[unsafe(naked)]
    extern "C" fn bump(p: *mut u64) {
        std::arch::naked_asm!(
            "mov rax, qword ptr [rdi]",
            "add rax, 1",
            "mov qword ptr [rdi], rax",
            "ret",
        )
    }

    #[cfg(not(target_arch = "x86_64"))]
    #[inline(never)]
    extern "C" fn bump(p: *mut u64) {
        // SAFETY: `p` is one of COUNTS, only ever written by its own hot thread here (and
        // by whatever a script adds to this function).
        unsafe { p.write_volatile(p.read_volatile().wrapping_add(1)) }
    }

    /// Wine's handlers switch the selector to ALLOW first thing: on x86-64 the kernel has
    /// no vDSO sigreturn to let through, so `rt_sigreturn` (libc's restorer) would raise
    /// SIGSYS while the interrupted code had BLOCK. The hot loop sets BLOCK again on its
    /// next iteration.
    extern "C" fn on_usr1(_: libc::c_int) {
        SELECTOR.with(|s| s.set(SYSCALL_DISPATCH_FILTER_ALLOW));
        SIGNALS.fetch_add(1, Ordering::Relaxed);
    }

    fn hot(i: usize, dispatch: bool) {
        // SAFETY: gettid has no arguments.
        TIDS[i].store(unsafe { libc::gettid() }, Ordering::SeqCst);
        let sel = SELECTOR.with(|s| s.as_ptr());
        if !dispatch {
            loop {
                bump(COUNTS[i].as_ptr());
            }
        }
        // SAFETY: `sel` is this thread's selector, alive as long as the thread; offset and
        // length 0 exempt no code, as Wine does.
        let r = unsafe {
            libc::prctl(
                PR_SET_SYSCALL_USER_DISPATCH,
                PR_SYS_DISPATCH_ON,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
                sel,
            )
        };
        if r != 0 {
            eprintln!(
                "syscall user dispatch: {} (needs Linux 5.11+ on x86-64; --no-dispatch runs without)",
                std::io::Error::last_os_error()
            );
            std::process::exit(2);
        }
        let p = COUNTS[i].as_ptr();
        // No system call from here on: with BLOCK set each one would raise SIGSYS.
        loop {
            // SAFETY: a plain byte store to this thread's selector.
            unsafe { sel.write_volatile(SYSCALL_DISPATCH_FILTER_BLOCK) };
            bump(p);
        }
    }

    fn storm() {
        // SAFETY: getpid has no arguments.
        let pid = unsafe { libc::getpid() };
        loop {
            for t in &TIDS {
                let tid = t.load(Ordering::Relaxed);
                if tid != 0 {
                    // SAFETY: tgkill with integer arguments; the tid is one of our threads.
                    unsafe { libc::syscall(libc::SYS_tgkill, pid, tid, libc::SIGUSR1) };
                }
            }
            std::thread::sleep(STORM_PAUSE);
        }
    }

    fn spawner() {
        loop {
            let t = std::thread::spawn(|| {
                let mut n = 0u64;
                for _ in 0..1000 {
                    bump(&mut n);
                }
                n
            });
            let _ = t.join();
            SPAWNED.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn main() {
        // Only for checking the rest where the kernel has no syscall user dispatch (arm64).
        let dispatch = !std::env::args().any(|a| a == "--no-dispatch");
        // SAFETY: prctl with integer arguments (as examples/target.rs).
        unsafe { libc::prctl(libc::PR_SET_PTRACER, libc::PR_SET_PTRACER_ANY, 0, 0, 0) };
        // SAFETY: a handler that touches only a thread-local byte and an atomic; installed
        // before any hot thread starts, so no SIGUSR1 meets the default action.
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = on_usr1 as *const () as libc::sighandler_t;
            sa.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut sa.sa_mask);
            libc::sigaction(libc::SIGUSR1, &sa, std::ptr::null_mut());
        }

        let mut out = std::io::stdout();
        writeln!(out, "pid={}", std::process::id()).unwrap();
        writeln!(out, "bump={:#x}", bump as *const () as usize).unwrap();
        out.flush().unwrap();

        for i in 0..HOT_THREADS {
            std::thread::spawn(move || hot(i, dispatch));
        }
        std::thread::spawn(storm);
        std::thread::spawn(spawner);

        loop {
            std::thread::sleep(Duration::from_secs(1));
            let bumps: u64 = COUNTS.iter().map(|c| c.load(Ordering::Relaxed)).sum();
            writeln!(
                out,
                "bumps={bumps} signals={} threads={}",
                SIGNALS.load(Ordering::Relaxed),
                SPAWNED.load(Ordering::Relaxed)
            )
            .unwrap();
            out.flush().unwrap();
        }
    }
}
