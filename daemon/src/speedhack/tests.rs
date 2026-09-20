use super::emu::{Cpu, Mem, RAX};
use super::fake::Line;
use super::*;
use crate::inject::steal;
use iced_x86::{Formatter, IntelFormatter};

const STATE: u64 = 0x7000_0000;
const AT: u64 = 0x6000_1000;
const STACKS: u64 = 0x10_0000;
const STACK: u64 = 0x1000;
const OUT: u64 = 0x20_0000;

fn text(code: &[u8], ip: u64) -> Vec<String> {
    let mut dec = Decoder::with_ip(64, code, ip, DecoderOptions::NONE);
    let mut f = IntelFormatter::new();
    let mut out = Vec::new();
    while dec.can_decode() {
        let mut s = String::new();
        f.format(&dec.decode(), &mut s);
        out.push(s);
    }
    out
}

/// `mov eax,[7FFE0320h]` (7 bytes) then `ret`: GetTickCount's shape.
const TICKS_CODE: [u8; 8] = [0x8b, 0x04, 0x25, 0x20, 0x03, 0xfe, 0x7f, 0xc3];

#[test]
fn speeds_in_q32() {
    assert_eq!(to_q32(1.0), ONE);
    assert_eq!(to_q32(0.5), ONE / 2);
    assert_eq!(from_q32(to_q32(2.5)), 2.5);
    assert_eq!(to_q32(0.1), 429_496_730);
}

#[test]
fn the_model_never_goes_back() {
    let mut l = Line::default();
    // The first call starts at real time.
    assert_eq!(l.call(1000, ONE, 1, true), 1000);
    assert_eq!(l.call(1100, ONE, 1, true), 1100);
    // Twice as fast from 1100 on.
    assert_eq!(l.call(1200, 2 * ONE, 2, true), 1200);
    assert_eq!(l.call(1300, 2 * ONE, 2, true), 1400);
    // A reading from before that rebase returns the base, not less.
    assert_eq!(l.call(1150, 2 * ONE, 2, true), 1200);
    // Half speed: carries on from 1400.
    assert_eq!(l.call(1300, ONE / 2, 3, true), 1400);
    assert_eq!(l.call(1500, ONE / 2, 3, true), 1500);
    assert!(l.ahead(true), "fake 1500 at real 1500 + offset");
    // A rebase at an older reading keeps the base where it was.
    let base = (l.base_real, l.base_fake);
    l.call(1000, ONE, 4, true);
    assert_eq!((l.base_real, l.base_fake), base);
    assert_eq!(l.calls, 8);
}

#[test]
fn the_model_wraps_32_bit_counts() {
    let mut l = Line::default();
    let near = u32::MAX as u64 - 99;
    assert_eq!(l.call(near, ONE, 1, false) as u32, near as u32);
    l.call(near, 2 * ONE, 2, false);
    // 200 ms later the count wrapped; the fake one runs 400 ms on, wrapped too.
    assert_eq!(
        l.call(100, 2 * ONE, 2, false) as u32,
        (near as u32).wrapping_add(400)
    );
    // Slower than real time: behind, so taking the hook out is safe.
    let mut slow = Line::default();
    slow.call(5000, ONE, 1, false);
    slow.call(5000, ONE / 2, 2, false);
    slow.call(7000, ONE, 3, false);
    assert!(!slow.ahead(false));
    assert!(!Line::default().ahead(true));
}

#[test]
fn trampoline_runs_the_stolen_instructions_then_jumps_back() {
    let stolen = steal(&TICKS_CODE, AT).unwrap();
    check_stolen(&stolen).unwrap();
    let tramp = trampoline(&stolen, AT, STATE + 0x500).unwrap();
    assert_eq!(
        text(&tramp, STATE + 0x500),
        [
            "mov eax,[7FFE0320h]".to_string(),
            format!("jmp {:016X}h", AT + 7)
        ]
    );
    // A function that returns within the 5 bytes: the next bytes are not its own.
    let short = steal(&[0x31, 0xc0, 0xc3, 0x90, 0x90, 0x90], AT).unwrap();
    assert!(check_stolen(&short).is_err());
}

#[test]
fn stub_shape() {
    let stolen = steal(&TICKS_CODE, AT).unwrap();
    for kind in [Kind::Out64, Kind::Ret64, Kind::Ret32] {
        let ip = STATE + STATE_CODE;
        let b = hook_code(&stolen, AT, kind, STATE, 2, ip).unwrap();
        assert_eq!(b.stub % 16, 0);
        let t = text(&b.bytes[(b.stub - ip) as usize..], b.stub);
        assert_eq!(t[0], "sub rsp,48h");
        assert!(t.contains(&format!("call {ip:016X}h")), "{t:#?}");
        assert!(t.contains(&format!("mov r11,{STATE:X}h")), "{t:#?}");
        assert!(t.iter().any(|l| l.starts_with("lock cmpxchg")), "{t:#?}");
        assert!(t.contains(&"shrd rax,rdx,20h".to_string()), "{t:#?}");
        // Line 2's speed, at 0x40 + 2 × 0x80 + 0x10.
        assert!(
            t.contains(&"mul qword ptr [r11+150h]".to_string()),
            "{t:#?}"
        );
        assert!(
            ["ret", "jmp short"]
                .iter()
                .any(|e| t.last().unwrap().starts_with(e)),
            "{t:#?}"
        );
        // No callee-saved or SSE register is written.
        for l in &t {
            for r in [
                "rbx", "rbp", "rsi", "rdi", "r12", "r13", "r14", "r15", "xmm",
            ] {
                assert!(!l.contains(r), "{l}");
            }
        }
    }
}

/// The state page with its header, `n` unset lines and the stub of each kind on line `i`.
struct Rig {
    mem: Mem,
    code: Vec<u8>,
    code_at: u64,
    stubs: Vec<(Kind, u64)>,
}

impl Rig {
    fn new(kinds: &[Kind]) -> Self {
        let stolen = steal(&TICKS_CODE, AT).unwrap();
        let mut page = vec![0u8; PAGE as usize];
        page[..0x18].copy_from_slice(&page_header(STATE));
        page[GEN as usize..GEN as usize + 8].copy_from_slice(&1u64.to_le_bytes());
        page[SPEED as usize..SPEED as usize + 8].copy_from_slice(&ONE.to_le_bytes());
        let code_at = STATE + STATE_CODE;
        let mut code = Vec::new();
        let mut stubs = Vec::new();
        for (i, &kind) in kinds.iter().enumerate() {
            let l = (LINES + LINE * i as u64) as usize;
            page[l..l + 0x30].copy_from_slice(&line_init());
            let ip = code_at + code.len() as u64;
            let b = hook_code(&stolen, AT, kind, STATE, i, ip).unwrap();
            stubs.push((kind, b.stub));
            code.extend(b.bytes);
        }
        let o = STATE_CODE as usize;
        page[o..o + code.len()].copy_from_slice(&code);
        let mut mem = Mem::default();
        mem.map(STATE, page);
        mem.map(STACKS, vec![0; 16 * STACK as usize]);
        mem.map(OUT, vec![0; 16 * 8]);
        Self {
            mem,
            code,
            code_at,
            stubs,
        }
    }

    fn set_speed(&mut self, speed: u64) {
        let g = self.mem.read(STATE + GEN, 8);
        self.mem.write(STATE + SPEED, 8, speed);
        self.mem.write(STATE + GEN, 8, g + 1);
    }

    fn generation(&mut self) -> u64 {
        self.mem.read(STATE + GEN, 8)
    }

    fn line(&mut self, i: usize) -> Line {
        let b = self.mem.bytes(STATE, PAGE as usize);
        fake::read(&b, (LINES + LINE * i as u64) as usize)
    }

    /// Starts a call of hook `i` on thread `t` (its own stack and output slot).
    fn start(&mut self, i: usize, t: usize) -> Cpu {
        Cpu::call(
            &mut self.mem,
            self.stubs[i].1,
            STACKS + STACK * (t as u64 + 1),
            OUT + 8 * t as u64,
        )
    }

    /// Plays the original: the time `now` in the kind's way.
    fn original(kind: Kind, now: u64) -> impl FnMut(&mut Cpu, &mut Mem) {
        move |cpu, mem| match kind {
            Kind::Out64 => {
                mem.write(cpu.regs[1], 8, now);
                cpu.regs[RAX] = 1;
            }
            Kind::Ret64 => cpu.regs[RAX] = now,
            // Only eax is the result; the upper half is left as garbage.
            Kind::Ret32 => cpu.regs[RAX] = 0xffff_ffff_0000_0000 | (now & 0xffff_ffff),
        }
    }

    /// What a finished call returned, checking the registers it had to keep.
    fn result(&mut self, cpu: &Cpu, i: usize, t: usize) -> u64 {
        for r in [3, 5, 6, 7, 12, 13, 14, 15] {
            assert_eq!(cpu.regs[r], 0x5a5a_5a5a_5a5a_5a5a, "register {r} changed");
        }
        assert_eq!(cpu.regs[emu::RSP], STACKS + STACK * (t as u64 + 1));
        match self.stubs[i].0 {
            Kind::Out64 => {
                assert_eq!(cpu.regs[RAX], 1, "QPC's return value is kept");
                self.mem.read(OUT + 8 * t as u64, 8)
            }
            Kind::Ret64 => cpu.regs[RAX],
            Kind::Ret32 => {
                assert_eq!(cpu.regs[RAX] >> 32, 0);
                cpu.regs[RAX]
            }
        }
    }

    /// One whole call of hook `i` on thread 0 with the clock at `now`.
    fn run(&mut self, i: usize, now: u64) -> u64 {
        let mut cpu = self.start(i, 0);
        let mut orig = Self::original(self.stubs[i].0, now);
        while !cpu.done {
            cpu.step(&mut self.mem, &self.code, self.code_at, &mut orig);
        }
        self.result(&cpu, i, 0)
    }
}

#[test]
fn the_stub_computes_what_the_model_does() {
    let kinds = [Kind::Out64, Kind::Ret64, Kind::Ret32];
    let mut rig = Rig::new(&kinds);
    let mut models = [Line::default(); 3];
    let speeds = [
        ONE,
        2 * ONE,
        ONE / 2,
        to_q32(0.1),
        to_q32(10.0),
        to_q32(1.37),
        ONE,
    ];
    let mut now = 5_000_000u64;
    let mut step = 0u64;
    for &speed in &speeds {
        rig.set_speed(speed);
        for _ in 0..5 {
            for (i, &kind) in kinds.iter().enumerate() {
                step += 1;
                // Mostly forward, now and then a reading older than the last one.
                now = if step.is_multiple_of(7) {
                    now - 300
                } else {
                    now + 1000 + step * 13
                };
                let generation = rig.generation();
                let want = models[i].call(now, speed, generation, kind.wide());
                let got = rig.run(i, now);
                let want = if kind.wide() {
                    want
                } else {
                    want & 0xffff_ffff
                };
                assert_eq!(got, want, "{kind:?} at {now}, speed {speed:x}");
                assert_eq!(rig.line(i), models[i], "{kind:?} line");
            }
        }
    }
}

#[test]
fn the_32_bit_stub_wraps() {
    let mut rig = Rig::new(&[Kind::Ret32]);
    let mut model = Line::default();
    let mut now = u32::MAX as u64 - 5000;
    rig.set_speed(3 * ONE);
    for _ in 0..12 {
        let want = model.call(now & 0xffff_ffff, 3 * ONE, rig.generation(), false) & 0xffff_ffff;
        assert_eq!(rig.run(0, now), want);
        now += 997;
    }
}

/// Threads interleaved one instruction at a time while dowser changes the speed: no call
/// returns less than a call that had returned before it began, whatever the schedule.
#[test]
fn threads_never_see_time_go_back() {
    for kind in [Kind::Out64, Kind::Ret64, Kind::Ret32] {
        for seed in 1..=12u64 {
            interleave(kind, seed);
        }
    }
}

fn interleave(kind: Kind, seed: u64) {
    const THREADS: usize = 4;
    let mut rig = Rig::new(&[kind]);
    let mut rng = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut next = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    let speeds = [ONE / 2, 3 * ONE, to_q32(0.1), to_q32(7.5), ONE];
    // (started, returned, value) of every call.
    let mut calls: Vec<(u64, u64, u64)> = Vec::new();
    let mut threads: Vec<(Cpu, u64)> = (0..THREADS).map(|t| (rig.start(0, t), 0)).collect();
    // A half-written speed change: `speed` written, `gen` not yet.
    let mut pending = None;
    for clock in 0..40_000u64 {
        // Real time moves on with every instruction any thread runs.
        let now = 1_000_000 + clock * 3;
        if let Some(s) = pending.take() {
            let g = rig.generation();
            rig.mem.write(STATE + GEN, 8, g + 1);
            let _ = s;
        } else if next() % 500 == 0 {
            let s = speeds[(next() % speeds.len() as u64) as usize];
            rig.mem.write(STATE + SPEED, 8, s);
            pending = Some(s);
        }
        let t = (next() % THREADS as u64) as usize;
        let (cpu, started) = &mut threads[t];
        let mut orig = Rig::original(kind, now);
        cpu.step(&mut rig.mem, &rig.code, rig.code_at, &mut orig);
        if cpu.done {
            let started = *started;
            let cpu = std::mem::replace(cpu, rig.start(0, t));
            let v = rig.result(&cpu, 0, t);
            calls.push((started, clock, v));
            threads[t].1 = clock + 1;
        }
    }
    assert!(
        calls.len() > 400,
        "{kind:?} seed {seed}: {} calls",
        calls.len()
    );
    let mut by_return = calls.clone();
    by_return.sort_by_key(|c| c.1);
    for &(started, _, v) in &calls {
        let before = by_return
            .iter()
            .take_while(|c| c.1 < started)
            .map(|c| c.2)
            .max();
        if let Some(m) = before {
            assert!(v >= m, "{kind:?} seed {seed}: {v} after {m}");
        }
    }
    // Every finished call was counted; those still running may be too.
    let counted = rig.line(0).calls;
    let done = calls.len() as u64;
    assert!(
        (done..=done + THREADS as u64).contains(&counted),
        "{counted} for {done}"
    );
}
