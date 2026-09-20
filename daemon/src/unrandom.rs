//! Unrandomizer: a game's random number functions made to return a chosen value (see
//! `docs/dev/code-injection.md`). A hooked function is replaced, not wrapped: its first bytes become
//! `jmp stub`, and the stub works out the result from the arguments and returns to the
//! caller, so the original body never runs.
//!
//! Each hook has a page of its own: the value setting, a counter for Count up and a call
//! count, then the stub. Changing the value is a write to the page (no ptrace stop); the
//! next call reads it.

use iced_x86::{
    BlockEncoder, BlockEncoderOptions, Code, Instruction, InstructionBlock, MemoryOperand, Register,
};
use serde::{Deserialize, Serialize};

use crate::modules::Format;

/// What a target function computes from its arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// `int f(int min, int max)`: [min, max), min when max ≤ min.
    IntRange,
    /// `float f(float min, float max)`: [min, max], both ends included.
    FloatRange,
    /// `float f()`: [0, 1].
    Unit,
    /// `int f(this)`: [0, int.MaxValue), as `System.Random.InternalSample`.
    Sample,
}

/// Where the arguments are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conv {
    /// Windows x64 (a game under Proton): integers in rcx, rdx, floats in xmm0, xmm1.
    Win64,
    /// System V (native Linux): integers in rdi, rsi, floats in xmm0, xmm1.
    SysV,
}

impl Conv {
    pub fn of(format: Format) -> Self {
        match format {
            Format::Pe => Conv::Win64,
            Format::Elf => Conv::SysV,
        }
    }
}

/// Where a target comes from: its `kind` in the API. The C runtime's `rand` (`crt`) is
/// planned once exports can be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// An IL2CPP method, found by class, name and parameter types.
    Unity,
}

/// A function the unrandomizer can hook.
#[derive(Debug)]
pub struct Target {
    /// Stable, for the API: `Class::method(parameter types)`.
    pub id: &'static str,
    pub source: Source,
    /// As the UI names it.
    pub name: &'static str,
    /// What it returns, for the UI.
    pub range: &'static str,
    /// `Namespace.Name`.
    pub class: &'static str,
    pub method: &'static str,
    /// C# type names, as `Il2cpp::type_of` gives them.
    pub params: &'static [&'static str],
    /// An instance method (`this` first); never read by the stubs.
    pub instance: bool,
    pub shape: Shape,
}

/// Every target, in the order the UI lists them. IL2CPP compiles each method to a function
/// whose arguments are the C# ones (after `this` for an instance method), then a
/// `const MethodInfo*`, which the stubs ignore.
pub const TARGETS: [Target; 5] = [
    Target {
        id: "UnityEngine.Random::Range(int,int)",
        source: Source::Unity,
        name: "Random.Range(int, int)",
        range: "an int in [min, max)",
        class: "UnityEngine.Random",
        method: "Range",
        params: &["int", "int"],
        instance: false,
        shape: Shape::IntRange,
    },
    // `Range(int, int)` calls it, so it also covers callers that inlined `Range`.
    Target {
        id: "UnityEngine.Random::RandomRangeInt(int,int)",
        source: Source::Unity,
        name: "Random.RandomRangeInt(int, int)",
        range: "an int in [min, max)",
        class: "UnityEngine.Random",
        method: "RandomRangeInt",
        params: &["int", "int"],
        instance: false,
        shape: Shape::IntRange,
    },
    Target {
        id: "UnityEngine.Random::Range(float,float)",
        source: Source::Unity,
        name: "Random.Range(float, float)",
        range: "a float in [min, max]",
        class: "UnityEngine.Random",
        method: "Range",
        params: &["float", "float"],
        instance: false,
        shape: Shape::FloatRange,
    },
    Target {
        id: "UnityEngine.Random::get_value()",
        source: Source::Unity,
        name: "Random.value",
        range: "a float in [0, 1]",
        class: "UnityEngine.Random",
        method: "get_value",
        params: &[],
        instance: false,
        shape: Shape::Unit,
    },
    // `Next`, `NextDouble` and `NextBytes` draw from it (most through `Sample`).
    Target {
        id: "System.Random::InternalSample()",
        source: Source::Unity,
        name: "System.Random (InternalSample)",
        range: "an int in [0, int.MaxValue)",
        class: "System.Random",
        method: "InternalSample",
        params: &[],
        instance: true,
        shape: Shape::Sample,
    },
];

pub fn target(id: &str) -> Option<&'static Target> {
    TARGETS.iter().find(|t| t.id == id)
}

/// How the value is chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// A fixed position in each call's range.
    #[default]
    Fraction,
    /// Each call the next value, wrapping (Cheat Engine's incremental value).
    Count,
}

/// The value every hook returns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Setting {
    pub mode: Mode,
    /// 0 (lowest) to 1 (highest).
    pub fraction: f64,
}

impl Setting {
    pub fn check(&self) -> Result<(), String> {
        if !(0.0..=1.0).contains(&self.fraction) {
            return Err("the fraction is from 0 (lowest) to 1 (highest)".into());
        }
        Ok(())
    }

    /// The fraction in Q0.32, at most 0xffff_ffff: 1 then gives max − 1 of an int range.
    pub fn q(&self) -> u32 {
        (self.fraction * 4_294_967_296.0)
            .round()
            .clamp(0.0, u32::MAX as f64) as u32
    }

    /// What the page holds at `CONFIG`: q, the fraction as a float, the mode.
    pub fn config(&self) -> [u8; CONFIG_LEN] {
        let mut b = [0u8; CONFIG_LEN];
        b[0..4].copy_from_slice(&self.q().to_le_bytes());
        b[4..8].copy_from_slice(&(self.fraction as f32).to_le_bytes());
        b[8..12].copy_from_slice(&u32::from(self.mode == Mode::Count).to_le_bytes());
        b
    }
}

/// Count up for a float result steps through this many evenly spaced positions.
pub const FLOAT_STEPS: u32 = 16;

/// An int range's result for call number `n` (counted from 0), as the stub computes it.
pub fn int_value(min: i32, max: i32, s: &Setting, n: u64) -> i32 {
    if max <= min {
        return min;
    }
    let range = max.wrapping_sub(min) as u32 as u64;
    let off = match s.mode {
        Mode::Fraction => (s.q() as u64 * range) >> 32,
        Mode::Count => n % range,
    };
    min.wrapping_add(off as i32)
}

/// A float range's result for call number `n`, in the stub's float operations and order.
pub fn float_value(min: f32, max: f32, s: &Setting, n: u64) -> f32 {
    let f = match s.mode {
        Mode::Fraction => s.fraction as f32,
        Mode::Count => (n as u32 & (FLOAT_STEPS - 1)) as f32 * (1.0 / FLOAT_STEPS as f32),
    };
    min + (max - min) * f
}

/// `Sample`'s result: an int range of [0, int.MaxValue).
pub fn sample_value(s: &Setting, n: u64) -> i32 {
    int_value(0, i32::MAX, s, n)
}

// The page: the setting, constants, the counters, then the stub.
/// q (u32), the fraction (f32), the mode (u32: 1 counts).
pub const CONFIG: u64 = 0x00;
pub const CONFIG_LEN: usize = 12;
const Q: u64 = 0x00;
const FRACTION: u64 = 0x04;
const MODE: u64 = 0x08;
/// 1.0f, the top of `Unit`'s range.
const ONE: u64 = 0x0c;
/// 1 / FLOAT_STEPS as a float.
const STEP: u64 = 0x10;
/// Count up's counter (u64, `lock xadd`).
pub const COUNTER: u64 = 0x18;
/// Calls since the hook went in (u64, a plain `inc`: approximate across threads).
pub const CALLS: u64 = 0x20;
pub const STUB: u64 = 0x40;

/// The page's first `STUB` bytes for `s`.
pub fn header(s: &Setting) -> Vec<u8> {
    let mut b = vec![0u8; STUB as usize];
    b[..CONFIG_LEN].copy_from_slice(&s.config());
    b[ONE as usize..ONE as usize + 4].copy_from_slice(&1.0f32.to_le_bytes());
    b[STEP as usize..STEP as usize + 4].copy_from_slice(&(1.0 / FLOAT_STEPS as f32).to_le_bytes());
    b
}

/// `[page + off]`, RIP-relative once encoded.
fn at(page: u64, off: u64) -> MemoryOperand {
    MemoryOperand::with_base_displ(Register::RIP, (page + off) as i64)
}

/// Branch targets inside the stub are matched by IP; these sit far from any real one.
fn label(page: u64, n: u64) -> u64 {
    page + crate::inject::PAGE / 2 + n
}

fn labeled(mut i: Instruction, ip: u64) -> Instruction {
    i.set_ip(ip);
    i
}

/// The stub for `shape` under `conv`, to sit at `page + STUB`.
pub fn stub(shape: Shape, conv: Conv, page: u64) -> Result<Vec<u8>, String> {
    use Code as C;
    use Register as R;
    let e = |e: iced_x86::IcedError| e.to_string();
    let mut list = vec![Instruction::with1(C::Inc_rm64, at(page, CALLS)).map_err(e)?];
    let count = |list: &mut Vec<Instruction>| -> Result<(), String> {
        let mut xadd =
            Instruction::with2(C::Xadd_rm64_r64, at(page, COUNTER), R::RAX).map_err(e)?;
        xadd.set_has_lock_prefix(true);
        list.push(Instruction::with2(C::Mov_r32_imm32, R::EAX, 1u32).map_err(e)?);
        list.push(xadd);
        Ok(())
    };
    match shape {
        Shape::IntRange | Shape::Sample => {
            let (done, add, counting) = (label(page, 0), label(page, 1), label(page, 2));
            // min in r10d, max in r11d: volatile in both conventions, and no argument.
            match (shape, conv) {
                (Shape::Sample, _) => {
                    list.push(Instruction::with2(C::Xor_r32_rm32, R::R10D, R::R10D).map_err(e)?);
                    list.push(
                        Instruction::with2(C::Mov_r32_imm32, R::R11D, i32::MAX as u32)
                            .map_err(e)?,
                    );
                }
                (_, Conv::Win64) => {
                    list.push(Instruction::with2(C::Mov_r32_rm32, R::R10D, R::ECX).map_err(e)?);
                    list.push(Instruction::with2(C::Mov_r32_rm32, R::R11D, R::EDX).map_err(e)?);
                }
                (_, Conv::SysV) => {
                    list.push(Instruction::with2(C::Mov_r32_rm32, R::R10D, R::EDI).map_err(e)?);
                    list.push(Instruction::with2(C::Mov_r32_rm32, R::R11D, R::ESI).map_err(e)?);
                }
            }
            list.extend([
                Instruction::with2(C::Mov_r32_rm32, R::EAX, R::R10D).map_err(e)?,
                Instruction::with2(C::Cmp_r32_rm32, R::R11D, R::R10D).map_err(e)?,
                // Signed: max ≤ min gives min.
                Instruction::with_branch(C::Jle_rel32_64, done).map_err(e)?,
                // The range fits 32 bits unsigned, and writing r11d clears the top half.
                Instruction::with2(C::Sub_r32_rm32, R::R11D, R::R10D).map_err(e)?,
                Instruction::with2(C::Cmp_rm32_imm8, at(page, MODE), 0i32).map_err(e)?,
                Instruction::with_branch(C::Jne_rel32_64, counting).map_err(e)?,
                // floor(q × range / 2^32) < range.
                Instruction::with2(C::Mov_r32_rm32, R::EAX, at(page, Q)).map_err(e)?,
                Instruction::with1(C::Mul_rm64, R::R11).map_err(e)?,
                Instruction::with2(C::Shr_rm64_imm8, R::RAX, 32u32).map_err(e)?,
                Instruction::with_branch(C::Jmp_rel32_64, add).map_err(e)?,
            ]);
            let mut counted = Vec::new();
            count(&mut counted)?;
            counted[0] = labeled(counted[0], counting);
            list.extend(counted);
            list.extend([
                // n mod range; rdx:rax / r11 never overflows with rdx = 0.
                Instruction::with2(C::Xor_r32_rm32, R::EDX, R::EDX).map_err(e)?,
                Instruction::with1(C::Div_rm64, R::R11).map_err(e)?,
                Instruction::with2(C::Mov_r32_rm32, R::EAX, R::EDX).map_err(e)?,
                labeled(
                    Instruction::with2(C::Add_r32_rm32, R::EAX, R::R10D).map_err(e)?,
                    add,
                ),
                labeled(Instruction::with(C::Retnq), done),
            ]);
        }
        Shape::FloatRange | Shape::Unit => {
            let fraction = label(page, 0);
            // min in xmm0, max in xmm1 (both conventions number float arguments by
            // position); xmm2 holds the fraction. All three are volatile.
            if shape == Shape::Unit {
                list.push(Instruction::with2(C::Xorps_xmm_xmmm128, R::XMM0, R::XMM0).map_err(e)?);
                list.push(
                    Instruction::with2(C::Movss_xmm_xmmm32, R::XMM1, at(page, ONE)).map_err(e)?,
                );
            }
            list.extend([
                Instruction::with2(C::Movss_xmm_xmmm32, R::XMM2, at(page, FRACTION)).map_err(e)?,
                Instruction::with2(C::Cmp_rm32_imm8, at(page, MODE), 0i32).map_err(e)?,
                Instruction::with_branch(C::Je_rel32_64, fraction).map_err(e)?,
            ]);
            count(&mut list)?;
            list.extend([
                Instruction::with2(C::And_rm32_imm8, R::EAX, (FLOAT_STEPS - 1) as i32)
                    .map_err(e)?,
                Instruction::with2(C::Cvtsi2ss_xmm_rm32, R::XMM2, R::EAX).map_err(e)?,
                Instruction::with2(C::Mulss_xmm_xmmm32, R::XMM2, at(page, STEP)).map_err(e)?,
                // min + (max − min) × f
                labeled(
                    Instruction::with2(C::Subss_xmm_xmmm32, R::XMM1, R::XMM0).map_err(e)?,
                    fraction,
                ),
                Instruction::with2(C::Mulss_xmm_xmmm32, R::XMM1, R::XMM2).map_err(e)?,
                Instruction::with2(C::Addss_xmm_xmmm32, R::XMM0, R::XMM1).map_err(e)?,
                Instruction::with(C::Retnq),
            ]);
        }
    }
    let code = BlockEncoder::encode(
        64,
        InstructionBlock::new(&list, page + STUB),
        BlockEncoderOptions::NONE,
    )
    .map_err(|e| format!("encoding the stub: {e}"))?
    .code_buffer;
    if code.len() as u64 > crate::inject::PAGE - STUB {
        return Err("the stub does not fit its page".into());
    }
    Ok(code)
}

/// A hook, ready to go in.
#[derive(Debug)]
pub struct Hook {
    /// The function's first bytes, put back on removal.
    pub stolen: Vec<u8>,
    /// `jmp stub` and NOPs over them.
    pub patch: Vec<u8>,
    /// Written at `page + STUB`.
    pub stub: Vec<u8>,
}

/// The hook of the function at `at`, whose first bytes `stolen` checked, on `page`.
pub fn encode(
    stolen: &crate::inject::Stolen,
    page: u64,
    shape: Shape,
    conv: Conv,
) -> Result<Hook, String> {
    let at = stolen.instructions()[0].ip();
    Ok(Hook {
        stolen: stolen.bytes().to_vec(),
        patch: crate::inject::jump(at, stolen.bytes().len(), page + STUB)?,
        stub: stub(shape, conv, page)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced_x86::{Decoder, DecoderOptions, Formatter, IntelFormatter};

    const PAGE: u64 = 0x7000_0000;

    fn text(code: &[u8], ip: u64) -> Vec<String> {
        let mut f = IntelFormatter::new();
        Decoder::with_ip(64, code, ip, DecoderOptions::NONE)
            .into_iter()
            .map(|i| {
                assert!(!i.is_invalid());
                let mut s = String::new();
                f.format(&i, &mut s);
                s
            })
            .collect()
    }

    fn s(mode: Mode, fraction: f64) -> Setting {
        Setting { mode, fraction }
    }

    #[test]
    fn int_ranges() {
        let lo = s(Mode::Fraction, 0.0);
        let hi = s(Mode::Fraction, 1.0);
        let mid = s(Mode::Fraction, 0.5);
        assert_eq!(int_value(1, 7, &lo, 0), 1);
        assert_eq!(int_value(1, 7, &hi, 0), 6, "at most max − 1");
        assert_eq!(int_value(1, 7, &mid, 0), 4);
        assert_eq!(int_value(-10, 10, &mid, 0), 0);
        assert_eq!(int_value(5, 5, &hi, 0), 5, "max ≤ min gives min");
        assert_eq!(int_value(5, -3, &hi, 0), 5);
        assert_eq!(int_value(i32::MIN, i32::MAX, &hi, 0), i32::MAX - 1);
        assert_eq!(int_value(i32::MIN, i32::MAX, &lo, 0), i32::MIN);
        let c = s(Mode::Count, 0.0);
        let seq: Vec<i32> = (0..7).map(|n| int_value(1, 4, &c, n)).collect();
        assert_eq!(seq, [1, 2, 3, 1, 2, 3, 1], "counting wraps");
        assert_eq!(int_value(3, 3, &c, 9), 3);
        assert_eq!(sample_value(&hi, 0), i32::MAX - 1);
        assert_eq!(sample_value(&lo, 0), 0);
        assert_eq!(sample_value(&c, i32::MAX as u64 + 2), 2);
        assert_eq!(hi.q(), u32::MAX);
        assert!(s(Mode::Fraction, 1.5).check().is_err());
        assert!(s(Mode::Fraction, -0.1).check().is_err());
    }

    #[test]
    fn float_ranges() {
        let hi = s(Mode::Fraction, 1.0);
        assert_eq!(float_value(2.0, 5.0, &hi, 0), 5.0, "both ends included");
        assert_eq!(float_value(2.0, 5.0, &s(Mode::Fraction, 0.0), 0), 2.0);
        assert_eq!(float_value(0.0, 1.0, &s(Mode::Fraction, 0.25), 0), 0.25);
        assert_eq!(float_value(5.0, 2.0, &hi, 0), 2.0, "reversed ends");
        let c = s(Mode::Count, 0.9);
        assert_eq!(float_value(0.0, 16.0, &c, 3), 3.0);
        assert_eq!(float_value(0.0, 16.0, &c, 17), 1.0, "wraps after 16");
    }

    #[test]
    fn stubs_per_shape_and_convention() {
        let int = |conv| text(&stub(Shape::IntRange, conv, PAGE).unwrap(), PAGE + STUB);
        let win = int(Conv::Win64);
        assert_eq!(win[0], "inc qword ptr [7000_0020h]".replace('_', ""));
        assert_eq!(&win[1..3], ["mov r10d,ecx", "mov r11d,edx"]);
        let sysv = int(Conv::SysV);
        assert_eq!(&sysv[1..3], ["mov r10d,edi", "mov r11d,esi"]);
        assert_eq!(sysv.last().unwrap(), "ret");
        assert!(win.iter().any(|l| l == "mul r11"));
        assert!(
            win.iter().any(|l| l == "lock xadd [70000018h],rax"),
            "{win:?}"
        );
        assert!(win.iter().any(|l| l == "div r11"));

        let sample = text(
            &stub(Shape::Sample, Conv::Win64, PAGE).unwrap(),
            PAGE + STUB,
        );
        assert_eq!(&sample[1..3], ["xor r10d,r10d", "mov r11d,7FFFFFFFh"]);
        // `this` (rcx or rdi) is never read.
        assert!(
            !sample
                .iter()
                .any(|l| l.contains("ecx") || l.contains("rcx"))
        );

        for conv in [Conv::Win64, Conv::SysV] {
            let f = text(&stub(Shape::FloatRange, conv, PAGE).unwrap(), PAGE + STUB);
            assert_eq!(f[1], "movss xmm2,[70000004h]");
            assert_eq!(
                f[f.len() - 4..],
                [
                    "subss xmm1,xmm0",
                    "mulss xmm1,xmm2",
                    "addss xmm0,xmm1",
                    "ret"
                ]
            );
            let u = text(&stub(Shape::Unit, conv, PAGE).unwrap(), PAGE + STUB);
            assert_eq!(&u[1..3], ["xorps xmm0,xmm0", "movss xmm1,[7000000Ch]"]);
        }
        // Only volatile registers of both conventions are written.
        for shape in [
            Shape::IntRange,
            Shape::FloatRange,
            Shape::Unit,
            Shape::Sample,
        ] {
            for conv in [Conv::Win64, Conv::SysV] {
                let code = stub(shape, conv, PAGE).unwrap();
                for i in Decoder::with_ip(64, &code, PAGE + STUB, DecoderOptions::NONE) {
                    let info = iced_x86::InstructionInfoFactory::new().info(&i).clone();
                    for r in info.used_registers() {
                        if matches!(
                            r.access(),
                            iced_x86::OpAccess::Write | iced_x86::OpAccess::ReadWrite
                        ) {
                            let reg = r.register().full_register();
                            assert!(
                                [
                                    Register::RAX,
                                    Register::RDX,
                                    Register::R10,
                                    Register::R11,
                                    Register::ZMM0,
                                    Register::ZMM1,
                                    Register::ZMM2,
                                    Register::RSP,
                                ]
                                .contains(&reg),
                                "{shape:?} {conv:?}: {i} writes {reg:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn hook_jumps_to_the_stub() {
        let code = [0x48, 0x83, 0xec, 0x28, 0x90, 0xc3];
        let at = 0x7000_8000;
        let st = crate::inject::steal(&code, at).unwrap();
        let h = encode(&st, PAGE, Shape::Unit, Conv::Win64).unwrap();
        assert_eq!(h.stolen, code[..5]);
        assert_eq!(text(&h.patch, at), ["jmp 0000000070000040h"]);
    }

    /// The stubs run as functions of both conventions, matching the model.
    #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
    #[test]
    fn stubs_run() {
        struct Page(*mut u8);
        impl Drop for Page {
            fn drop(&mut self) {
                unsafe { libc::munmap(self.0.cast(), 4096) };
            }
        }
        let map = |shape, conv, set: &Setting| {
            let p = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    4096,
                    libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                    -1,
                    0,
                )
            };
            assert_ne!(p, libc::MAP_FAILED);
            let p = p as *mut u8;
            let base = p as u64;
            let mut bytes = header(set);
            bytes.extend(stub(shape, conv, base).unwrap());
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len()) };
            Page(p)
        };
        let calls =
            |p: &Page| unsafe { std::ptr::read_volatile(p.0.add(CALLS as usize) as *const u64) };
        let settings = [
            s(Mode::Fraction, 0.0),
            s(Mode::Fraction, 0.3),
            s(Mode::Fraction, 0.5),
            s(Mode::Fraction, 1.0),
            s(Mode::Count, 0.0),
        ];
        let ints = [
            (1, 7),
            (-5, 5),
            (3, 3),
            (9, 2),
            (i32::MIN, i32::MAX),
            (0, 1),
        ];
        let floats = [(0.0f32, 1.0f32), (-2.5, 7.25), (5.0, 2.0), (1e6, 1e6 + 3.0)];
        for set in &settings {
            let p = map(Shape::IntRange, Conv::SysV, set);
            let f: extern "C" fn(i32, i32, u64) -> i32 =
                unsafe { std::mem::transmute(p.0.add(STUB as usize)) };
            let w = map(Shape::IntRange, Conv::Win64, set);
            let g: extern "win64" fn(i32, i32, u64) -> i32 =
                unsafe { std::mem::transmute(w.0.add(STUB as usize)) };
            let mut n = 0;
            for _ in 0..3 {
                for &(a, b) in &ints {
                    let want = int_value(a, b, set, n);
                    assert_eq!(f(a, b, 0xdead), want, "{set:?} sysv {a} {b}");
                    assert_eq!(g(a, b, 0xdead), want, "{set:?} win64 {a} {b}");
                    if b > a {
                        n += 1;
                    }
                }
            }
            assert_eq!(calls(&p), 18);
            let p = map(Shape::FloatRange, Conv::SysV, set);
            let f: extern "C" fn(f32, f32, u64) -> f32 =
                unsafe { std::mem::transmute(p.0.add(STUB as usize)) };
            let w = map(Shape::FloatRange, Conv::Win64, set);
            let g: extern "win64" fn(f32, f32, u64) -> f32 =
                unsafe { std::mem::transmute(w.0.add(STUB as usize)) };
            for n in 0..20u64 {
                let (a, b) = floats[n as usize % floats.len()];
                let want = float_value(a, b, set, n);
                assert_eq!(f(a, b, 0).to_bits(), want.to_bits(), "{set:?} sysv {a} {b}");
                assert_eq!(
                    g(a, b, 0).to_bits(),
                    want.to_bits(),
                    "{set:?} win64 {a} {b}"
                );
            }
            let p = map(Shape::Unit, Conv::Win64, set);
            let f: extern "win64" fn(u64) -> f32 =
                unsafe { std::mem::transmute(p.0.add(STUB as usize)) };
            for n in 0..20 {
                assert_eq!(f(0).to_bits(), float_value(0.0, 1.0, set, n).to_bits());
            }
            let p = map(Shape::Sample, Conv::SysV, set);
            let f: extern "C" fn(u64, u64) -> i32 =
                unsafe { std::mem::transmute(p.0.add(STUB as usize)) };
            for n in 0..5 {
                assert_eq!(f(0x1234, 0), sample_value(set, n));
            }
        }
        // A change is a write to the page, read by the next call.
        let p = map(Shape::IntRange, Conv::SysV, &s(Mode::Fraction, 0.0));
        let f: extern "C" fn(i32, i32, u64) -> i32 =
            unsafe { std::mem::transmute(p.0.add(STUB as usize)) };
        assert_eq!(f(0, 100, 0), 0);
        let c = s(Mode::Fraction, 1.0).config();
        unsafe { std::ptr::copy_nonoverlapping(c.as_ptr(), p.0, c.len()) };
        assert_eq!(f(0, 100, 0), 99);
    }
}
