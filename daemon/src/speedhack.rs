//! Speedhack: the game's clocks run faster or slower than real time (Cheat Engine's
//! speedhack). Under Proton the Windows time functions are hooked:
//! each one's first instructions become `jmp stub`, and the stub calls the original
//! through a trampoline (the stolen instructions and a jump back), then scales its result.
//!
//! The math, per hooked function ("line"): `fake = base_fake + (real - base_real) × speed`,
//! speed in Q32.32, the product with a 128-bit `mul`. dowser changes the speed with two
//! memory writes (`speed`, then `gen`); the next call that sees a new `gen` rebases the line
//! under a seqlock, so the clock carries on from where it was and never goes back. `fake`
//! is the same logic in Rust, which the tests hold the stub to.
//!
//! This module is pure: the table, the page layout, the code; `engine/speedhack.rs` finds
//! the functions, maps the pages and patches the game.

use iced_x86::code_asm::*;
use iced_x86::{
    BlockEncoder, BlockEncoderOptions, Code, Decoder, DecoderOptions, FlowControl, Instruction,
    InstructionBlock,
};

use crate::inject::{JMP_LEN, PAGE, Stolen};
use crate::memory::Memory;

/// How a function hands back its time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// 64-bit count written through the pointer in rcx; returns a BOOL (QPC).
    Out64 = 1,
    /// 64-bit count in rax (`GetTickCount64`).
    Ret64 = 2,
    /// 32-bit count in eax, wrapping (`GetTickCount`, `timeGetTime`).
    Ret32 = 3,
}

impl Kind {
    fn from_u8(b: u8) -> Option<Self> {
        [Kind::Out64, Kind::Ret64, Kind::Ret32]
            .into_iter()
            .find(|k| *k as u8 == b)
    }

    /// Whether its count is 64 bits wide (the 32-bit ones wrap).
    pub fn wide(self) -> bool {
        self != Kind::Ret32
    }
}

/// A function the speedhack hooks: where it is exported, how it returns the time, and
/// which clock that is (for the UI).
pub struct Func {
    pub module: &'static str,
    pub export: &'static str,
    pub kind: Kind,
    pub clock: &'static str,
}

const QPC: &str = "performance counter";
const TICKS: &str = "tick count";
const MM: &str = "multimedia time";

/// The Windows time functions, as Proton's Wine exports them. kernel32's are usually
/// thunks or forwarders to kernelbase and ntdll, so several entries land on the same code,
/// which is hooked once. A function whose code calls another one of these is not hooked
/// (its time would be scaled twice): `timeGetTime` over QPC, if Wine builds it so. Only
/// counts change: `QueryPerformanceFrequency` stays. `NtQueryPerformanceCounter` is left
/// out: `RtlQueryPerformanceCounter` falls back to it when the TSC is not usable, and games
/// rarely call it themselves (to measure on the Deck).
pub const TABLE: &[Func] = &[
    Func {
        module: "ntdll.dll",
        export: "RtlQueryPerformanceCounter",
        kind: Kind::Out64,
        clock: QPC,
    },
    Func {
        module: "kernelbase.dll",
        export: "QueryPerformanceCounter",
        kind: Kind::Out64,
        clock: QPC,
    },
    Func {
        module: "kernel32.dll",
        export: "QueryPerformanceCounter",
        kind: Kind::Out64,
        clock: QPC,
    },
    Func {
        module: "kernelbase.dll",
        export: "GetTickCount64",
        kind: Kind::Ret64,
        clock: TICKS,
    },
    Func {
        module: "kernel32.dll",
        export: "GetTickCount64",
        kind: Kind::Ret64,
        clock: TICKS,
    },
    Func {
        module: "kernelbase.dll",
        export: "GetTickCount",
        kind: Kind::Ret32,
        clock: TICKS,
    },
    Func {
        module: "kernel32.dll",
        export: "GetTickCount",
        kind: Kind::Ret32,
        clock: TICKS,
    },
    Func {
        module: "winmm.dll",
        export: "timeGetTime",
        kind: Kind::Ret32,
        clock: MM,
    },
];

/// Slowest and fastest speed.
pub const MIN_SPEED: f64 = 0.1;
pub const MAX_SPEED: f64 = 10.0;
/// 1.0 in Q32.32.
pub const ONE: u64 = 1 << 32;

/// A speed as Q32.32.
pub fn to_q32(speed: f64) -> u64 {
    (speed * ONE as f64).round() as u64
}

pub fn from_q32(q: u64) -> f64 {
    q as f64 / ONE as f64
}

// Every page the speedhack maps starts with the magic and version, and the address of the
// state page: a later attach follows a hook's jump to its page and finds everything there.
pub const MAGIC: [u8; 8] = *b"DOWSPEED";
pub const VERSION: u32 = 1;
const P_VERSION: u64 = 0x08;
/// Number of hooks (state page).
pub const P_COUNT: u64 = 0x0c;
const P_STATE: u64 = 0x10;
/// The wanted speed (Q32.32) and its generation, written by dowser (state page).
pub const SPEED: u64 = 0x20;
pub const GEN: u64 = 0x28;
/// One 128-byte line per hook: 64 bytes the stub reads and writes (a cache line), then a
/// description of the hook for a later attach.
pub const LINES: u64 = 0x40;
pub const LINE: u64 = 0x80;
pub const MAX_HOOKS: usize = 8;
pub const SEQ: u64 = 0x00;
pub const L_GEN: u64 = 0x08;
pub const L_SPEED: u64 = 0x10;
pub const BASE_REAL: u64 = 0x18;
pub const BASE_FAKE: u64 = 0x20;
pub const CALLS: u64 = 0x28;
const D_AT: u64 = 0x40;
const D_STUB: u64 = 0x48;
const D_KIND: u64 = 0x50;
const D_LEN: u64 = 0x51;
const D_STOLEN: u64 = 0x58;
const MAX_STOLEN: usize = 0x20;
/// Where code goes: after the lines on the state page, after the header elsewhere.
pub const STATE_CODE: u64 = LINES + LINE * MAX_HOOKS as u64;
pub const PAGE_CODE: u64 = 0x40;
/// A line's `gen` before its first call: the first call takes real time as it is.
pub const UNSET: u64 = u64::MAX;

/// A page's header: the magic, the version, and the state page's address.
pub fn page_header(state: u64) -> Vec<u8> {
    let mut h = vec![0u8; 0x18];
    h[..8].copy_from_slice(&MAGIC);
    h[P_VERSION as usize..P_VERSION as usize + 4].copy_from_slice(&VERSION.to_le_bytes());
    h[P_STATE as usize..].copy_from_slice(&state.to_le_bytes());
    h
}

/// The state page a speedhack page belongs to, if `page` (page-aligned) is one.
pub fn state_of(mem: &dyn Memory, page: u64) -> Option<u64> {
    let mut h = [0u8; 0x18];
    if mem.read_at(page, &mut h) != h.len() || h[..8] != MAGIC {
        return None;
    }
    let version = u32::from_le_bytes(h[8..12].try_into().unwrap());
    (version == VERSION).then(|| u64::from_le_bytes(h[0x10..0x18].try_into().unwrap()))
}

/// Where line `i` starts on the state page.
pub fn line_at(state: u64, i: usize) -> u64 {
    state + LINES + LINE * i as u64
}

/// A line before its first call: speed 1 and no base.
pub fn line_init() -> Vec<u8> {
    let mut l = vec![0u8; 0x30];
    l[L_GEN as usize..L_GEN as usize + 8].copy_from_slice(&UNSET.to_le_bytes());
    l[L_SPEED as usize..L_SPEED as usize + 8].copy_from_slice(&ONE.to_le_bytes());
    l
}

/// What a later attach needs to take a hook out again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Desc {
    pub at: u64,
    pub stub: u64,
    pub kind: Kind,
    pub stolen: Vec<u8>,
}

impl Desc {
    pub fn bytes(&self) -> Vec<u8> {
        let mut d = vec![0u8; (D_STOLEN - D_AT) as usize + MAX_STOLEN];
        let o = |x: u64| (x - D_AT) as usize;
        d[o(D_AT)..o(D_AT) + 8].copy_from_slice(&self.at.to_le_bytes());
        d[o(D_STUB)..o(D_STUB) + 8].copy_from_slice(&self.stub.to_le_bytes());
        d[o(D_KIND)] = self.kind as u8;
        d[o(D_LEN)] = self.stolen.len() as u8;
        d[o(D_STOLEN)..o(D_STOLEN) + self.stolen.len()].copy_from_slice(&self.stolen);
        d
    }

    /// Line `i`'s description, read from the game.
    pub fn read(mem: &dyn Memory, state: u64, i: usize) -> Option<Self> {
        let mut d = [0u8; (D_STOLEN - D_AT) as usize + MAX_STOLEN];
        let at = line_at(state, i) + D_AT;
        if mem.read_at(at, &mut d) != d.len() {
            return None;
        }
        let o = |x: u64| (x - D_AT) as usize;
        let len = d[o(D_LEN)] as usize;
        if !(JMP_LEN..=MAX_STOLEN).contains(&len) {
            return None;
        }
        Some(Self {
            at: u64::from_le_bytes(d[o(D_AT)..o(D_AT) + 8].try_into().unwrap()),
            stub: u64::from_le_bytes(d[o(D_STUB)..o(D_STUB) + 8].try_into().unwrap()),
            kind: Kind::from_u8(d[o(D_KIND)])?,
            stolen: d[o(D_STOLEN)..o(D_STOLEN) + len].to_vec(),
        })
    }

    /// `jmp stub` and NOPs over the stolen bytes; None when the stub is out of reach.
    pub fn patch(&self) -> Option<Vec<u8>> {
        let rel = i32::try_from(self.stub as i64 - (self.at as i64 + JMP_LEN as i64)).ok()?;
        let mut p = vec![0xe9];
        p.extend_from_slice(&rel.to_le_bytes());
        p.resize(self.stolen.len(), 0x90);
        Some(p)
    }
}

/// The original bytes of a hook, checked to be a function's start that can be moved:
/// `inject::steal`'s refusals, and control flow that leaves within them (a `ret` or a jump
/// before the end), since the bytes after it may be another function's.
pub fn check_stolen(stolen: &Stolen) -> Result<(), String> {
    let ins = stolen.instructions();
    if ins.len() > 1
        && let Some(i) = ins[..ins.len() - 1].iter().find(|i| {
            matches!(
                i.flow_control(),
                FlowControl::Return
                    | FlowControl::UnconditionalBranch
                    | FlowControl::IndirectBranch
            )
        })
    {
        return Err(format!(
            "the function leaves at 0x{:x}, within the 5 bytes a hook needs",
            i.ip()
        ));
    }
    if stolen.bytes().len() > MAX_STOLEN {
        return Err("the first instructions are too long to move".into());
    }
    Ok(())
}

/// The trampoline at `ip`: the stolen instructions (relocated) and a jump back after them.
pub fn trampoline(stolen: &Stolen, at: u64, ip: u64) -> Result<Vec<u8>, String> {
    let end = at + stolen.bytes().len() as u64;
    let mut list = stolen.instructions().to_vec();
    list.push(Instruction::with_branch(Code::Jmp_rel32_64, end).map_err(|e| e.to_string())?);
    Ok(BlockEncoder::encode(
        64,
        InstructionBlock::new(&list, ip),
        BlockEncoderOptions::NONE,
    )
    .map_err(|e| format!("the moved instructions could not be relocated: {e}"))?
    .code_buffer)
}

/// The stub's frame: 32 bytes of home space for the original (Windows x64), then the
/// caller's pointer, the original's return value, the wanted generation and a counter for
/// the second call, and 8 more so the original sees rsp as after a normal call (aligned to
/// 16 plus the return address).
const FRAME: i32 = 0x48;
const SAVED_PTR: i32 = 0x20;
const SAVED_RET: i32 = 0x28;
const SAVED_GEN: i32 = 0x30;
const SCRATCH: i32 = 0x38;

/// The stub at `ip` for a function of `kind` on line `line` of the state page `state`; it
/// calls the original through the trampoline at `tramp`. Windows x64 convention: only
/// volatile registers are used (rax, rcx, rdx, r8 to r11, flags); no SSE register.
pub fn stub(kind: Kind, state: u64, line: usize, tramp: u64, ip: u64) -> Result<Vec<u8>, String> {
    let e = |e: IcedError| e.to_string();
    build_stub(kind, state, line, tramp)
        .map_err(e)?
        .assemble(ip)
        .map_err(e)
}

fn build_stub(kind: Kind, state: u64, line: usize, tramp: u64) -> Result<CodeAssembler, IcedError> {
    let l = (LINES + LINE * line as u64) as i32;
    let f = |o: u64| r11 + (l + o as i32);
    let mut a = CodeAssembler::new(64)?;
    let mut retry = a.create_label();
    let mut rebase = a.create_label();
    let mut spin = a.create_label();
    let mut read_ok = a.create_label();
    let mut rebase_ok = a.create_label();
    let mut fresh = a.create_label();
    let mut store = a.create_label();
    let mut release = a.create_label();
    let mut out = a.create_label();
    let mut done = a.create_label();
    let mut failed = a.create_label();

    a.sub(rsp, FRAME)?;
    if kind == Kind::Out64 {
        a.mov(qword_ptr(rsp + SAVED_PTR), rcx)?;
    }
    a.call(tramp)?;
    // r9: the real reading.
    match kind {
        Kind::Out64 => {
            a.mov(qword_ptr(rsp + SAVED_RET), rax)?;
            // QPC failed (a bad pointer): nothing to scale.
            a.test(eax, eax)?;
            a.jz(failed)?;
            a.mov(r8, qword_ptr(rsp + SAVED_PTR))?;
            a.mov(r9, qword_ptr(r8))?;
        }
        Kind::Ret64 => a.mov(r9, rax)?,
        Kind::Ret32 => a.mov(r9d, eax)?,
    }
    a.mov(r11, state)?;
    // Approximate (no lock): for the UI's calls per second.
    a.inc(qword_ptr(f(CALLS)))?;

    // r10: the wanted generation. A line that applied it is read as a seqlock.
    a.set_label(&mut retry)?;
    a.mov(r10, qword_ptr(r11 + GEN as i32))?;
    a.cmp(r10, qword_ptr(f(L_GEN)))?;
    a.jne(rebase)?;
    a.mov(rcx, qword_ptr(f(SEQ)))?;
    a.test(cl, 1)?;
    a.jnz(spin)?;
    delta(&mut a, kind, &f)?;
    // A reading from before another thread's rebase: the base itself, never less.
    a.jns(read_ok)?;
    a.xor(eax, eax)?;
    a.set_label(&mut read_ok)?;
    a.mul(qword_ptr(f(L_SPEED)))?;
    a.shrd(rax, rdx, 32)?;
    a.add(rax, qword_ptr(f(BASE_FAKE)))?;
    a.cmp(rcx, qword_ptr(f(SEQ)))?;
    a.jne(spin)?;
    a.jmp(out)?;

    // A new generation: claim the line (seq even to odd), rebase it at this reading with
    // the old speed, then take the new speed.
    a.set_label(&mut rebase)?;
    a.mov(rax, qword_ptr(f(SEQ)))?;
    a.test(al, 1)?;
    a.jnz(spin)?;
    a.lea(rcx, qword_ptr(rax + 1))?;
    a.lock().cmpxchg(qword_ptr(f(SEQ)), rcx)?;
    a.jne(retry)?;
    // Another thread rebased it meanwhile.
    a.cmp(r10, qword_ptr(f(L_GEN)))?;
    a.je(release)?;
    // A second reading, taken while the line is claimed: newer than every reading another
    // thread finished with on the old base, so none of them got more than this rebase.
    a.mov(qword_ptr(rsp + SAVED_GEN), r10)?;
    match kind {
        Kind::Out64 => {
            // Kept when QPC fails and writes nothing.
            a.mov(qword_ptr(rsp + SCRATCH), r9)?;
            a.lea(rcx, qword_ptr(rsp + SCRATCH))?;
            a.call(tramp)?;
            a.mov(r9, qword_ptr(rsp + SCRATCH))?;
        }
        Kind::Ret64 => {
            a.call(tramp)?;
            a.mov(r9, rax)?;
        }
        Kind::Ret32 => {
            a.call(tramp)?;
            a.mov(r9d, eax)?;
        }
    }
    // The original may change every volatile register; this thread holds the line (seq
    // odd), so nobody else changed it.
    a.mov(r11, state)?;
    a.mov(r10, qword_ptr(rsp + SAVED_GEN))?;
    a.mov(rcx, qword_ptr(f(SEQ)))?;
    a.cmp(qword_ptr(f(L_GEN)), -1)?;
    a.je(fresh)?;
    delta(&mut a, kind, &f)?;
    a.jns(rebase_ok)?;
    // Older than the base: rebase at the base, so the base never moves back.
    a.xor(eax, eax)?;
    a.mov(r9, qword_ptr(f(BASE_REAL)))?;
    a.set_label(&mut rebase_ok)?;
    a.mul(qword_ptr(f(L_SPEED)))?;
    a.shrd(rax, rdx, 32)?;
    a.add(rax, qword_ptr(f(BASE_FAKE)))?;
    a.jmp(store)?;
    // The line's first call: fake time starts as real time.
    a.set_label(&mut fresh)?;
    a.mov(rax, r9)?;
    a.set_label(&mut store)?;
    a.mov(qword_ptr(f(BASE_REAL)), r9)?;
    a.mov(qword_ptr(f(BASE_FAKE)), rax)?;
    // Read after `gen` (in r10), which dowser writes after it.
    a.mov(rdx, qword_ptr(r11 + SPEED as i32))?;
    a.mov(qword_ptr(f(L_SPEED)), rdx)?;
    a.mov(qword_ptr(f(L_GEN)), r10)?;
    a.inc(rcx)?;
    a.mov(qword_ptr(f(SEQ)), rcx)?;
    a.jmp(out)?;
    a.set_label(&mut release)?;
    a.inc(rcx)?;
    a.mov(qword_ptr(f(SEQ)), rcx)?;
    a.jmp(retry)?;
    a.set_label(&mut spin)?;
    a.pause()?;
    a.jmp(retry)?;

    // rax: the fake time.
    a.set_label(&mut out)?;
    match kind {
        Kind::Out64 => {
            a.mov(r8, qword_ptr(rsp + SAVED_PTR))?;
            a.mov(qword_ptr(r8), rax)?;
            a.mov(rax, qword_ptr(rsp + SAVED_RET))?;
            a.set_label(&mut done)?;
            a.add(rsp, FRAME)?;
            a.ret()?;
            a.set_label(&mut failed)?;
            a.mov(rax, qword_ptr(rsp + SAVED_RET))?;
            a.jmp(done)?;
        }
        Kind::Ret64 => {
            a.add(rsp, FRAME)?;
            a.ret()?;
        }
        Kind::Ret32 => {
            a.mov(eax, eax)?;
            a.add(rsp, FRAME)?;
            a.ret()?;
        }
    }
    Ok(a)
}

/// rax = the reading (r9) less the line's base; SF set when it is older than the base (as a
/// signed 32-bit difference for a 32-bit count, so it wraps).
fn delta(
    a: &mut CodeAssembler,
    kind: Kind,
    f: &dyn Fn(u64) -> AsmMemoryOperand,
) -> Result<(), IcedError> {
    if kind.wide() {
        a.mov(rax, r9)?;
        a.sub(rax, qword_ptr(f(BASE_REAL)))?;
    } else {
        a.mov(eax, r9d)?;
        a.sub(eax, dword_ptr(f(BASE_REAL)))?;
    }
    Ok(())
}

/// One hook's code at `ip`: the trampoline, then the stub (16-byte aligned); the stub's
/// address is what the patch jumps to.
pub struct Built {
    pub bytes: Vec<u8>,
    pub stub: u64,
}

pub fn hook_code(
    stolen: &Stolen,
    at: u64,
    kind: Kind,
    state: u64,
    line: usize,
    ip: u64,
) -> Result<Built, String> {
    let mut bytes = trampoline(stolen, at, ip)?;
    bytes.resize(bytes.len().next_multiple_of(16), 0xcc);
    let stub_at = ip + bytes.len() as u64;
    bytes.extend(stub(kind, state, line, ip, stub_at)?);
    Ok(Built {
        bytes,
        stub: stub_at,
    })
}

/// What a function's code reaches, read from its start: the calls it makes (and tail jumps
/// out of it), and every branch target inside it. Followed through conditional branches,
/// at most `WALK` instructions within 4 KB of the start; a jump table ends a path.
#[derive(Debug, Default)]
pub struct Walk {
    pub calls: Vec<u64>,
    pub branches: Vec<u64>,
}

const WALK: usize = 512;

pub fn walk(mem: &dyn Memory, at: u64) -> Walk {
    let mut code = vec![0u8; PAGE as usize + 16];
    let n = mem.read_at(at, &mut code);
    code.truncate(n);
    let inside = |t: u64| (at..at + PAGE).contains(&t);
    let slot = |a: u64| {
        let mut s = [0u8; 8];
        (mem.read_at(a, &mut s) == 8).then(|| u64::from_le_bytes(s))
    };
    let mut out = Walk::default();
    let mut seen = std::collections::HashSet::new();
    let mut todo = vec![at];
    let mut count = 0;
    while let Some(start) = todo.pop() {
        let mut dec = Decoder::with_ip(64, &code, at, DecoderOptions::NONE);
        if dec.set_position((start - at) as usize).is_err() {
            continue;
        }
        dec.set_ip(start);
        while dec.can_decode() && count < WALK {
            let ins = dec.decode();
            if ins.is_invalid() || !seen.insert(ins.ip()) {
                break;
            }
            count += 1;
            let target = match ins.flow_control() {
                FlowControl::Call
                | FlowControl::UnconditionalBranch
                | FlowControl::ConditionalBranch => Some(ins.near_branch_target()),
                FlowControl::IndirectCall | FlowControl::IndirectBranch
                    if ins.is_ip_rel_memory_operand() =>
                {
                    slot(ins.ip_rel_memory_address())
                }
                _ => None,
            };
            match ins.flow_control() {
                FlowControl::Call | FlowControl::IndirectCall => out.calls.extend(target),
                FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch => {
                    let t = target.expect("near branch");
                    if inside(t) {
                        out.branches.push(t);
                        todo.push(t);
                    } else {
                        out.calls.push(t);
                    }
                    if ins.flow_control() == FlowControl::UnconditionalBranch {
                        break;
                    }
                }
                FlowControl::IndirectBranch => {
                    out.calls.extend(target);
                    break;
                }
                FlowControl::Return | FlowControl::Interrupt | FlowControl::Exception => break,
                _ => {}
            }
        }
    }
    out
}

/// The math in Rust: what the stub computes, call by call. The tests run the stub's own
/// instructions against it.
pub mod fake {
    use super::{ONE, UNSET};

    /// One line of the state page.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Line {
        pub seq: u64,
        pub generation: u64,
        pub speed: u64,
        pub base_real: u64,
        pub base_fake: u64,
        pub calls: u64,
    }

    impl Default for Line {
        fn default() -> Self {
            Self {
                seq: 0,
                generation: UNSET,
                speed: ONE,
                base_real: 0,
                base_fake: 0,
                calls: 0,
            }
        }
    }

    /// `real - base`, or None when the reading is older than the base: 64-bit, or as a
    /// signed 32-bit difference for a 32-bit count (it wraps).
    pub fn delta(real: u64, base: u64, wide: bool) -> Option<u64> {
        if wide {
            let d = real.wrapping_sub(base) as i64;
            (d >= 0).then_some(d as u64)
        } else {
            let d = (real as u32).wrapping_sub(base as u32) as i32;
            (d >= 0).then_some(d as u64)
        }
    }

    /// `d × speed` in Q32.32, the low 64 bits after the shift (the stub's `mul`, `shrd`).
    pub fn scaled(d: u64, speed: u64) -> u64 {
        ((d as u128 * speed as u128) >> 32) as u64
    }

    impl Line {
        /// One call with real reading `real`, while dowser wants `speed` at generation
        /// `gen`: the fake time it returns (64 bits; a 32-bit count keeps the low half).
        pub fn call(&mut self, real: u64, speed: u64, generation: u64, wide: bool) -> u64 {
            self.calls += 1;
            if self.generation == generation {
                let d = delta(real, self.base_real, wide).unwrap_or(0);
                return self.base_fake.wrapping_add(scaled(d, self.speed));
            }
            let (real, fake) = if self.generation == UNSET {
                (real, real)
            } else {
                match delta(real, self.base_real, wide) {
                    Some(d) => (real, self.base_fake.wrapping_add(scaled(d, self.speed))),
                    None => (self.base_real, self.base_fake),
                }
            };
            self.base_real = real;
            self.base_fake = fake;
            self.speed = speed;
            self.generation = generation;
            self.seq += 2;
            fake
        }

        /// Whether taking the hook out now would turn the clock back: the fake time was
        /// ahead of real time at the last rebase, or runs faster since.
        pub fn ahead(&self, wide: bool) -> bool {
            if self.generation == UNSET {
                return false;
            }
            let offset = if wide {
                self.base_fake.wrapping_sub(self.base_real) as i64
            } else {
                self.base_fake.wrapping_sub(self.base_real) as u32 as i32 as i64
            };
            offset > 0 || self.speed > ONE
        }
    }

    /// Line `i` as the stub left it in `page` (the state page's bytes).
    pub fn read(page: &[u8], at: usize) -> Line {
        let q = |o: u64| {
            u64::from_le_bytes(
                page[at + o as usize..at + o as usize + 8]
                    .try_into()
                    .unwrap(),
            )
        };
        Line {
            seq: q(super::SEQ),
            generation: q(super::L_GEN),
            speed: q(super::L_SPEED),
            base_real: q(super::BASE_REAL),
            base_fake: q(super::BASE_FAKE),
            calls: q(super::CALLS),
        }
    }
}

#[cfg(test)]
mod emu;

#[cfg(test)]
mod tests;
