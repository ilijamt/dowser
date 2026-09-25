//! A game with Unity's `UnityEngine.Random`, .NET's `System.Random` and optionally Photon
//! Quantum's `RNGSession`, their methods' code in `GameAssembly`, for the unrandomizer's
//! tests.

use super::fake::*;
use super::fake_loc::Heap;
use super::*;
use crate::memory::FakeMemory;

pub const NAMES: [(&str, &str); 9] = [
    ("UnityEngine", "Random"),
    ("System", "Random"),
    ("System", "Object"),
    ("Game", "Unused"),
    // Type definitions only (never loaded): parameter types by `byvalTypeIndex`.
    ("System", "Int32"),
    ("System", "Single"),
    ("System", "Void"),
    ("Photon.Deterministic", "RNGSession"),
    ("Photon.Deterministic", "FP"),
];

/// `byvalTypeIndex` of `UnityEngine.Random`, `System.Int32`, `System.Single` and
/// `System.Void` in `Opts::lazy`.
const BYVALS: [(usize, u32); 4] = [(0, 100), (4, 101), (5, 102), (6, 103)];
const T_INT: u32 = 101;
const T_FLOAT: u32 = 102;
const T_VOID: u32 = 103;

/// Where each method's code starts (in `GameAssembly`'s data, at 0x1000 of the image).
pub const RANGE_FLOAT: u64 = GA + 0x1800;
pub const RANGE_INT: u64 = GA + 0x1840;
pub const RANGE_INT_ICALL: u64 = GA + 0x1880;
pub const VALUE: u64 = GA + 0x18c0;
pub const INIT_STATE: u64 = GA + 0x18e0;
pub const INTERNAL_SAMPLE: u64 = GA + 0x1900;
pub const NEXT: u64 = GA + 0x1940;
/// `RNGSession`'s methods (`Opts::quantum`); `NextFP` shares `Next()`'s code.
pub const RNG_NEXT_INT: u64 = GA + 0x1980;
pub const RNG_NEXT_FP: u64 = GA + 0x19c0;
pub const RNG_NEXT: u64 = GA + 0x1a00;
pub const RNG_UNBIASED: u64 = GA + 0x1a40;

/// Each function's first bytes: `sub rsp,28h`, `nop`, `ret` (5 bytes before the `ret`).
pub const CODE: [u8; 6] = [0x48, 0x83, 0xec, 0x28, 0x90, 0xc3];

/// How the game is built.
#[derive(Clone, Copy, Default)]
pub struct Opts {
    /// `GameAssembly.so` (System V) instead of `GameAssembly.dll` (Windows x64).
    pub native: bool,
    /// `System.Random` not used yet: its table entry is null.
    pub system_unloaded: bool,
    /// `RandomRangeInt` removed by managed code stripping.
    pub stripped: bool,
    /// As in a real game: `UnityEngine.Random` loaded with no `methods` array (IL2CPP sets
    /// it up only on reflection), so its methods come from the metadata's definitions and
    /// the code-gen module; and `RandomRangeInt` folded into `Range(int,int)`'s code.
    pub lazy: bool,
    /// Photon Quantum's `Photon.Deterministic.RNGSession` loaded, with some of its methods.
    pub quantum: bool,
}

/// The game, and `GameAssembly`.
pub fn game(o: Opts) -> (FakeMemory, Module) {
    // A game without Quantum has no such classes at all.
    let names = &NAMES[..if o.quantum { NAMES.len() } else { 7 }];
    // (name, code, returns, parameters), all static.
    let mut lazy: Vec<(&str, u64, u32, &[u32])> = vec![
        ("Range", RANGE_FLOAT, T_FLOAT, &[T_FLOAT, T_FLOAT]),
        ("Range", RANGE_INT, T_INT, &[T_INT, T_INT]),
        ("RandomRangeInt", RANGE_INT, T_INT, &[T_INT, T_INT]),
        ("get_value", VALUE, T_FLOAT, &[]),
        ("InitState", INIT_STATE, T_VOID, &[T_INT]),
    ];
    if o.stripped {
        lazy.retain(|m| m.0 != "RandomRangeInt");
    }
    let defs: Vec<MetaMethod> = lazy
        .iter()
        .map(|&(name, _, returns, params)| MetaMethod {
            name,
            returns,
            is_static: true,
            params,
        })
        .collect();
    let meta = if o.lazy {
        metadata_full(names, &[], &[], &BYVALS, &[(0, &defs)])
    } else {
        metadata(names)
    };
    let typedefs =
        META + u32::from_le_bytes(meta[8 + 12 * 19..8 + 12 * 19 + 4].try_into().unwrap()) as u64;
    let header = 8 + 12 * 31;
    let s = |t: &str| {
        let strings = &meta[header..];
        let pos = strings
            .windows(t.len() + 1)
            .position(|w| &w[..t.len()] == t.as_bytes() && w[t.len()] == 0)
            .unwrap();
        META + header as u64 + pos as u64
    };
    let mut h = Heap {
        h: vec![0u8; 0x8000],
        // Past the 64 entries probed at the class table.
        next: HEAP + 0x200,
    };
    let ks: Vec<u64> = (0..names.len())
        .map(|_| h.alloc(V39.class_len as u64))
        .collect();
    for (i, &k) in ks.iter().enumerate() {
        let loaded = (i < 3 && !(i == 1 && o.system_unloaded)) || (i == 7 && o.quantum);
        if loaded {
            h.put(HEAP + 8 * i as u64, k);
        }
        h.put(k + V39.name, s(NAMES[i].1));
        h.put(k + V39.namespace, s(NAMES[i].0));
        h.put(k + V39.this, k);
    }
    let ty = |h: &mut Heap, kind: u8| {
        let t = h.alloc(16);
        h.put(t + 8, (kind as u64) << 16);
        t
    };
    let (void, int, float) = (ty(&mut h, 0x01), ty(&mut h, 0x08), ty(&mut h, 0x0c));
    // (name, code, static, returns, parameters)
    type M<'a> = (&'a str, u64, bool, u64, &'a [u64]);
    let methods = |h: &mut Heap, k: u64, ms: &[M]| {
        let list = h.alloc(8 * ms.len() as u64);
        h.put(k + V39.methods, list);
        h.h[(k + V39.method_count - HEAP) as usize] = ms.len() as u8;
        for (i, &(name, code, is_static, ret, params)) in ms.iter().enumerate() {
            let m = h.alloc(V39.method_len as u64);
            h.put(list + 8 * i as u64, m);
            h.put(m, code);
            let n = h.cstr(name);
            h.put(m + V39.m_name, n);
            h.put(m + V39.m_klass, k);
            h.put(m + V39.m_return, ret);
            let p = h.alloc(8 * params.len().max(1) as u64);
            for (j, &t) in params.iter().enumerate() {
                h.put(p + 8 * j as u64, t);
            }
            h.put(m + V39.m_params, p);
            if is_static {
                h.h[(m + V39.m_flags - HEAP) as usize] = METHOD_ATTRIBUTE_STATIC as u8;
            }
            h.h[(m + V39.m_argc - HEAP) as usize] = params.len() as u8;
        }
    };
    // `FP`: a value type, its data the type definition.
    let fp = h.alloc(16);
    h.put(fp, typedefs + 8 * TYPEDEF_LEN);
    h.put(fp + 8, (et::VALUETYPE as u64) << 16);
    let uint = ty(&mut h, 0x09);
    let (two_ints, two_floats, one_int) = ([int, int], [float, float], [int]);
    let mut unity: Vec<M> = vec![
        ("Range", RANGE_FLOAT, true, float, &two_floats),
        ("Range", RANGE_INT, true, int, &two_ints),
        ("RandomRangeInt", RANGE_INT_ICALL, true, int, &two_ints),
        ("get_value", VALUE, true, float, &[]),
        ("InitState", INIT_STATE, true, void, &one_int),
    ];
    if o.stripped {
        unity.retain(|m| m.0 != "RandomRangeInt");
    }
    if o.lazy {
        // byval_arg: a class type whose data is its type definition; the image's code-gen
        // module holds the code by token row; the method count is set, the array is not.
        h.put(ks[0] + V39.byval_arg, typedefs);
        h.put(ks[0] + V39.byval_arg + 8, (et::CLASS as u64) << 16);
        h.h[(ks[0] + V39.method_count - HEAP) as usize] = lazy.len() as u8;
        let image = h.alloc(0x48);
        let module = h.alloc(0x18);
        let pointers = h.alloc(8 * lazy.len() as u64);
        h.put(ks[0] + V39.class_image, image);
        h.put(image + V39.image_codegen, module);
        h.put(module + V39.codegen_count, lazy.len() as u64);
        h.put(module + V39.codegen_pointers, pointers);
        for (i, m) in lazy.iter().enumerate() {
            h.put(pointers + 8 * i as u64, m.1);
        }
    } else {
        methods(&mut h, ks[0], &unity);
    }
    methods(
        &mut h,
        ks[1],
        &[
            (".ctor", 0, false, void, &[]),
            ("InternalSample", INTERNAL_SAMPLE, false, int, &[]),
            ("Next", NEXT, false, int, &[int]),
        ],
    );

    if o.quantum {
        methods(
            &mut h,
            ks[7],
            &[
                (".ctor", 0, false, void, &[]),
                ("Next", RNG_NEXT_INT, false, int, &[int, int]),
                ("Next", RNG_NEXT_FP, false, fp, &[fp, fp]),
                ("Next", RNG_NEXT, false, fp, &[]),
                ("NextFP", RNG_NEXT, false, fp, &[]),
                ("NextUnbiased", RNG_UNBIASED, false, uint, &[uint]),
                // Seeding, never a target.
                ("NextSplitMix64", RNG_UNBIASED + 0x20, true, uint, &[]),
            ],
        );
    }

    let mut data = vec![0u8; 0x1000];
    data[0x18..0x20].copy_from_slice(&HEAP.to_le_bytes());
    for at in [
        RANGE_FLOAT,
        RANGE_INT,
        RANGE_INT_ICALL,
        VALUE,
        INIT_STATE,
        INTERNAL_SAMPLE,
        NEXT,
        RNG_NEXT_INT,
        RNG_NEXT_FP,
        RNG_NEXT,
        RNG_UNBIASED,
    ] {
        let i = (at - GA - 0x1000) as usize;
        data[i..i + CODE.len()].copy_from_slice(&CODE);
    }
    let (mem, ga) = game_assembly(
        FakeMemory::new().with_file(
            META,
            meta,
            "/g/Game_Data/il2cpp_data/Metadata/global-metadata.dat",
        ),
        data,
        o.native,
    );
    (mem.with_region(HEAP, h.h), ga)
}
