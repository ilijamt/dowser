//! Functions a mapped image exports, found by name in the process's memory (never on disk,
//! like the rest of `modules.rs`): a PE's export directory, with forwarders and ordinals,
//! and an ELF's dynamic symbols through `DT_GNU_HASH` (or `DT_HASH`). Then `through_thunks`
//! follows the jumps an export may start with (`jmp rel32`, `jmp [rip+x]`) to the code that
//! does the work, which is where a hook belongs.
//!
//! Generic on purpose: the speedhack finds the time functions with it, and other hooks
//! (the C runtime's `rand`) can find theirs the same way.

use iced_x86::{Code, Decoder, DecoderOptions};

use super::{Format, Modules, u16_at, u32_at, u64_at};
use crate::memory::Memory;

/// Why an export was not found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// No module of that name is mapped (a DLL the game does not load).
    NoModule(String),
    /// The module does not export that name (or ordinal).
    NoExport,
    /// The image's tables could not be read or make no sense; the reason.
    Bad(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NoModule(m) => write!(f, "{m} is not loaded"),
            Error::NoExport => f.write_str("not exported"),
            Error::Bad(why) => f.write_str(why),
        }
    }
}

/// Forwarders followed at most this many times (`kernelbase` → `ntdll` is one).
const MAX_FORWARDS: usize = 4;
/// Jump thunks followed at most this many times.
pub const MAX_HOPS: usize = 4;
/// More names or functions than this is a broken table, not a DLL.
const MAX_ENTRIES: u32 = 0x10000;
const PAGE: u64 = 0x1000;

/// The address of `name`, exported by the module `module` (case ignored, as `Modules::find`),
/// with PE forwarders followed (`NTDLL.RtlQueryPerformanceCounter`). The address is the
/// export's own; `through_thunks` leads on to the code behind a thunk.
pub fn export(mem: &dyn Memory, mods: &Modules, module: &str, name: &str) -> Result<u64, Error> {
    let mut module = module.to_string();
    let mut want = Want::Name(name.to_string());
    for _ in 0..=MAX_FORWARDS {
        let m = mods
            .find(&module)
            .filter(|m| m.image)
            .ok_or_else(|| Error::NoModule(module.clone()))?;
        let format = super::read_header(mem, m.start).map(|h| h.format);
        match format {
            Some(Format::Pe) => match pe_lookup(mem, m.start, &want)? {
                Found::Code(a) => return Ok(a),
                Found::Forward(to) => (module, want) = forward(&to)?,
            },
            Some(Format::Elf) => {
                let Want::Name(n) = &want else {
                    return Err(Error::NoExport);
                };
                return elf_lookup(mem, m.start, n);
            }
            None => return Err(Error::Bad(format!("{module} has no image header"))),
        }
    }
    Err(Error::Bad(format!("more than {MAX_FORWARDS} forwarders")))
}

enum Want {
    Name(String),
    Ordinal(u32),
}

enum Found {
    Code(u64),
    /// `DLL.Name` or `DLL.#ordinal`.
    Forward(String),
}

/// `NTDLL.RtlFoo` → (`NTDLL.dll`, `RtlFoo`); `NTDLL.#12` → ordinal 12.
fn forward(to: &str) -> Result<(String, Want), Error> {
    let (dll, what) = to
        .rsplit_once('.')
        .ok_or_else(|| Error::Bad(format!("a forwarder without a module: {to:?}")))?;
    let dll = if dll.contains('.') {
        dll.to_string()
    } else {
        format!("{dll}.dll")
    };
    let want = match what.strip_prefix('#') {
        Some(n) => Want::Ordinal(
            n.parse()
                .map_err(|_| Error::Bad(format!("a forwarder with a bad ordinal: {to:?}")))?,
        ),
        None => Want::Name(what.to_string()),
    };
    Ok((dll, want))
}

fn read(mem: &dyn Memory, at: u64, len: usize) -> Result<Vec<u8>, Error> {
    let mut b = vec![0u8; len];
    if mem.read_at(at, &mut b) != len {
        return Err(Error::Bad(format!("unreadable export table at 0x{at:x}")));
    }
    Ok(b)
}

/// A NUL-terminated string at `at`, at most 256 bytes.
fn c_str(mem: &dyn Memory, at: u64) -> Vec<u8> {
    let mut b = [0u8; 256];
    let n = mem.read_at(at, &mut b);
    let s = &b[..n];
    s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())].to_vec()
}

fn bad(what: &str) -> Error {
    Error::Bad(format!("malformed export directory: {what}"))
}

fn pe_lookup(mem: &dyn Memory, base: u64, want: &Want) -> Result<Found, Error> {
    let h = read(mem, base, PAGE as usize)?;
    let pe = u32_at(&h, 0x3c).ok_or_else(|| bad("header"))? as usize;
    let opt = pe + 24;
    // The data directories follow the optional header's fixed part: 96 bytes in PE32, 112
    // in PE32+; NumberOfRvaAndSizes is the field before them.
    let dirs = match u16_at(&h, opt).ok_or_else(|| bad("header"))? {
        0x20b => opt + 112,
        0x10b => opt + 96,
        m => return Err(Error::Bad(format!("unknown optional header magic 0x{m:x}"))),
    };
    if u32_at(&h, dirs - 4).ok_or_else(|| bad("header"))? == 0 {
        return Err(Error::NoExport);
    }
    let (dir_rva, dir_size) = (
        u32_at(&h, dirs).ok_or_else(|| bad("header"))? as u64,
        u32_at(&h, dirs + 4).ok_or_else(|| bad("header"))? as u64,
    );
    if dir_rva == 0 || dir_size < 40 {
        return Err(Error::NoExport);
    }
    let d = read(mem, base + dir_rva, 40)?;
    let field = |o| u32_at(&d, o).expect("40 bytes read");
    let (ord_base, nfuncs, nnames) = (field(0x10), field(0x14), field(0x18));
    let (funcs, names, ords) = (field(0x1c) as u64, field(0x20) as u64, field(0x24) as u64);
    if nfuncs > MAX_ENTRIES || nnames > MAX_ENTRIES {
        return Err(bad("too many entries"));
    }
    let index = match want {
        Want::Ordinal(o) => o.checked_sub(ord_base).ok_or(Error::NoExport)?,
        Want::Name(name) => {
            let name_rvas = read(mem, base + names, 4 * nnames as usize)?;
            let ordinals = read(mem, base + ords, 2 * nnames as usize)?;
            let name_at = |i: usize| u32_at(&name_rvas, 4 * i).expect("read") as u64;
            // Names are sorted by byte value (the loader binary-searches them too).
            let (mut lo, mut hi) = (0usize, nnames as usize);
            let mut found = None;
            while lo < hi {
                let mid = (lo + hi) / 2;
                match c_str(mem, base + name_at(mid))
                    .as_slice()
                    .cmp(name.as_bytes())
                {
                    std::cmp::Ordering::Less => lo = mid + 1,
                    std::cmp::Ordering::Greater => hi = mid,
                    std::cmp::Ordering::Equal => {
                        found = Some(mid);
                        break;
                    }
                }
            }
            u16_at(&ordinals, 2 * found.ok_or(Error::NoExport)?).expect("read") as u32
        }
    };
    if index >= nfuncs {
        return Err(Error::NoExport);
    }
    let rva = u32_at(&read(mem, base + funcs + 4 * index as u64, 4)?, 0).expect("read") as u64;
    if rva == 0 {
        return Err(Error::NoExport);
    }
    // An address inside the export directory is a forwarder's text, not code.
    if (dir_rva..dir_rva + dir_size).contains(&rva) {
        let to = String::from_utf8_lossy(&c_str(mem, base + rva)).into_owned();
        return Ok(Found::Forward(to));
    }
    Ok(Found::Code(base + rva))
}

const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const DT_NULL: u64 = 0;
const DT_HASH: u64 = 4;
const DT_STRTAB: u64 = 5;
const DT_SYMTAB: u64 = 6;
const DT_GNU_HASH: u64 = 0x6fff_fef5;
const SYM_SIZE: u64 = 24;
const STT_GNU_IFUNC: u8 = 10;

fn elf_lookup(mem: &dyn Memory, start: u64, name: &str) -> Result<u64, Error> {
    let h = read(mem, start, PAGE as usize)?;
    if h.get(4) != Some(&2) {
        return Err(Error::Bad("only 64-bit ELF images are read".into()));
    }
    let bad = |what: &str| Error::Bad(format!("malformed ELF image: {what}"));
    let phoff = u64_at(&h, 0x20).ok_or_else(|| bad("header"))? as usize;
    let phentsize = u16_at(&h, 0x36).ok_or_else(|| bad("header"))? as usize;
    let phnum = u16_at(&h, 0x38).ok_or_else(|| bad("header"))? as usize;
    if phentsize < 56 {
        return Err(bad("program headers"));
    }
    let mut low = None::<u64>;
    let mut dynamic = None;
    for i in 0..phnum {
        let p = phoff + i * phentsize;
        let (Some(ty), Some(vaddr), Some(memsz)) =
            (u32_at(&h, p), u64_at(&h, p + 16), u64_at(&h, p + 40))
        else {
            break;
        };
        match ty {
            PT_LOAD => low = Some(low.map_or(vaddr, |l| l.min(vaddr))),
            PT_DYNAMIC => dynamic = Some((vaddr, memsz)),
            _ => {}
        }
    }
    // The load bias: the module's first mapped byte is its lowest segment's page.
    let bias = start.wrapping_sub(low.ok_or_else(|| bad("no PT_LOAD"))? / PAGE * PAGE);
    let (dyn_at, dyn_size) = dynamic.ok_or(Error::NoExport)?;
    let entries = read(
        mem,
        bias.wrapping_add(dyn_at),
        dyn_size.min(512 * 16) as usize,
    )?;
    // The loader may have relocated these in place; a value below the module is relative.
    let abs = |v: u64| if v < start { bias.wrapping_add(v) } else { v };
    let (mut strtab, mut symtab, mut gnu, mut sysv) = (None, None, None, None);
    for e in entries.as_chunks::<16>().0 {
        let (tag, val) = (u64_at(e, 0).expect("16"), u64_at(e, 8).expect("16"));
        match tag {
            DT_NULL => break,
            DT_STRTAB => strtab = Some(abs(val)),
            DT_SYMTAB => symtab = Some(abs(val)),
            DT_GNU_HASH => gnu = Some(abs(val)),
            DT_HASH => sysv = Some(abs(val)),
            _ => {}
        }
    }
    let (strtab, symtab) = (
        strtab.ok_or(Error::NoExport)?,
        symtab.ok_or(Error::NoExport)?,
    );
    // Symbol versions are not read: the first defined match is the default one callers bind.
    let check = |i: u64| -> Result<Option<u64>, Error> {
        let s = read(mem, symtab + i * SYM_SIZE, SYM_SIZE as usize)?;
        let (st_name, info, shndx, value) = (
            u32_at(&s, 0).expect("24") as u64,
            s[4],
            u16_at(&s, 6).expect("24"),
            u64_at(&s, 8).expect("24"),
        );
        if shndx == 0 || c_str(mem, strtab + st_name) != name.as_bytes() {
            return Ok(None);
        }
        if info & 0xf == STT_GNU_IFUNC {
            return Err(Error::Bad(format!(
                "{name} is an IFUNC: the loader picks its code at run time"
            )));
        }
        Ok(Some(bias.wrapping_add(value)))
    };
    if let Some(table) = gnu {
        return gnu_lookup(mem, table, name, check);
    }
    if let Some(table) = sysv {
        return sysv_lookup(mem, table, name, check);
    }
    Err(Error::NoExport)
}

fn gnu_hash(name: &str) -> u32 {
    name.bytes()
        .fold(5381u32, |h, c| h.wrapping_mul(33).wrapping_add(c as u32))
}

fn sysv_hash(name: &str) -> u32 {
    name.bytes().fold(0u32, |h, c| {
        let h = (h << 4).wrapping_add(c as u32);
        let g = h & 0xf000_0000;
        (h ^ (g >> 24)) & !g
    })
}

/// `DT_GNU_HASH`: buckets of the first symbol with that hash bucket, then a chain of hashes
/// whose low bit marks the bucket's last symbol. The bloom filter is not needed to look up.
fn gnu_lookup(
    mem: &dyn Memory,
    table: u64,
    name: &str,
    check: impl Fn(u64) -> Result<Option<u64>, Error>,
) -> Result<u64, Error> {
    let head = read(mem, table, 16)?;
    let field = |o| u32_at(&head, o).expect("16") as u64;
    let (nbuckets, symoffset, bloom_size) = (field(0), field(4), field(8));
    if nbuckets == 0 || nbuckets > MAX_ENTRIES as u64 || bloom_size > MAX_ENTRIES as u64 {
        return Err(Error::Bad("malformed DT_GNU_HASH".into()));
    }
    let buckets = table + 16 + 8 * bloom_size;
    let chains = buckets + 4 * nbuckets;
    let h = gnu_hash(name);
    let u32_read = |at| read(mem, at, 4).map(|b| u32_at(&b, 0).expect("4"));
    let first = u32_read(buckets + 4 * (h as u64 % nbuckets))? as u64;
    if first < symoffset {
        return Err(Error::NoExport);
    }
    // A chain is at most as long as the table allows; bounded against a corrupt one.
    for i in (first..).take(MAX_ENTRIES as usize) {
        let ch = u32_read(chains + 4 * (i - symoffset))?;
        if ch | 1 == h | 1
            && let Some(a) = check(i)?
        {
            return Ok(a);
        }
        if ch & 1 != 0 {
            break;
        }
    }
    Err(Error::NoExport)
}

/// `DT_HASH`: `nbucket`, `nchain`, then the buckets and chains of symbol indexes.
fn sysv_lookup(
    mem: &dyn Memory,
    table: u64,
    name: &str,
    check: impl Fn(u64) -> Result<Option<u64>, Error>,
) -> Result<u64, Error> {
    let head = read(mem, table, 8)?;
    let (nbucket, nchain) = (
        u32_at(&head, 0).expect("8") as u64,
        u32_at(&head, 4).expect("8") as u64,
    );
    if nbucket == 0 || nbucket > MAX_ENTRIES as u64 || nchain > MAX_ENTRIES as u64 {
        return Err(Error::Bad("malformed DT_HASH".into()));
    }
    let u32_read = |at| read(mem, at, 4).map(|b| u32_at(&b, 0).expect("4") as u64);
    let mut i = u32_read(table + 8 + 4 * (sysv_hash(name) as u64 % nbucket))?;
    for _ in 0..nchain {
        if i == 0 || i >= nchain {
            break;
        }
        if let Some(a) = check(i)? {
            return Ok(a);
        }
        i = u32_read(table + 8 + 4 * nbucket + 4 * i)?;
    }
    Err(Error::NoExport)
}

/// Where a jump at `at` leads: `jmp rel8/rel32`, or `jmp [rip+x]` (the slot is read), after
/// an optional `endbr64`. None when the code there is not such a jump.
pub fn jump_target(mem: &dyn Memory, at: u64) -> Option<u64> {
    let mut b = [0u8; 20];
    let n = mem.read_at(at, &mut b);
    let mut dec = Decoder::with_ip(64, &b[..n], at, DecoderOptions::NONE);
    let mut ins = dec.decode();
    if ins.code() == Code::Endbr64 {
        ins = dec.decode();
    }
    match ins.code() {
        Code::Jmp_rel8_64 | Code::Jmp_rel32_64 => Some(ins.near_branch_target()),
        Code::Jmp_rm64 if ins.is_ip_rel_memory_operand() => {
            let mut slot = [0u8; 8];
            (mem.read_at(ins.ip_rel_memory_address(), &mut slot) == 8)
                .then(|| u64::from_le_bytes(slot))
                .filter(|&t| t != 0)
        }
        _ => None,
    }
}

/// The code an export at `at` leads to through jump thunks, at most `MAX_HOPS`: an import
/// thunk (`jmp [rip+x]`) or a jump to the shared implementation. `follow(target)` false
/// stops before that hop (a hook's own jump, which is not a thunk).
pub fn through_thunks(mem: &dyn Memory, mut at: u64, follow: &dyn Fn(u64) -> bool) -> u64 {
    for _ in 0..MAX_HOPS {
        match jump_target(mem, at) {
            Some(t) if follow(t) => at = t,
            _ => break,
        }
    }
    at
}

/// A PE image exporting `exports` (sorted here), for tests: a header page, the export
/// directory at 0x1000, and `size` bytes in all. `Code(rva)` points at code the caller
/// writes; `Forward` is a forwarder's text; `Ordinal` has no name.
#[cfg(any(test, feature = "fake"))]
pub mod build {
    pub enum Def<'a> {
        Code(u32),
        Forward(&'a str),
    }

    /// `(name, def)`; a name of `#N` exports ordinal N (base 1) without a name.
    pub fn pe(size: usize, exports: &[(&str, Def<'_>)]) -> Vec<u8> {
        const DIR: usize = 0x1000;
        let mut img = vec![0u8; size];
        img[..2].copy_from_slice(b"MZ");
        img[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        img[0x80..0x84].copy_from_slice(b"PE\0\0");
        img[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        let opt = 0x80 + 24;
        img[opt..opt + 2].copy_from_slice(&0x20bu16.to_le_bytes());
        img[opt + 56..opt + 60].copy_from_slice(&(size as u32).to_le_bytes());
        img[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());

        let mut named: Vec<(&str, usize)> = Vec::new();
        let nfuncs = exports.len();
        // Layout after the 40-byte directory: functions, names, ordinals, strings.
        let funcs = DIR + 40;
        let names = funcs + 4 * nfuncs;
        let mut strings = names + 6 * nfuncs;
        let put32 = |img: &mut Vec<u8>, at: usize, v: u32| {
            img[at..at + 4].copy_from_slice(&v.to_le_bytes())
        };
        let put_str = |img: &mut Vec<u8>, at: &mut usize, s: &str| -> u32 {
            let start = *at;
            img[start..start + s.len()].copy_from_slice(s.as_bytes());
            *at += s.len() + 1;
            start as u32
        };
        let mut forwards = Vec::new();
        for (i, (name, def)) in exports.iter().enumerate() {
            match def {
                Def::Code(rva) => put32(&mut img, funcs + 4 * i, *rva),
                Def::Forward(to) => forwards.push((i, *to)),
            }
            if !name.starts_with('#') {
                named.push((name, i));
            }
        }
        for (i, to) in forwards {
            let at = put_str(&mut img, &mut strings, to);
            put32(&mut img, funcs + 4 * i, at);
        }
        named.sort();
        let ords = names + 4 * named.len();
        for (k, (name, i)) in named.iter().enumerate() {
            let at = put_str(&mut img, &mut strings, name);
            put32(&mut img, names + 4 * k, at);
            img[ords + 2 * k..ords + 2 * k + 2].copy_from_slice(&(*i as u16).to_le_bytes());
        }
        let d = DIR;
        put32(&mut img, d + 0x10, 1);
        put32(&mut img, d + 0x14, nfuncs as u32);
        put32(&mut img, d + 0x18, named.len() as u32);
        put32(&mut img, d + 0x1c, funcs as u32);
        put32(&mut img, d + 0x20, names as u32);
        put32(&mut img, d + 0x24, ords as u32);
        // The export data directory covers everything up to the last string.
        put32(&mut img, opt + 112, DIR as u32);
        put32(&mut img, opt + 116, (strings - DIR) as u32);
        img
    }

    /// An ELF64 shared library exporting `syms` (name, value) through
    /// `DT_GNU_HASH` (or `DT_HASH`), with relative pointers in its dynamic section.
    #[cfg(test)]
    pub fn elf(syms: &[(&str, u64)], gnu: bool, relocated: Option<u64>) -> Vec<u8> {
        let mut h = crate::modules::elf(&[(5, 0, 0x4000, 0x4000)]);
        h.resize(0x4000, 0);
        // PT_DYNAMIC as a second program header (the builder wrote one PT_LOAD).
        let p = 0x40 + 56;
        h[0x38..0x3a].copy_from_slice(&2u16.to_le_bytes());
        h[p..p + 4].copy_from_slice(&super::PT_DYNAMIC.to_le_bytes());
        h[p + 16..p + 24].copy_from_slice(&0x1000u64.to_le_bytes());
        h[p + 40..p + 48].copy_from_slice(&0x100u64.to_le_bytes());
        let (strtab, symtab, hash) = (0x1800u64, 0x2000u64, 0x3000u64);
        let put = |h: &mut Vec<u8>, at: u64, b: &[u8]| {
            h[at as usize..at as usize + b.len()].copy_from_slice(b)
        };
        // Symbol 0 is the null symbol.
        let mut str_at = strtab + 1;
        for (i, (name, value)) in syms.iter().enumerate() {
            let s = symtab + super::SYM_SIZE * (i as u64 + 1);
            put(&mut h, s, &((str_at - strtab) as u32).to_le_bytes());
            h[s as usize + 4] = 0x12; // STB_GLOBAL, STT_FUNC
            put(&mut h, s + 6, &1u16.to_le_bytes());
            put(&mut h, s + 8, &value.to_le_bytes());
            put(&mut h, str_at, name.as_bytes());
            str_at += name.len() as u64 + 1;
        }
        let n = syms.len() as u32;
        if gnu {
            // One bucket, symbols from index 1, a bloom filter of one word.
            put(&mut h, hash, &1u32.to_le_bytes());
            put(&mut h, hash + 4, &1u32.to_le_bytes());
            put(&mut h, hash + 8, &1u32.to_le_bytes());
            put(&mut h, hash + 24, &1u32.to_le_bytes());
            for (i, (name, _)) in syms.iter().enumerate() {
                let last = if i as u32 + 1 == n { 1 } else { 0 };
                let v = (super::gnu_hash(name) & !1) | last;
                put(&mut h, hash + 28 + 4 * i as u64, &v.to_le_bytes());
            }
        } else {
            // One bucket holding the last symbol, each chained to the one before.
            put(&mut h, hash, &1u32.to_le_bytes());
            put(&mut h, hash + 4, &(n + 1).to_le_bytes());
            put(&mut h, hash + 8, &n.to_le_bytes());
            for i in 1..=n {
                put(&mut h, hash + 12 + 4 * i as u64, &(i - 1).to_le_bytes());
            }
        }
        let base = relocated.unwrap_or(0);
        let tag = if gnu {
            super::DT_GNU_HASH
        } else {
            super::DT_HASH
        };
        for (i, (t, v)) in [
            (super::DT_STRTAB, strtab),
            (super::DT_SYMTAB, symtab),
            (tag, hash),
        ]
        .iter()
        .enumerate()
        {
            put(&mut h, 0x1000 + 16 * i as u64, &t.to_le_bytes());
            put(&mut h, 0x1008 + 16 * i as u64, &(base + v).to_le_bytes());
        }
        h
    }
}

#[cfg(test)]
mod tests {
    use super::build::{Def, elf, pe};
    use super::*;
    use crate::memory::FakeMemory;

    const NTDLL: u64 = 0x7000_0000;
    const KB: u64 = 0x7100_0000;

    fn proton() -> (FakeMemory, Modules) {
        let ntdll = pe(
            0x3000,
            &[
                ("RtlQueryPerformanceCounter", Def::Code(0x2000)),
                ("NtQueryPerformanceCounter", Def::Code(0x2100)),
                ("#3", Def::Code(0x2200)),
            ],
        );
        let mut kb = pe(
            0x3000,
            &[
                ("GetTickCount64", Def::Code(0x2000)),
                (
                    "QueryPerformanceCounter",
                    Def::Forward("NTDLL.RtlQueryPerformanceCounter"),
                ),
                ("ByOrdinal", Def::Forward("ntdll.#3")),
                ("Loop", Def::Forward("kernelbase.Loop")),
                ("GetTickCount", Def::Code(0x2010)),
            ],
        );
        // GetTickCount: jmp [rip+0x100] through a slot holding GetTickCount64.
        kb[0x2010..0x2016].copy_from_slice(&[0xff, 0x25, 0x00, 0x01, 0x00, 0x00]);
        kb[0x2116..0x211e].copy_from_slice(&(KB + 0x2000).to_le_bytes());
        // GetTickCount64: jmp rel32 to +0x2400 (a jump to the shared code).
        kb[0x2000..0x2005].copy_from_slice(&[0xe9, 0xfb, 0x03, 0x00, 0x00]);
        let mem = FakeMemory::new()
            .with_file(NTDLL, ntdll, "/w/system32/ntdll.dll")
            .with_file(KB, kb, "/w/system32/kernelbase.dll");
        let mods = Modules::load(&mem, "Game").unwrap();
        (mem, mods)
    }

    #[test]
    fn pe_names_ordinals_and_forwarders() {
        let (mem, mods) = proton();
        let e = |m, n| export(&mem, &mods, m, n);
        assert_eq!(
            e("ntdll.dll", "RtlQueryPerformanceCounter"),
            Ok(NTDLL + 0x2000)
        );
        assert_eq!(
            e("NTDLL.DLL", "NtQueryPerformanceCounter"),
            Ok(NTDLL + 0x2100)
        );
        // kernelbase forwards to ntdll, by name and by ordinal.
        assert_eq!(
            e("kernelbase.dll", "QueryPerformanceCounter"),
            Ok(NTDLL + 0x2000)
        );
        assert_eq!(e("kernelbase.dll", "ByOrdinal"), Ok(NTDLL + 0x2200));
        assert_eq!(e("kernelbase.dll", "GetTickCount"), Ok(KB + 0x2010));
        assert_eq!(e("kernelbase.dll", "Nope"), Err(Error::NoExport));
        assert_eq!(e("ntdll.dll", "Rtl"), Err(Error::NoExport));
        assert_eq!(
            e("winmm.dll", "timeGetTime"),
            Err(Error::NoModule("winmm.dll".into()))
        );
        assert!(matches!(e("kernelbase.dll", "Loop"), Err(Error::Bad(_))));
    }

    #[test]
    fn thunks_lead_to_the_code() {
        let (mem, mods) = proton();
        let at = export(&mem, &mods, "kernelbase.dll", "GetTickCount").unwrap();
        // jmp [rip+x] → GetTickCount64 → jmp rel32 → the code.
        assert_eq!(through_thunks(&mem, at, &|_| true), KB + 0x2400);
        // A hop refused stops before it.
        assert_eq!(through_thunks(&mem, at, &|t| t != KB + 0x2400), KB + 0x2000);
        // Code that is no jump is where it stays.
        assert_eq!(
            through_thunks(&mem, NTDLL + 0x2000, &|_| true),
            NTDLL + 0x2000
        );
    }

    #[test]
    fn elf_symbols_by_gnu_and_sysv_hash() {
        const LIBC: u64 = 0x7f00_0000_0000;
        let syms = [
            ("clock_gettime", 0x3800),
            ("gettimeofday", 0x3900),
            ("time", 0x3a00),
        ];
        for (gnu, relocated) in [(true, None), (true, Some(LIBC)), (false, None)] {
            let mem =
                FakeMemory::new().with_file(LIBC, elf(&syms, gnu, relocated), "/usr/lib/libc.so.6");
            let mods = Modules::load(&mem, "game").unwrap();
            for (name, v) in syms {
                assert_eq!(
                    export(&mem, &mods, "libc.so.6", name),
                    Ok(LIBC + v),
                    "{name} gnu={gnu}"
                );
            }
            assert_eq!(
                export(&mem, &mods, "libc.so.6", "rand"),
                Err(Error::NoExport)
            );
        }
    }

    #[test]
    fn hashes() {
        assert_eq!(gnu_hash(""), 5381);
        assert_eq!(gnu_hash("printf"), 0x156b_2bb8);
        assert_eq!(sysv_hash("printf"), 0x077905a6);
    }
}
