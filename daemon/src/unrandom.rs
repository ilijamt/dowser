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
    /// `int f(int min, int max)`: [min, max), min when max ≤ min (Unity's `Random.Range`).
    IntRange,
    /// `float f(float min, float max)`: [min, max], both ends included.
    FloatRange,
    /// `float f()`: [0, 1].
    Unit,
    /// `int f(this)`: [0, int.MaxValue), as `System.Random.InternalSample`.
    Sample,
    /// `uint f(this)`: any uint.
    Uint,
    /// `uint f(this, uint range)`: [0, range); 0 for an empty range.
    UintBelow,
    /// `FP f(this)`: the raw value in [0, 0x10000), or [0, 0x10000] when inclusive.
    Fp01 { inclusive: bool },
    /// `int f(this, int a, int b)`: from the smaller end to the larger, which is left out
    /// unless inclusive; the lower end when both are the same (Quantum's `RNGSession`).
    IntSwapped { inclusive: bool },
    /// The same over `FP` raw values (64 bits).
    FpSwapped { inclusive: bool },
    /// `int rand()`: [0, max].
    Rand { max: u32 },
}

/// Where the arguments are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conv {
    /// Windows x64 (a game under Proton): integers in rcx, rdx, r8, floats in xmm0, xmm1.
    Win64,
    /// System V (native Linux): integers in rdi, rsi, rdx, floats in xmm0, xmm1.
    SysV,
}

impl Conv {
    pub fn of(format: Format) -> Self {
        match format {
            Format::Pe => Conv::Win64,
            Format::Elf => Conv::SysV,
        }
    }

    /// The integer argument registers, 64-bit and 32-bit names.
    fn ints(self) -> [(Register, Register); 3] {
        use Register as R;
        match self {
            Conv::Win64 => [(R::RCX, R::ECX), (R::RDX, R::EDX), (R::R8, R::R8D)],
            Conv::SysV => [(R::RDI, R::EDI), (R::RSI, R::ESI), (R::RDX, R::EDX)],
        }
    }
}

/// Where a target comes from: its `kind` in the API.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// Unity's and .NET's generators: IL2CPP methods.
    Unity,
    /// Photon Quantum's `RNGSession`: IL2CPP methods (`quantum` feature).
    Quantum,
    /// The C runtime's `rand`: an export.
    Crt,
}

/// How a target is found in the game.
#[derive(Debug)]
pub enum Find {
    /// An IL2CPP method, by class (`Namespace.Name`), name and parameter types (C# names,
    /// as `Il2cpp::type_of` gives them). An instance method takes `this` first; the stubs
    /// never read it.
    Method {
        class: &'static str,
        method: &'static str,
        params: &'static [&'static str],
        instance: bool,
    },
    /// A function a module exports. A `.so` module is looked for in native games only.
    Export {
        module: &'static str,
        name: &'static str,
    },
}

/// A function the unrandomizer can hook.
#[derive(Debug)]
pub struct Target {
    /// Stable, for the API: `Class::method(parameter types)`, or `module!name`.
    pub id: &'static str,
    pub source: Source,
    /// As the UI names it.
    pub name: &'static str,
    /// What it returns, for the UI.
    pub range: &'static str,
    pub find: Find,
    pub shape: Shape,
}

impl Target {
    /// Whether `this` comes before the arguments.
    pub fn instance(&self) -> bool {
        matches!(self.find, Find::Method { instance: true, .. })
    }
}

const fn unity(
    id: &'static str,
    name: &'static str,
    range: &'static str,
    class: &'static str,
    method: &'static str,
    params: &'static [&'static str],
    shape: Shape,
) -> Target {
    Target {
        id,
        source: Source::Unity,
        name,
        range,
        find: Find::Method {
            class,
            method,
            params,
            instance: false,
        },
        shape,
    }
}

const RNG: &str = "Photon.Deterministic.RNGSession";

const fn quantum(
    id: &'static str,
    name: &'static str,
    range: &'static str,
    method: &'static str,
    params: &'static [&'static str],
    shape: Shape,
) -> Target {
    Target {
        id,
        source: Source::Quantum,
        name,
        range,
        find: Find::Method {
            class: RNG,
            method,
            params,
            instance: true,
        },
        shape,
    }
}

const fn crt(
    id: &'static str,
    name: &'static str,
    range: &'static str,
    module: &'static str,
    export: &'static str,
    max: u32,
) -> Target {
    Target {
        id,
        source: Source::Crt,
        name,
        range,
        find: Find::Export {
            module,
            name: export,
        },
        shape: Shape::Rand { max },
    }
}

const MS_RAND: &str = "an int in [0, 32767]";
const GLIBC_RAND: &str = "an int in [0, 2147483647]";

/// Every target, in the order the UI lists them. IL2CPP compiles each method to a function
/// whose arguments are the C# ones (after `this` for an instance method), then a
/// `const MethodInfo*`, which the stubs ignore.
pub static TARGETS: &[Target] = &[
    unity(
        "UnityEngine.Random::Range(int,int)",
        "Random.Range(int, int)",
        "an int in [min, max)",
        "UnityEngine.Random",
        "Range",
        &["int", "int"],
        Shape::IntRange,
    ),
    // `Range(int, int)` calls it, so it also covers callers that inlined `Range`.
    unity(
        "UnityEngine.Random::RandomRangeInt(int,int)",
        "Random.RandomRangeInt(int, int)",
        "an int in [min, max)",
        "UnityEngine.Random",
        "RandomRangeInt",
        &["int", "int"],
        Shape::IntRange,
    ),
    unity(
        "UnityEngine.Random::Range(float,float)",
        "Random.Range(float, float)",
        "a float in [min, max]",
        "UnityEngine.Random",
        "Range",
        &["float", "float"],
        Shape::FloatRange,
    ),
    unity(
        "UnityEngine.Random::get_value()",
        "Random.value",
        "a float in [0, 1]",
        "UnityEngine.Random",
        "get_value",
        &[],
        Shape::Unit,
    ),
    // `Next`, `NextDouble` and `NextBytes` draw from it (most through `Sample`).
    Target {
        id: "System.Random::InternalSample()",
        source: Source::Unity,
        name: "System.Random (InternalSample)",
        range: "an int in [0, int.MaxValue)",
        find: Find::Method {
            class: "System.Random",
            method: "InternalSample",
            params: &[],
            instance: true,
        },
        shape: Shape::Sample,
    },
    // Quantum swaps the ends when min > max.
    quantum(
        "Photon.Deterministic.RNGSession::Next(int,int)",
        "RNGSession.Next(int, int)",
        "an int in [min, max)",
        "Next",
        &["int", "int"],
        Shape::IntSwapped { inclusive: false },
    ),
    quantum(
        "Photon.Deterministic.RNGSession::NextInclusive(int,int)",
        "RNGSession.NextInclusive(int, int)",
        "an int in [min, max]",
        "NextInclusive",
        &["int", "int"],
        Shape::IntSwapped { inclusive: true },
    ),
    quantum(
        "Photon.Deterministic.RNGSession::Next(FP,FP)",
        "RNGSession.Next(FP, FP)",
        "an FP in [min, max)",
        "Next",
        &["FP", "FP"],
        Shape::FpSwapped { inclusive: false },
    ),
    quantum(
        "Photon.Deterministic.RNGSession::NextInclusive(FP,FP)",
        "RNGSession.NextInclusive(FP, FP)",
        "an FP in [min, max]",
        "NextInclusive",
        &["FP", "FP"],
        Shape::FpSwapped { inclusive: true },
    ),
    quantum(
        "Photon.Deterministic.RNGSession::Next()",
        "RNGSession.Next()",
        "an FP in [0, 1)",
        "Next",
        &[],
        Shape::Fp01 { inclusive: false },
    ),
    // In some games the same function as `Next()`.
    quantum(
        "Photon.Deterministic.RNGSession::NextFP()",
        "RNGSession.NextFP()",
        "an FP in [0, 1)",
        "NextFP",
        &[],
        Shape::Fp01 { inclusive: false },
    ),
    // Calls `NextUnbiased`.
    quantum(
        "Photon.Deterministic.RNGSession::NextInclusive()",
        "RNGSession.NextInclusive()",
        "an FP in [0, 1]",
        "NextInclusive",
        &[],
        Shape::Fp01 { inclusive: true },
    ),
    // Several of the others call it: a hook here fixes them too.
    quantum(
        "Photon.Deterministic.RNGSession::NextUnbiased(uint)",
        "RNGSession.NextUnbiased(uint)",
        "a uint in [0, range)",
        "NextUnbiased",
        &["uint"],
        Shape::UintBelow,
    ),
    quantum(
        "Photon.Deterministic.RNGSession::NextUInt32()",
        "RNGSession.NextUInt32()",
        "any uint",
        "NextUInt32",
        &[],
        Shape::Uint,
    ),
    // Wine's builtins under Proton; exports leading to the same code fold into one.
    crt(
        "ucrtbase.dll!rand",
        "rand (ucrtbase.dll)",
        MS_RAND,
        "ucrtbase.dll",
        "rand",
        0x7fff,
    ),
    crt(
        "api-ms-win-crt-utility-l1-1-0.dll!rand",
        "rand (api-ms-win-crt-utility-l1-1-0.dll)",
        MS_RAND,
        "api-ms-win-crt-utility-l1-1-0.dll",
        "rand",
        0x7fff,
    ),
    crt(
        "msvcrt.dll!rand",
        "rand (msvcrt.dll)",
        MS_RAND,
        "msvcrt.dll",
        "rand",
        0x7fff,
    ),
    crt(
        "msvcr120.dll!rand",
        "rand (msvcr120.dll)",
        MS_RAND,
        "msvcr120.dll",
        "rand",
        0x7fff,
    ),
    crt(
        "msvcr110.dll!rand",
        "rand (msvcr110.dll)",
        MS_RAND,
        "msvcr110.dll",
        "rand",
        0x7fff,
    ),
    crt(
        "msvcr100.dll!rand",
        "rand (msvcr100.dll)",
        MS_RAND,
        "msvcr100.dll",
        "rand",
        0x7fff,
    ),
    crt(
        "msvcr90.dll!rand",
        "rand (msvcr90.dll)",
        MS_RAND,
        "msvcr90.dll",
        "rand",
        0x7fff,
    ),
    crt(
        "msvcr80.dll!rand",
        "rand (msvcr80.dll)",
        MS_RAND,
        "msvcr80.dll",
        "rand",
        0x7fff,
    ),
    // glibc's `rand` calls `random`, so `random` first: a `rand` that is only a jump to it
    // folds into it.
    crt(
        "libc.so.6!random",
        "random (libc.so.6)",
        GLIBC_RAND,
        "libc.so.6",
        "random",
        0x7fff_ffff,
    ),
    crt(
        "libc.so.6!rand",
        "rand (libc.so.6)",
        GLIBC_RAND,
        "libc.so.6",
        "rand",
        0x7fff_ffff,
    ),
];

pub fn target(id: &str) -> Option<&'static Target> {
    TARGETS.iter().find(|t| t.id == id)
}

/// How the value is chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// A fixed position in each call's range.
    #[default]
    Fraction,
    /// Each call the next value, wrapping (Cheat Engine's incremental value).
    Count,
}

/// The value every hook returns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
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

    /// The fraction in Q0.32, at most 0xffff_ffff: 1 then gives the last value of a range
    /// up to 2^32 wide.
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

/// The lower end and the width of a call's range (0: empty, the lower end is returned),
/// from its first two arguments as the stub reads them (sign-extended for int shapes, all
/// 64 bits for `FP`). None for the float shapes.
pub fn bounds(shape: Shape, a: i64, b: i64) -> Option<(i64, u64)> {
    let int = |v: i64| v as i32 as i64;
    let swapped = |lo: i64, hi: i64, inclusive: bool| {
        let (lo, hi) = if lo > hi { (hi, lo) } else { (lo, hi) };
        let w = hi.wrapping_sub(lo) as u64;
        // Only an FP range over every raw value does not fit: one short of its top.
        (lo, if inclusive { w.saturating_add(1) } else { w })
    };
    Some(match shape {
        Shape::IntRange => {
            let (lo, hi) = (int(a), int(b));
            (lo, if hi > lo { (hi - lo) as u64 } else { 0 })
        }
        Shape::Sample => (0, i32::MAX as u64),
        Shape::Uint => (0, 1 << 32),
        Shape::UintBelow => (0, a as u32 as u64),
        Shape::Fp01 { inclusive } => (0, 0x10000 + u64::from(inclusive)),
        Shape::IntSwapped { inclusive } => swapped(int(a), int(b), inclusive),
        Shape::FpSwapped { inclusive } => swapped(a, b, inclusive),
        Shape::Rand { max } => (0, max as u64 + 1),
        Shape::FloatRange | Shape::Unit => return None,
    })
}

/// The result in a range of `width` values from `lo`, for call number `n` (counted from 0
/// over calls with a non-empty range), as the stub computes it: the low 32 bits are an int
/// shape's result.
pub fn int_result(lo: i64, width: u64, s: &Setting, n: u64) -> i64 {
    if width == 0 {
        return lo;
    }
    let off = match s.mode {
        Mode::Fraction => ((s.q() as u128 * width as u128) >> 32) as u64,
        Mode::Count => n % width,
    };
    lo.wrapping_add(off as i64)
}

/// `shape`'s result for arguments `a` and `b` (see `bounds`).
pub fn value(shape: Shape, a: i64, b: i64, s: &Setting, n: u64) -> i64 {
    let (lo, w) = bounds(shape, a, b).expect("an integer shape");
    int_result(lo, w, s, n)
}

/// An int range's result for call number `n`, as Unity's `Random.Range(int, int)`.
pub fn int_value(min: i32, max: i32, s: &Setting, n: u64) -> i32 {
    value(Shape::IntRange, min as i64, max as i64, s, n) as i32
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
    value(Shape::Sample, 0, 0, s, n) as i32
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

/// The stub for `shape` under `conv`, to sit at `page + STUB`; `instance` when `this`
/// comes before the arguments.
pub fn stub(shape: Shape, conv: Conv, instance: bool, page: u64) -> Result<Vec<u8>, String> {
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
    let args = &conv.ints()[usize::from(instance)..];
    // The lower end in r10, the width in r11 (0: empty): volatile in both conventions, and
    // never an argument read after they are written.
    let constant = |list: &mut Vec<Instruction>, width: u64| -> Result<(), String> {
        list.push(Instruction::with2(C::Xor_r32_rm32, R::R10D, R::R10D).map_err(e)?);
        list.push(Instruction::with2(C::Mov_r64_imm64, R::R11, width).map_err(e)?);
        Ok(())
    };
    // Smaller end in r10, larger in r11, then their difference (plus one, saturating, for
    // an inclusive range); rax is free until the core.
    let swapped = |list: &mut Vec<Instruction>, inclusive: bool| -> Result<(), String> {
        list.extend([
            Instruction::with2(C::Mov_r64_rm64, R::RAX, R::R10).map_err(e)?,
            Instruction::with2(C::Cmp_r64_rm64, R::R10, R::R11).map_err(e)?,
            Instruction::with2(C::Cmovg_r64_rm64, R::R10, R::R11).map_err(e)?,
            Instruction::with2(C::Cmovg_r64_rm64, R::R11, R::RAX).map_err(e)?,
            Instruction::with2(C::Sub_r64_rm64, R::R11, R::R10).map_err(e)?,
        ]);
        if inclusive {
            list.push(Instruction::with2(C::Add_rm64_imm8, R::R11, 1i32).map_err(e)?);
            list.push(Instruction::with2(C::Sbb_rm64_imm8, R::R11, 0i32).map_err(e)?);
        }
        Ok(())
    };
    let ints = |list: &mut Vec<Instruction>| -> Result<(), String> {
        list.push(Instruction::with2(C::Movsxd_r64_rm32, R::R10, args[0].1).map_err(e)?);
        list.push(Instruction::with2(C::Movsxd_r64_rm32, R::R11, args[1].1).map_err(e)?);
        Ok(())
    };
    let core = match shape {
        Shape::FloatRange | Shape::Unit => false,
        Shape::IntRange => {
            ints(&mut list)?;
            // max ≤ min (signed) is empty: the width becomes 0.
            list.extend([
                Instruction::with2(C::Xor_r32_rm32, R::EAX, R::EAX).map_err(e)?,
                Instruction::with2(C::Sub_r64_rm64, R::R11, R::R10).map_err(e)?,
                Instruction::with2(C::Cmovle_r64_rm64, R::R11, R::RAX).map_err(e)?,
            ]);
            true
        }
        Shape::IntSwapped { inclusive } => {
            ints(&mut list)?;
            swapped(&mut list, inclusive)?;
            true
        }
        Shape::FpSwapped { inclusive } => {
            list.push(Instruction::with2(C::Mov_r64_rm64, R::R10, args[0].0).map_err(e)?);
            list.push(Instruction::with2(C::Mov_r64_rm64, R::R11, args[1].0).map_err(e)?);
            swapped(&mut list, inclusive)?;
            true
        }
        Shape::UintBelow => {
            list.push(Instruction::with2(C::Xor_r32_rm32, R::R10D, R::R10D).map_err(e)?);
            list.push(Instruction::with2(C::Mov_r32_rm32, R::R11D, args[0].1).map_err(e)?);
            true
        }
        Shape::Sample | Shape::Uint | Shape::Fp01 { .. } | Shape::Rand { .. } => {
            let (_, w) = bounds(shape, 0, 0).expect("an integer shape");
            constant(&mut list, w)?;
            true
        }
    };
    if core {
        let (done, add, counting) = (label(page, 0), label(page, 1), label(page, 2));
        list.extend([
            Instruction::with2(C::Mov_r64_rm64, R::RAX, R::R10).map_err(e)?,
            Instruction::with2(C::Test_rm64_r64, R::R11, R::R11).map_err(e)?,
            Instruction::with_branch(C::Je_rel32_64, done).map_err(e)?,
            Instruction::with2(C::Cmp_rm32_imm8, at(page, MODE), 0i32).map_err(e)?,
            Instruction::with_branch(C::Jne_rel32_64, counting).map_err(e)?,
            // floor(q × width / 2^32) < width: rdx:rax holds up to 96 bits.
            Instruction::with2(C::Mov_r32_rm32, R::EAX, at(page, Q)).map_err(e)?,
            Instruction::with1(C::Mul_rm64, R::R11).map_err(e)?,
            Instruction::with3(C::Shrd_rm64_r64_imm8, R::RAX, R::RDX, 32u32).map_err(e)?,
            Instruction::with_branch(C::Jmp_rel32_64, add).map_err(e)?,
        ]);
        let mut counted = Vec::new();
        count(&mut counted)?;
        counted[0] = labeled(counted[0], counting);
        list.extend(counted);
        list.extend([
            // n mod width; rdx:rax / r11 never overflows with rdx = 0.
            Instruction::with2(C::Xor_r32_rm32, R::EDX, R::EDX).map_err(e)?,
            Instruction::with1(C::Div_rm64, R::R11).map_err(e)?,
            Instruction::with2(C::Mov_r64_rm64, R::RAX, R::RDX).map_err(e)?,
            labeled(
                Instruction::with2(C::Add_r64_rm64, R::RAX, R::R10).map_err(e)?,
                add,
            ),
            labeled(Instruction::with(C::Retnq), done),
        ]);
    } else {
        if instance {
            return Err("float arguments after this are not supported".into());
        }
        let fraction = label(page, 0);
        // min in xmm0, max in xmm1 (both conventions number float arguments by
        // position); xmm2 holds the fraction. All three are volatile.
        if shape == Shape::Unit {
            list.push(Instruction::with2(C::Xorps_xmm_xmmm128, R::XMM0, R::XMM0).map_err(e)?);
            list.push(Instruction::with2(C::Movss_xmm_xmmm32, R::XMM1, at(page, ONE)).map_err(e)?);
        }
        list.extend([
            Instruction::with2(C::Movss_xmm_xmmm32, R::XMM2, at(page, FRACTION)).map_err(e)?,
            Instruction::with2(C::Cmp_rm32_imm8, at(page, MODE), 0i32).map_err(e)?,
            Instruction::with_branch(C::Je_rel32_64, fraction).map_err(e)?,
        ]);
        count(&mut list)?;
        list.extend([
            Instruction::with2(C::And_rm32_imm8, R::EAX, (FLOAT_STEPS - 1) as i32).map_err(e)?,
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
    target: &Target,
    conv: Conv,
) -> Result<Hook, String> {
    let at = stolen.instructions()[0].ip();
    Ok(Hook {
        stolen: stolen.bytes().to_vec(),
        patch: crate::inject::jump(at, stolen.bytes().len(), page + STUB)?,
        stub: stub(target.shape, conv, target.instance(), page)?,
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
    fn quantum_and_crt_shapes() {
        let lo = s(Mode::Fraction, 0.0);
        let hi = s(Mode::Fraction, 1.0);
        let c = s(Mode::Count, 0.0);
        let sw = |inclusive| Shape::IntSwapped { inclusive };
        assert_eq!(value(sw(false), 1, 7, &hi, 0), 6);
        assert_eq!(value(sw(false), 7, 1, &hi, 0), 6, "ends swapped");
        assert_eq!(value(sw(true), 7, 1, &hi, 0), 7, "the upper end included");
        assert_eq!(value(sw(false), 4, 4, &hi, 0), 4, "empty: the lower end");
        assert_eq!(value(sw(true), 4, 4, &hi, 0), 4);
        assert_eq!(value(sw(true), -3, 3, &lo, 0), -3);
        let seq: Vec<i64> = (0..4).map(|n| value(sw(true), 2, 0, &c, n)).collect();
        assert_eq!(seq, [0, 1, 2, 0]);
        let fp = |inclusive| Shape::FpSwapped { inclusive };
        let one = 0x10000;
        assert_eq!(value(fp(false), 5 * one, one, &lo, 0), one);
        assert_eq!(value(fp(false), one, 5 * one, &hi, 0), 5 * one - 1);
        assert_eq!(value(fp(true), one, 5 * one, &hi, 0), 5 * one);
        // Every raw value: one short of the top, which does not fit 64 bits.
        let (l, w) = bounds(fp(true), i64::MIN, i64::MAX).unwrap();
        assert_eq!((l, w), (i64::MIN, u64::MAX));
        assert_eq!(value(fp(true), i64::MAX, i64::MIN, &lo, 0), i64::MIN);
        let f01 = |inclusive| Shape::Fp01 { inclusive };
        assert_eq!(value(f01(false), 0, 0, &hi, 0), one - 1);
        assert_eq!(value(f01(true), 0, 0, &hi, 0), one);
        assert_eq!(value(Shape::UintBelow, 10, 0, &hi, 0), 9);
        assert_eq!(value(Shape::UintBelow, 0, 0, &hi, 0), 0, "range 0 gives 0");
        assert_eq!(value(Shape::UintBelow, 0, 0, &c, 5), 0);
        assert_eq!(value(Shape::Uint, 0, 0, &hi, 0) as u32, u32::MAX);
        assert_eq!(value(Shape::Uint, 0, 0, &c, (1 << 32) + 3), 3);
        let rand = Shape::Rand { max: 0x7fff };
        assert_eq!(value(rand, 0, 0, &hi, 0), 0x7fff);
        assert_eq!(value(rand, 0, 0, &lo, 0), 0);
        assert_eq!(value(rand, 0, 0, &c, 0x8001), 1);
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
        let int = |conv| {
            text(
                &stub(Shape::IntRange, conv, false, PAGE).unwrap(),
                PAGE + STUB,
            )
        };
        let win = int(Conv::Win64);
        assert_eq!(win[0], "inc qword ptr [7000_0020h]".replace('_', ""));
        assert_eq!(&win[1..3], ["movsxd r10,ecx", "movsxd r11,edx"]);
        let sysv = int(Conv::SysV);
        assert_eq!(&sysv[1..3], ["movsxd r10,edi", "movsxd r11,esi"]);
        assert_eq!(sysv.last().unwrap(), "ret");
        assert!(win.iter().any(|l| l == "mul r11"));
        assert!(
            win.iter().any(|l| l == "lock xadd [70000018h],rax"),
            "{win:?}"
        );
        assert!(win.iter().any(|l| l == "div r11"));

        let sample = text(
            &stub(Shape::Sample, Conv::Win64, true, PAGE).unwrap(),
            PAGE + STUB,
        );
        assert_eq!(&sample[1..3], ["xor r10d,r10d", "mov r11,7FFFFFFFh"]);
        // `this` (rcx or rdi) is never read.
        assert!(
            !sample
                .iter()
                .any(|l| l.contains("ecx") || l.contains("rcx"))
        );

        for conv in [Conv::Win64, Conv::SysV] {
            let f = text(
                &stub(Shape::FloatRange, conv, false, PAGE).unwrap(),
                PAGE + STUB,
            );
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
            let u = text(&stub(Shape::Unit, conv, false, PAGE).unwrap(), PAGE + STUB);
            assert_eq!(&u[1..3], ["xorps xmm0,xmm0", "movss xmm1,[7000000Ch]"]);
        }
        // Only volatile registers of both conventions are written.
        for t in TARGETS {
            for conv in [Conv::Win64, Conv::SysV] {
                let (shape, code) = (t.shape, stub(t.shape, conv, t.instance(), PAGE).unwrap());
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
        let h = encode(
            &st,
            PAGE,
            target("UnityEngine.Random::get_value()").unwrap(),
            Conv::Win64,
        )
        .unwrap();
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
        let map = |shape, conv, instance, set: &Setting| {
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
            bytes.extend(stub(shape, conv, instance, base).unwrap());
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
            let p = map(Shape::IntRange, Conv::SysV, false, set);
            let f: extern "C" fn(i32, i32, u64) -> i32 =
                unsafe { std::mem::transmute(p.0.add(STUB as usize)) };
            let w = map(Shape::IntRange, Conv::Win64, false, set);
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
            let p = map(Shape::FloatRange, Conv::SysV, false, set);
            let f: extern "C" fn(f32, f32, u64) -> f32 =
                unsafe { std::mem::transmute(p.0.add(STUB as usize)) };
            let w = map(Shape::FloatRange, Conv::Win64, false, set);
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
            let p = map(Shape::Unit, Conv::Win64, false, set);
            let f: extern "win64" fn(u64) -> f32 =
                unsafe { std::mem::transmute(p.0.add(STUB as usize)) };
            for n in 0..20 {
                assert_eq!(f(0).to_bits(), float_value(0.0, 1.0, set, n).to_bits());
            }
            let p = map(Shape::Sample, Conv::SysV, true, set);
            let f: extern "C" fn(u64, u64) -> i32 =
                unsafe { std::mem::transmute(p.0.add(STUB as usize)) };
            for n in 0..5 {
                assert_eq!(f(0x1234, 0), sample_value(set, n));
            }
        }
        // The shapes returning an integer, called as `fn(this, a, b, method)`; an int or
        // uint result is the low 32 bits of rax.
        let shapes: [(Shape, bool, u32); 10] = [
            (Shape::IntSwapped { inclusive: false }, true, 32),
            (Shape::IntSwapped { inclusive: true }, true, 32),
            (Shape::FpSwapped { inclusive: false }, true, 64),
            (Shape::FpSwapped { inclusive: true }, true, 64),
            (Shape::Fp01 { inclusive: false }, true, 64),
            (Shape::Fp01 { inclusive: true }, true, 64),
            (Shape::UintBelow, true, 32),
            (Shape::Uint, true, 32),
            (Shape::Rand { max: 0x7fff }, false, 32),
            (Shape::Rand { max: 0x7fff_ffff }, false, 32),
        ];
        let args: [(i64, i64); 7] = [
            (1, 7),
            (7, 1),
            (3, 3),
            (-5, 5),
            (0, 0),
            (i32::MIN as i64, i32::MAX as i64),
            (i64::MIN, i64::MAX),
        ];
        for set in &settings {
            for &(shape, instance, bits) in &shapes {
                let p = map(shape, Conv::SysV, instance, set);
                let f: extern "C" fn(u64, i64, i64, u64) -> i64 =
                    unsafe { std::mem::transmute(p.0.add(STUB as usize)) };
                let w = map(shape, Conv::Win64, instance, set);
                let g: extern "win64" fn(u64, i64, i64, u64) -> i64 =
                    unsafe { std::mem::transmute(w.0.add(STUB as usize)) };
                let call = |h: &dyn Fn(u64, i64, i64, u64) -> i64, a, b| {
                    let (this, a, b) = if instance {
                        (0x1234, a, b)
                    } else {
                        (a as u64, 0, 0)
                    };
                    h(this, a, b, 0xdead)
                };
                let low = |v: i64| if bits == 32 { v as u32 as i64 } else { v };
                let mut n = 0;
                for _ in 0..2 {
                    for &(a, b) in &args {
                        let (a, b) = if instance { (a, b) } else { (0, 0) };
                        let want = low(value(shape, a, b, set, n));
                        let (sv, wv) = (
                            low(call(&|t, x, y, m| f(t, x, y, m), a, b)),
                            low(call(&|t, x, y, m| g(t, x, y, m), a, b)),
                        );
                        assert_eq!(sv, want, "{set:?} {shape:?} sysv {a} {b}");
                        assert_eq!(wv, want, "{set:?} {shape:?} win64 {a} {b}");
                        if bounds(shape, a, b).unwrap().1 != 0 {
                            n += 1;
                        }
                    }
                }
            }
        }
        // A change is a write to the page, read by the next call.
        let p = map(Shape::IntRange, Conv::SysV, false, &s(Mode::Fraction, 0.0));
        let f: extern "C" fn(i32, i32, u64) -> i32 =
            unsafe { std::mem::transmute(p.0.add(STUB as usize)) };
        assert_eq!(f(0, 100, 0), 0);
        let c = s(Mode::Fraction, 1.0).config();
        unsafe { std::ptr::copy_nonoverlapping(c.as_ptr(), p.0, c.len()) };
        assert_eq!(f(0, 100, 0), 99);
    }
}
