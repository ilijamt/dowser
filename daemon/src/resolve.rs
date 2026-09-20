//! Turns a parsed Auto Assembler section into a write plan: the pages it needs and every
//! `{address, original, new}` it would write. Nothing is written, and any error returns no
//! plan.
//!
//! Layout needs one pass: every block starts at a known address (an `addr:` line), and every
//! instruction has a fixed size (symbolic branches are rel32, RIP-relative operands disp32),
//! so label addresses found while walking the nodes are final. A second step binds names and
//! encodes.
//!
//! Writes inside a planned allocation have an empty `original`: the page is not mapped yet.
//!
//! `readmem` copies the game's bytes raw: code with RIP-relative operands or relative
//! branches runs wrong when the copy sits elsewhere, as in Cheat Engine.

use std::collections::HashMap;

use iced_x86::{BlockEncoder, BlockEncoderOptions, Instruction, InstructionBlock};

use crate::assembler::{Assembled, SymbolKind, assemble_line};
use crate::auto_assembler::{DataSize, DataValue, Expr, Node, Section};
use crate::inject::{PAGE, free_near};
use crate::location::Vars;
use crate::memory::Memory;
use crate::modules::Modules;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub allocs: Vec<Alloc>,
    pub writes: Vec<Write>,
    /// `registersymbol` names of this section, with their addresses.
    pub symbols: Vec<(String, u64)>,
    /// What each `aobscan` found, by name.
    pub scans: Vec<(String, u64)>,
    /// What each `readmem` copied, in the section's order.
    pub reads: Vec<Vec<u8>>,
    /// Planned runs of pages, `(start, size)`, each mapped as one; every new allocation
    /// lies in one of them.
    pub runs: Vec<Run>,
}

/// A run of pages: start and size.
pub type Run = (u64, u64);

/// What linking again takes as given instead of finding it anew.
#[derive(Debug, Default)]
pub struct Fixed {
    /// Lowercase names: allocations at the addresses they really got, `aobscan` results.
    pub names: HashMap<String, u64>,
    /// `Plan::reads`, so the game is read once.
    pub reads: Vec<Vec<u8>>,
}

impl Fixed {
    /// A plan's scans and reads; the caller adds the allocations.
    pub fn from_plan(plan: &Plan) -> Self {
        Self {
            names: plan.scans.iter().map(|(n, a)| (key(n), *a)).collect(),
            reads: plan.reads.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alloc {
    pub name: String,
    pub address: u64,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Write {
    pub address: u64,
    pub original: Vec<u8>,
    pub new: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolveError {
    pub line: u32,
    pub message: String,
}

impl std::fmt::Display for ResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ResolveError {}

type Res<T> = Result<T, ResolveError>;

fn err<T>(line: u32, message: impl Into<String>) -> Res<T> {
    Err(ResolveError {
        line,
        message: message.into(),
    })
}

/// Scan chunk size; hits are counted by their start, so chunks never double count.
const CHUNK: u64 = 4 << 20;
const ALLOC_ALIGN: u64 = 16;
/// Largest `alloc`, and all of a section's together. Each run needs a free gap of its own
/// size within ±2 GB of the code, and its pages stay mapped after disable.
pub const MAX_ALLOC: u64 = 0x10000;
/// Largest `readmem`.
pub const MAX_READ: u64 = 4096;
/// Reach of `jmp rel32`, less a page, for sharing a page between allocations.
const SHARE_REACH: u64 = 0x7fff_0000 - PAGE;

struct Ctx<'a> {
    mem: &'a dyn Memory,
    modules: &'a Modules,
    vars: &'a Vars,
    /// Lowercase names: registered symbols of other scripts, aobscan results, allocs, labels.
    names: HashMap<String, u64>,
}

impl Ctx<'_> {
    fn eval(&self, e: &Expr, line: u32) -> Res<u64> {
        match e {
            Expr::Number(n) => Ok(*n),
            Expr::ModuleOffset { module, offset } => match self.modules.find(module) {
                Some(m) => Ok(m.start.wrapping_add(*offset)),
                None => err(line, format!("module '{module}' is not loaded")),
            },
            Expr::Symbol { name, offset } => {
                Ok(self.lookup(name, line)?.wrapping_add_signed(*offset))
            }
        }
    }

    fn lookup(&self, name: &str, line: u32) -> Res<u64> {
        if let Some(v) = name.strip_prefix('$') {
            let Some(loc) = self.vars.get(v) else {
                return err(line, format!("unknown variable '{name}'"));
            };
            return match loc.resolve_in(self.mem, self.modules, self.vars) {
                Some(a) => Ok(a),
                None => err(line, format!("variable '{name}' does not resolve now")),
            };
        }
        if let Some(&a) = self.names.get(&key(name)) {
            return Ok(a);
        }
        // A module, as an operand names it (`jmp Game.exe+1A0`, `[Game.exe+2000]`).
        match self.modules.find(name) {
            Some(m) if name.contains('.') => Ok(m.start),
            _ => err(line, format!("unknown name '{name}'")),
        }
    }
}

fn key(name: &str) -> String {
    name.to_ascii_lowercase()
}

fn hex(b: &[u8]) -> String {
    b.iter()
        .map(|x| format!("{x:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn matches(hay: &[u8], pat: &[u8], mask: &[u8]) -> bool {
    hay.len() >= pat.len()
        && pat
            .iter()
            .zip(mask)
            .zip(hay)
            .all(|((&p, &m), &h)| m == 0 || p == h)
}

/// Every address in `[lo, hi)` (readable memory only) where the pattern matches.
fn aob_hits(
    mem: &dyn Memory,
    lo: u64,
    hi: u64,
    pat: &[u8],
    mask: &[u8],
    line: u32,
) -> Res<Vec<u64>> {
    // The longest run of literal bytes is what memmem looks for.
    let (mut best, mut start, mut run) = ((0, 0), 0, 0);
    for (i, &m) in mask.iter().enumerate() {
        if m == 0 {
            (start, run) = (i + 1, 0);
        } else {
            run += 1;
            if run > best.1 {
                best = (start, run);
            }
        }
    }
    let (lit, lit_len) = best;
    if lit_len == 0 {
        return err(line, "the pattern has no literal byte to search for");
    }
    let finder = memchr::memmem::Finder::new(&pat[lit..lit + lit_len]);
    let regions = mem.regions().map_err(|e| ResolveError {
        line,
        message: format!("cannot read the memory map: {e}"),
    })?;
    let mut hits = Vec::new();
    let mut buf = Vec::new();
    for r in regions.iter().filter(|r| r.read) {
        let (rs, re) = (r.start.max(lo), r.end.min(hi));
        let mut at = rs;
        while at < re {
            let want = (CHUNK + pat.len() as u64 - 1).min(re - at) as usize;
            buf.resize(want, 0);
            let n = mem.read_at(at, &mut buf[..want]);
            let hay = &buf[..n];
            let limit = (CHUNK as usize).min(hay.len());
            let mut from = lit;
            while from < hay.len() {
                let Some(h) = finder.find(&hay[from..]) else {
                    break;
                };
                let s = from + h - lit;
                from += h + 1;
                if s >= limit {
                    break;
                }
                if matches(&hay[s..], pat, mask) {
                    hits.push(at + s as u64);
                }
            }
            at += CHUNK;
        }
    }
    Ok(hits)
}

fn unique(hits: Vec<u64>, line: u32) -> Res<u64> {
    match hits.len() {
        1 => Ok(hits[0]),
        n => err(
            line,
            format!("aobscan found the pattern {n} times, it must match exactly once"),
        ),
    }
}

fn data_bytes(size: DataSize, values: &[DataValue], line: u32) -> Res<Vec<u8>> {
    let n = match size {
        DataSize::Byte => 1,
        DataSize::Word => 2,
        DataSize::Dword => 4,
        DataSize::Qword => 8,
    };
    let mut out = Vec::new();
    for v in values {
        match v {
            DataValue::Int(i) => out.extend_from_slice(&i.to_le_bytes()[..n]),
            DataValue::Float(f) => match size {
                DataSize::Dword => out.extend_from_slice(&(*f as f32).to_le_bytes()),
                DataSize::Qword => out.extend_from_slice(&f.to_le_bytes()),
                _ => return err(line, "a decimal needs dd or dq"),
            },
            DataValue::Bytes(b) => {
                if size != DataSize::Byte {
                    return err(line, "a string needs db");
                }
                out.extend_from_slice(b);
            }
        }
    }
    Ok(out)
}

/// Encodes one instruction at `ip`; `DONT_FIX_BRANCHES` keeps sizes and fails out of reach.
fn encode(i: &Instruction, ip: u64, line: u32) -> Res<Vec<u8>> {
    BlockEncoder::encode(
        64,
        InstructionBlock::new(std::slice::from_ref(i), ip),
        BlockEncoderOptions::DONT_FIX_BRANCHES,
    )
    .map(|r| r.code_buffer)
    .or_else(|e| err(line, format!("cannot encode at {ip:#x}: {e}")))
}

fn bind(i: &mut Instruction, kind: SymbolKind, addr: u64) {
    match kind {
        SymbolKind::Branch { disp } => i.set_near_branch64(addr.wrapping_add(disp as u64)),
        SymbolKind::Memory { disp } => i.set_memory_displacement64(addr.wrapping_add(disp as u64)),
    }
}

enum Item {
    Bytes(Vec<u8>),
    /// A `readmem`, read once every name is known.
    Read {
        address: Expr,
        size: usize,
        line: u32,
    },
    Code {
        instruction: Instruction,
        symbol: Option<(String, SymbolKind)>,
        line: u32,
        size: usize,
    },
}

struct Block {
    address: u64,
    line: u32,
    items: Vec<Item>,
}

impl Block {
    fn len(&self) -> u64 {
        self.items
            .iter()
            .map(|i| match i {
                Item::Bytes(x) => x.len(),
                Item::Read { size, .. } | Item::Code { size, .. } => *size,
            } as u64)
            .sum()
    }
}

pub fn resolve(
    section: &Section,
    mem: &dyn Memory,
    modules: &Modules,
    symbols: &HashMap<String, u64>,
    vars: &Vars,
    occupied: &[(u64, usize)],
) -> Result<Plan, ResolveError> {
    resolve_at(
        section,
        mem,
        modules,
        symbols,
        vars,
        occupied,
        &Fixed::default(),
    )
}

/// Like `resolve`, with what `fixed` gives taken as known: allocations at the addresses
/// they really got, `aobscan` results (not scanned again) and `readmem` bytes (not read
/// again). For linking again once the pages are mapped.
pub fn resolve_at(
    section: &Section,
    mem: &dyn Memory,
    modules: &Modules,
    symbols: &HashMap<String, u64>,
    vars: &Vars,
    occupied: &[(u64, usize)],
    fixed: &Fixed,
) -> Result<Plan, ResolveError> {
    let mut cx = Ctx {
        mem,
        modules,
        vars,
        names: symbols.iter().map(|(k, v)| (key(k), *v)).collect(),
    };

    // Scans first: they give names the rest may use.
    let mut scans = Vec::new();
    for n in &section.nodes {
        let (name, at) = match n {
            Node::AobScan { name, .. } | Node::AobScanModule { name, .. }
                if fixed.names.contains_key(&key(name)) =>
            {
                (name, fixed.names[&key(name)])
            }
            Node::AobScan {
                name,
                pattern,
                mask,
                line,
            } => {
                let hits = aob_hits(mem, 0, u64::MAX, pattern, mask, *line)?;
                (name, unique(hits, *line)?)
            }
            Node::AobScanModule {
                name,
                module,
                pattern,
                mask,
                line,
            } => {
                let Some(m) = modules.find(module) else {
                    return err(*line, format!("module '{module}' is not loaded"));
                };
                let hits = aob_hits(mem, m.start, m.end, pattern, mask, *line)?;
                (name, unique(hits, *line)?)
            }
            _ => continue,
        };
        cx.names.insert(key(name), at);
        scans.push((name.clone(), at));
    }

    let (allocs, runs) = plan_allocs(section, &mut cx, &fixed.names)?;

    // Layout: blocks of bytes and instructions at final addresses, labels recorded.
    let mut blocks: Vec<Block> = Vec::new();
    let mut registered: Vec<(String, u32)> = Vec::new();
    let declared: std::collections::HashSet<String> = section
        .nodes
        .iter()
        .filter_map(|n| match n {
            Node::Label { name, .. } => Some(key(name)),
            _ => None,
        })
        .collect();
    for n in &section.nodes {
        match n {
            // `name:` of a declared label marks the current position; any other address
            // starts a new block there.
            Node::Address { expr, line } => {
                if let Expr::Symbol { name, offset: 0 } = expr
                    && declared.contains(&key(name))
                {
                    let Some(b) = blocks.last() else {
                        return err(*line, "a label needs an address line before it");
                    };
                    let at = b.address + b.len();
                    if cx.names.insert(key(name), at).is_some() {
                        return err(*line, format!("'{name}' is defined twice"));
                    }
                } else {
                    let address = cx.eval(expr, *line)?;
                    blocks.push(Block {
                        address,
                        line: *line,
                        items: Vec::new(),
                    });
                }
            }
            Node::Label { .. } => {}
            Node::Data { size, values, line } => {
                let bytes = data_bytes(*size, values, *line)?;
                push(&mut blocks, Item::Bytes(bytes), *line)?;
            }
            Node::Nop { count, line } => {
                push(&mut blocks, Item::Bytes(vec![0x90; *count as usize]), *line)?;
            }
            Node::ReadMem {
                address,
                size,
                line,
            } => {
                let size = match size {
                    Expr::Number(n) if (1..=MAX_READ).contains(n) => *n as usize,
                    Expr::Number(_) => {
                        return err(*line, format!("readmem: size must be 1 to {MAX_READ}"));
                    }
                    _ => return err(*line, "readmem: the size must be a number"),
                };
                let item = Item::Read {
                    address: address.clone(),
                    size,
                    line: *line,
                };
                push(&mut blocks, item, *line)?;
            }
            Node::Instruction { text, line } => {
                let (instruction, symbol) =
                    match assemble_line(text, *line).map_err(|e| ResolveError {
                        line: e.line,
                        message: e.message,
                    })? {
                        Assembled::Instruction(i) => (i, None),
                        Assembled::Symbolic {
                            instruction,
                            symbol,
                            kind,
                        } => (instruction, Some((symbol, kind))),
                    };
                let Some(b) = blocks.last() else {
                    return err(*line, "code and data need an address line before them");
                };
                let ip = b.address + b.len();
                // Sized with the symbol bound to the instruction itself, always in reach.
                let mut probe = instruction;
                if let Some((_, kind)) = &symbol {
                    bind(&mut probe, *kind, ip);
                }
                let size = encode(&probe, ip, *line)?.len();
                push(
                    &mut blocks,
                    Item::Code {
                        instruction,
                        symbol,
                        line: *line,
                        size,
                    },
                    *line,
                )?;
            }
            Node::RegisterSymbol { name, line } => registered.push((name.clone(), *line)),
            Node::Alloc { .. }
            | Node::Dealloc { .. }
            | Node::UnregisterSymbol { .. }
            | Node::AobScan { .. }
            | Node::AobScanModule { .. }
            | Node::Assert { .. } => {}
        }
    }

    for (name, line) in &registered {
        if !cx.names.contains_key(&key(name)) {
            return err(*line, format!("registersymbol: unknown name '{name}'"));
        }
    }

    // Asserts read the game as it is now.
    for n in &section.nodes {
        if let Node::Assert {
            address,
            pattern,
            mask,
            line,
        } = n
        {
            let at = cx.eval(address, *line)?;
            let mut buf = vec![0; pattern.len()];
            let got = mem.read_at(at, &mut buf);
            buf.truncate(got);
            if !matches(&buf, pattern, mask) {
                let found = if buf.is_empty() {
                    "unreadable memory".to_string()
                } else {
                    hex(&buf)
                };
                return err(*line, format!("assert failed at {at:#x}: found {found}"));
            }
        }
    }

    // Encode with every name known.
    let mut writes = Vec::new();
    let mut reads: Vec<Vec<u8>> = Vec::new();
    for b in &blocks {
        let mut new = Vec::new();
        for item in &b.items {
            match item {
                Item::Bytes(x) => new.extend_from_slice(x),
                Item::Read {
                    address,
                    size,
                    line,
                } => {
                    let bytes = match fixed.reads.get(reads.len()) {
                        Some(r) => r.clone(),
                        None => read_game(&cx, &allocs, address, *size, *line)?,
                    };
                    new.extend_from_slice(&bytes);
                    reads.push(bytes);
                }
                Item::Code {
                    instruction,
                    symbol,
                    line,
                    size,
                } => {
                    let ip = b.address + new.len() as u64;
                    let mut i = *instruction;
                    if let Some((name, kind)) = symbol {
                        bind(&mut i, *kind, cx.lookup(name, *line)?);
                    }
                    let code = encode(&i, ip, *line)?;
                    if code.len() != *size {
                        return err(
                            *line,
                            "the instruction changed size once its name was known",
                        );
                    }
                    new.extend_from_slice(&code);
                }
            }
        }
        if new.is_empty() {
            continue;
        }
        let end = b.address + new.len() as u64;
        let inside = allocs
            .iter()
            .find(|a| (a.address..a.address + a.size).contains(&b.address));
        let original = match inside {
            Some(a) => {
                if end > a.address + a.size {
                    return err(
                        b.line,
                        format!("the code does not fit '{}' ({} bytes)", a.name, a.size),
                    );
                }
                Vec::new()
            }
            None => {
                let mut buf = vec![0; new.len()];
                if mem.read_at(b.address, &mut buf) != buf.len() {
                    return err(b.line, format!("cannot read the bytes at {:#x}", b.address));
                }
                buf
            }
        };
        writes.push(Write {
            address: b.address,
            original,
            new,
        });
    }

    check_overlaps(&writes, occupied, &blocks)?;

    let mut symbols: Vec<(String, u64)> = Vec::new();
    for (n, _) in registered {
        if !symbols.iter().any(|(s, _)| s.eq_ignore_ascii_case(&n)) {
            let at = cx.names[&key(&n)];
            symbols.push((n, at));
        }
    }
    Ok(Plan {
        allocs,
        writes,
        symbols,
        scans,
        reads,
        runs,
    })
}

/// A `readmem`'s bytes: the game's memory as it is now, never one of the section's own
/// allocations (planned, not mapped yet).
fn read_game(cx: &Ctx, allocs: &[Alloc], address: &Expr, size: usize, line: u32) -> Res<Vec<u8>> {
    let at = cx.eval(address, line)?;
    let end = at.saturating_add(size as u64);
    if let Some(a) = allocs
        .iter()
        .find(|a| at < a.address + a.size && a.address < end)
    {
        return err(
            line,
            format!(
                "readmem: {at:#x} is in '{}', which this script allocates; it reads the game's memory",
                a.name
            ),
        );
    }
    let mut buf = vec![0; size];
    if cx.mem.read_at(at, &mut buf) != size {
        return err(
            line,
            format!("readmem: cannot read {size} bytes at {at:#x}: unreadable memory"),
        );
    }
    Ok(buf)
}

fn push(blocks: &mut [Block], item: Item, line: u32) -> Res<()> {
    match blocks.last_mut() {
        Some(b) => {
            b.items.push(item);
            Ok(())
        }
        None => err(line, "code and data need an address line before them"),
    }
}

fn check_overlaps(writes: &[Write], occupied: &[(u64, usize)], blocks: &[Block]) -> Res<()> {
    let line_of = |address: u64| {
        blocks
            .iter()
            .find(|b| b.address == address)
            .map_or(0, |b| b.line)
    };
    let overlap = |a: u64, al: usize, b: u64, bl: usize| a < b + bl as u64 && b < a + al as u64;
    for (i, w) in writes.iter().enumerate() {
        for &(a, l) in occupied {
            if overlap(w.address, w.new.len(), a, l) {
                return err(
                    line_of(w.address),
                    format!(
                        "the write at {:#x} overlaps code already patched at {a:#x}",
                        w.address
                    ),
                );
            }
        }
        for o in &writes[i + 1..] {
            if overlap(w.address, w.new.len(), o.address, o.new.len()) {
                return err(
                    line_of(o.address),
                    format!(
                        "the writes at {:#x} and {:#x} overlap",
                        w.address, o.address
                    ),
                );
            }
        }
    }
    Ok(())
}

/// Packs the section's allocations of a page or less into pages, and gives each larger one
/// a run of pages of its own, all within rel32 reach of their `near`; those in `fixed`
/// keep the address given there. Also returns the planned runs.
fn plan_allocs(
    section: &Section,
    cx: &mut Ctx,
    fixed: &HashMap<String, u64>,
) -> Res<(Vec<Alloc>, Vec<Run>)> {
    let wanted: Vec<_> = section
        .nodes
        .iter()
        .filter_map(|n| match n {
            Node::Alloc {
                name,
                size,
                near,
                line,
            } => Some((name, size, near, *line)),
            _ => None,
        })
        .collect();
    if wanted.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    // Default near: the first address line that resolves without an allocation or label.
    let default_near = section.nodes.iter().find_map(|n| match n {
        Node::Address { expr, line } => cx.eval(expr, *line).ok(),
        _ => None,
    });
    let mut mapped: Vec<(u64, u64)> = cx
        .mem
        .regions()
        .map_err(|e| ResolveError {
            line: wanted[0].3,
            message: format!("cannot read the memory map: {e}"),
        })?
        .iter()
        .map(|r| (r.start, r.end))
        .collect();
    // (page, bytes used) of the pages small allocations share
    let mut pages: Vec<(u64, u64)> = Vec::new();
    let mut runs: Vec<Run> = Vec::new();
    let mut out = Vec::new();
    let mut total = 0;
    for (name, size, near, line) in wanted {
        let size = cx.eval(size, line)?;
        if size == 0 || size > MAX_ALLOC {
            return err(
                line,
                format!("alloc '{name}': size must be 1 to {MAX_ALLOC:#x} bytes"),
            );
        }
        total += size;
        if total > MAX_ALLOC {
            return err(
                line,
                format!("alloc '{name}': a script allocates at most {MAX_ALLOC:#x} bytes in all"),
            );
        }
        if let Some(&address) = fixed.get(&key(name)) {
            if cx.names.insert(key(name), address).is_some() {
                return err(line, format!("'{name}' is defined twice"));
            }
            out.push(Alloc {
                name: name.clone(),
                address,
                size,
            });
            continue;
        }
        let near = match near {
            Some(e) => cx.eval(e, line)?,
            None => match default_near {
                Some(n) => n,
                None => return err(line, format!("alloc '{name}': no address to allocate near")),
            },
        };
        let shared = pages.iter_mut().find(|(p, used)| {
            used.div_ceil(ALLOC_ALIGN) * ALLOC_ALIGN + size <= PAGE
                && p.abs_diff(near) < SHARE_REACH
        });
        let address = match shared {
            Some((p, used)) => {
                let at = *p + used.div_ceil(ALLOC_ALIGN) * ALLOC_ALIGN;
                *used = at - *p + size;
                at
            }
            None => {
                let run = size.div_ceil(PAGE) * PAGE;
                let Some(&p) = free_near(near, &mapped, run).first() else {
                    return err(
                        line,
                        format!("alloc '{name}': no free {run:#x} bytes within 2 GB of {near:#x}"),
                    );
                };
                mapped.push((p, p + run));
                runs.push((p, run));
                if run == PAGE {
                    pages.push((p, size));
                }
                p
            }
        };
        if cx.names.insert(key(name), address).is_some() {
            return err(line, format!("'{name}' is defined twice"));
        }
        out.push(Alloc {
            name: name.clone(),
            address,
            size,
        });
    }
    Ok((out, runs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auto_assembler::parse;
    use crate::memory::FakeMemory;

    const BASE: u64 = 0x40_0000;
    const CODE: &[u8] = &[0x89, 0x47, 0x44, 0x48, 0x8b, 0x07, 0x90, 0x90];

    fn game(code: &[u8]) -> (FakeMemory, Modules) {
        let mut image = vec![0xcc; 0x1000];
        image[0x100..0x100 + code.len()].copy_from_slice(code);
        (
            FakeMemory::new().with_region(BASE, image),
            Modules::one("Game.exe", BASE, BASE + 0x1000, 8),
        )
    }

    fn run(text: &str, mem: &FakeMemory, mods: &Modules) -> Result<Plan, ResolveError> {
        run_with(text, mem, mods, &[])
    }

    fn run_with(
        text: &str,
        mem: &FakeMemory,
        mods: &Modules,
        occupied: &[(u64, usize)],
    ) -> Result<Plan, ResolveError> {
        let s = parse(text).unwrap();
        resolve(
            &s.enable,
            mem,
            mods,
            &HashMap::new(),
            &Vars::new(),
            occupied,
        )
    }

    #[test]
    fn aobscan_unique() {
        let (mem, mods) = game(CODE);
        let p = run(
            "[ENABLE]\naobscan(hook, 89 47 44 48 8b)\nhook:\nnop 2\n",
            &mem,
            &mods,
        )
        .unwrap();
        assert_eq!(p.writes.len(), 1);
        assert_eq!(p.writes[0].address, BASE + 0x100);
        assert_eq!(p.writes[0].original, vec![0x89, 0x47]);
        assert_eq!(p.writes[0].new, vec![0x90, 0x90]);
    }

    #[test]
    fn aobscan_none_and_twice() {
        let (mem, mods) = game(CODE);
        let e = run(
            "[ENABLE]\naobscan(h, de ad be ef)\nh:\nnop 1\n",
            &mem,
            &mods,
        )
        .unwrap_err();
        assert!(e.message.contains("0 times"), "{e}");
        assert_eq!(e.line, 2);
        let e = run("[ENABLE]\naobscan(h, cc cc cc)\nh:\nnop 1\n", &mem, &mods).unwrap_err();
        assert!(
            e.message.contains("times") && !e.message.contains(" 0 times"),
            "{e}"
        );
    }

    #[test]
    fn aobscan_wildcards_and_module() {
        let (mem, mods) = game(CODE);
        let p = run(
            "[ENABLE]\naobscanmodule(h, Game.exe, 89 ?? 44 48)\nh:\nnop 1\n",
            &mem,
            &mods,
        )
        .unwrap();
        assert_eq!(p.writes[0].address, BASE + 0x100);
        let e = run(
            "[ENABLE]\naobscanmodule(h, Other.dll, 89)\nh:\nnop 1\n",
            &mem,
            &mods,
        )
        .unwrap_err();
        assert!(e.message.contains("Other.dll"));
    }

    #[test]
    fn assert_match_and_mismatch() {
        let (mem, mods) = game(CODE);
        run(
            "[ENABLE]\nassert(Game.exe+100, 89 47 44)\nGame.exe+100:\nnop 1\n",
            &mem,
            &mods,
        )
        .unwrap();
        let e = run(
            "[ENABLE]\nassert(Game.exe+100, 89 47 45)\nGame.exe+100:\nnop 1\n",
            &mem,
            &mods,
        )
        .unwrap_err();
        assert!(e.message.contains("89 47 44"), "{e}");
    }

    #[test]
    fn module_offsets_and_unknown_names() {
        let (mem, mods) = game(CODE);
        let p = run("[ENABLE]\nGame.exe+104:\ndb 01 02\n", &mem, &mods).unwrap();
        assert_eq!(p.writes[0].address, BASE + 0x104);
        assert_eq!(p.writes[0].new, vec![1, 2]);
        let e = run("[ENABLE]\nGame.exe+104:\njmp nowhere\n", &mem, &mods).unwrap_err();
        assert_eq!((e.line, e.message.contains("nowhere")), (3, true));
        assert!(run("[ENABLE]\nGone.exe+1:\nnop 1\n", &mem, &mods).is_err());
    }

    #[test]
    fn labels_forward_and_backward() {
        let (mem, mods) = game(CODE);
        let p = run(
            "[ENABLE]\nlabel(back)\nlabel(fwd)\nGame.exe+200:\nback:\nnop 1\njmp fwd\nnop 2\nfwd:\njmp back\n",
            &mem,
            &mods,
        )
        .unwrap();
        let w = &p.writes[0];
        assert_eq!(w.new.len(), 1 + 5 + 2 + 5);
        // jmp fwd at +1 lands at +8
        assert_eq!(w.new[1], 0xe9);
        assert_eq!(i32::from_le_bytes(w.new[2..6].try_into().unwrap()), 8 - 6);
        // jmp back at +8 targets +0
        assert_eq!(w.new[8], 0xe9);
        assert_eq!(i32::from_le_bytes(w.new[9..13].try_into().unwrap()), -13);
    }

    #[test]
    fn code_cave_template() {
        let (mem, mods) = game(CODE);
        let p = run(
            "[ENABLE]\naobscan(hook, 89 47 44 48 8b)\nalloc(newmem, 128)\n\
             label(ret)\nnewmem:\nmov [rdi+44], eax\njmp ret\n\
             hook:\njmp newmem\nret:\n",
            &mem,
            &mods,
        )
        .unwrap();
        assert_eq!(p.allocs.len(), 1);
        let cave = p.allocs[0].address;
        assert!(cave.abs_diff(BASE) < 0x7fff_0000);
        let hook = p.writes.iter().find(|w| w.address == BASE + 0x100).unwrap();
        assert_eq!(hook.new[0], 0xe9);
        let rel = i32::from_le_bytes(hook.new[1..5].try_into().unwrap());
        assert_eq!(BASE as i64 + 0x100 + 5 + rel as i64, cave as i64);
        let c = p.writes.iter().find(|w| w.address == cave).unwrap();
        assert!(c.original.is_empty());
        // the cave ends with a jmp back to the instruction after the hook
        let tail = &c.new[c.new.len() - 5..];
        assert_eq!(tail[0], 0xe9);
        let rel = i32::from_le_bytes(tail[1..].try_into().unwrap());
        let end = cave + c.new.len() as u64;
        assert_eq!(end as i64 + rel as i64, (BASE + 0x105) as i64);
    }

    #[test]
    fn linked_again_at_fixed_addresses() {
        let (mem, mods) = game(CODE);
        let s = parse(
            "[ENABLE]\naobscan(hook, 89 47 44 48 8b)\nalloc(newmem, 64)\nnewmem:\nnop 1\n\
             hook:\njmp newmem\n",
        )
        .unwrap();
        let p = resolve(&s.enable, &mem, &mods, &HashMap::new(), &Vars::new(), &[]).unwrap();
        assert_eq!(p.scans, vec![("hook".to_string(), BASE + 0x100)]);
        let cave = BASE + 0x10_0000;
        let mut fixed = Fixed::from_plan(&p);
        fixed.names.insert("newmem".into(), cave);
        // The pattern is gone, but the scan's result is taken as given.
        mem.write_at(BASE + 0x100, &[0xcc; 5]).unwrap();
        let q = resolve_at(
            &s.enable,
            &mem,
            &mods,
            &HashMap::new(),
            &Vars::new(),
            &[],
            &fixed,
        )
        .unwrap();
        assert_eq!(q.allocs[0].address, cave);
        let hook = q.writes.iter().find(|w| w.address == BASE + 0x100).unwrap();
        let rel = i32::from_le_bytes(hook.new[1..5].try_into().unwrap());
        assert_eq!(BASE as i64 + 0x105 + rel as i64, cave as i64);
        // Out of reach once fixed: an error, no plan.
        fixed.names.insert("newmem".into(), BASE + 0x1_0000_0000);
        assert!(
            resolve_at(
                &s.enable,
                &mem,
                &mods,
                &HashMap::new(),
                &Vars::new(),
                &[],
                &fixed
            )
            .is_err()
        );
    }

    #[test]
    fn hook_with_nops() {
        let (mem, mods) = game(CODE);
        let p = run(
            "[ENABLE]\nalloc(newmem, 64)\nnewmem:\nnop 1\nGame.exe+100:\njmp newmem\nnop 3\n",
            &mem,
            &mods,
        )
        .unwrap();
        let hook = p.writes.iter().find(|w| w.address == BASE + 0x100).unwrap();
        assert_eq!(hook.new.len(), 8);
        assert_eq!(&hook.new[5..], &[0x90; 3]);
        assert_eq!(hook.original.len(), 8);
    }

    #[test]
    fn overlaps_are_errors() {
        let (mem, mods) = game(CODE);
        let e = run(
            "[ENABLE]\nGame.exe+100:\nnop 4\nGame.exe+102:\nnop 4\n",
            &mem,
            &mods,
        )
        .unwrap_err();
        assert!(e.message.contains("overlap"), "{e}");
        let e = run_with(
            "[ENABLE]\nGame.exe+100:\nnop 4\n",
            &mem,
            &mods,
            &[(BASE + 0x103, 5)],
        )
        .unwrap_err();
        assert!(e.message.contains("overlap"), "{e}");
    }

    #[test]
    fn allocs_share_a_page_and_big_ones_are_refused() {
        let (mem, mods) = game(CODE);
        let p = run(
            "[ENABLE]\nalloc(a, 100)\nalloc(b, 100)\nGame.exe+100:\nnop 1\n",
            &mem,
            &mods,
        )
        .unwrap();
        assert_eq!(p.allocs[0].address / PAGE, p.allocs[1].address / PAGE);
        assert!(p.allocs[1].address >= p.allocs[0].address + 100);
        assert_eq!(p.runs, vec![(p.allocs[0].address, PAGE)]);
        let e = run(
            "[ENABLE]\nalloc(a, 10001)\nGame.exe+100:\nnop 1\n",
            &mem,
            &mods,
        )
        .unwrap_err();
        assert!(e.message.contains("size"), "{e}");
        // Each fits alone, not together.
        let e = run(
            "[ENABLE]\nalloc(a, 8000)\nalloc(b, 8001)\nGame.exe+100:\nnop 1\n",
            &mem,
            &mods,
        )
        .unwrap_err();
        assert_eq!(e.line, 3, "{e}");
        assert!(e.message.contains("in all"), "{e}");
    }

    #[test]
    fn a_large_alloc_gets_its_own_pages() {
        let (mem, mods) = game(CODE);
        let p = run(
            "[ENABLE]\nalloc(a, 100)\nalloc(big, 1801)\nalloc(b, 100)\n\
             big+1800:\ndb 01\nGame.exe+100:\nnop 1\n",
            &mem,
            &mods,
        )
        .unwrap();
        let [a, big, b] = &p.allocs[..] else {
            panic!("{p:?}")
        };
        // The small ones still share a page; the large one has two pages of its own.
        assert_eq!(a.address / PAGE, b.address / PAGE);
        assert_eq!(big.address % PAGE, 0);
        assert_eq!(p.runs.len(), 2);
        assert!(p.runs.contains(&(big.address, 2 * PAGE)));
        assert!(p.runs.contains(&(a.address, PAGE)));
        assert!(!(big.address..big.address + 2 * PAGE).contains(&a.address));
        // A write at its far end is inside it, so it is a write to new memory.
        let w = p
            .writes
            .iter()
            .find(|w| w.address == big.address + 0x1800)
            .unwrap();
        assert!(w.original.is_empty());
        assert!(big.address.abs_diff(BASE) + 2 * PAGE < 0x8000_0000);
    }

    #[test]
    fn readmem_copies_the_game_into_the_cave() {
        let (mem, mods) = game(CODE);
        let text = "[ENABLE]\ndefine(INJECT, Game.exe+100)\nalloc(newmem, 100)\n\
                    label(returnhere)\nlabel(originalcode)\nnewmem:\noriginalcode:\n\
                    readmem(INJECT, 5)\njmp returnhere\nINJECT:\njmp newmem\nreturnhere:\n";
        let p = run(text, &mem, &mods).unwrap();
        let cave = p.allocs[0].address;
        let c = p.writes.iter().find(|w| w.address == cave).unwrap();
        // The original bytes, as they were before the hook overwrote them, then the jmp.
        assert_eq!(&c.new[..5], &CODE[..5]);
        assert_eq!(c.new[5], 0xe9);
        assert_eq!(c.new.len(), 10);
        assert_eq!(p.reads, vec![CODE[..5].to_vec()]);

        // Linking again uses what was read, not the game as it is then.
        let s = parse(text).unwrap();
        mem.write_at(BASE + 0x100, &[0xcc; 5]).unwrap();
        let mut fixed = Fixed::from_plan(&p);
        fixed.names.insert("newmem".into(), BASE + 0x10_0000);
        let q = resolve_at(
            &s.enable,
            &mem,
            &mods,
            &HashMap::new(),
            &Vars::new(),
            &[],
            &fixed,
        )
        .unwrap();
        let c = q
            .writes
            .iter()
            .find(|w| w.address == BASE + 0x10_0000)
            .unwrap();
        assert_eq!(&c.new[..5], &CODE[..5]);
    }

    #[test]
    fn readmem_errors() {
        let (mem, mods) = game(CODE);
        // Unreadable: past the image.
        let e = run(
            "[ENABLE]\nalloc(m, 100, Game.exe)\nm:\nreadmem(Game.exe+ffe, 4)\n",
            &mem,
            &mods,
        )
        .unwrap_err();
        assert_eq!(e.line, 4);
        assert!(e.message.contains("cannot read 4 bytes at 0x400ffe"), "{e}");
        // The script's own allocation is not the game's memory.
        let e = run(
            "[ENABLE]\nalloc(m, 100)\nlabel(l)\nm:\nl:\nnop 8\nGame.exe+200:\nreadmem(l+2, 4)\n",
            &mem,
            &mods,
        )
        .unwrap_err();
        assert_eq!(e.line, 8);
        assert!(e.message.contains("'m'"), "{e}");
        // Size: a number, 1 to MAX_READ.
        for (size, msg) in [("0", "1 to"), ("1001", "1 to"), ("x", "a number")] {
            let e = run(
                &format!("[ENABLE]\nGame.exe+200:\nreadmem(Game.exe+100, {size})\n"),
                &mem,
                &mods,
            )
            .unwrap_err();
            assert!(e.message.contains(msg), "{size}: {e}");
        }
        run(
            "[ENABLE]\nalloc(m, 1000, Game.exe)\nm:\nreadmem(Game.exe, 1000)\n",
            &mem,
            &mods,
        )
        .unwrap();
        // In a game's own memory a readmem is a plain write, its original checked.
        let p = run(
            "[ENABLE]\nGame.exe+200:\nreadmem(Game.exe+100, 3)\n",
            &mem,
            &mods,
        )
        .unwrap();
        assert_eq!(p.writes[0].new, CODE[..3].to_vec());
        assert_eq!(p.writes[0].original, vec![0xcc; 3]);
    }

    #[test]
    fn out_of_reach_branch_is_an_error() {
        let (mem, mods) = game(CODE);
        let s = parse("[ENABLE]\nGame.exe+100:\njmp far\n").unwrap();
        let mut syms = HashMap::new();
        syms.insert("far".to_string(), BASE + 0x1_0000_0000);
        let e = resolve(&s.enable, &mem, &mods, &syms, &Vars::new(), &[]).unwrap_err();
        assert_eq!(e.line, 3);
    }

    #[test]
    fn rip_relative_and_module_operands() {
        let (mem, mods) = game(CODE);
        // `[rip+N]` is absolute: encoded relative to where the line lands.
        let p = run(
            "[ENABLE]\nGame.exe+200:\nmov eax,[rip+400300]\njmp Game.exe+100\n",
            &mem,
            &mods,
        )
        .unwrap();
        let w = &p.writes[0];
        assert_eq!(&w.new[..2], &[0x8b, 0x05]);
        let rel = i32::from_le_bytes(w.new[2..6].try_into().unwrap());
        assert_eq!(BASE as i64 + 0x206 + rel as i64, 0x40_0300);
        // A module as a branch target, with an offset.
        let rel = i32::from_le_bytes(w.new[7..11].try_into().unwrap());
        assert_eq!(BASE as i64 + 0x20b + rel as i64, (BASE + 0x100) as i64);
        // Out of rel32 reach: an error, not a wrong displacement.
        let e = run(
            "[ENABLE]\nGame.exe+200:\nmov eax,[rip+500000000]\n",
            &mem,
            &mods,
        )
        .unwrap_err();
        assert_eq!(e.line, 3, "{e}");
        assert!(run("[ENABLE]\nGame.exe+200:\njmp Nope.dll+10\n", &mem, &mods).is_err());
    }

    #[test]
    fn registered_symbols_and_vars() {
        let (mem, mods) = game(CODE);
        let s = parse("[ENABLE]\nlabel(here)\nregistersymbol(here)\nGame.exe+100:\nhere:\nnop 1\n")
            .unwrap();
        let p = resolve(&s.enable, &mem, &mods, &HashMap::new(), &Vars::new(), &[]).unwrap();
        assert_eq!(p.symbols, vec![("here".to_string(), BASE + 0x100)]);
        let s = parse("[ENABLE]\nregistersymbol(nope)\nGame.exe+100:\nnop 1\n").unwrap();
        assert!(resolve(&s.enable, &mem, &mods, &HashMap::new(), &Vars::new(), &[]).is_err());
        let mut vars = Vars::new();
        vars.insert(
            "hub".into(),
            crate::location::Location {
                base: crate::location::Base::Abs(BASE + 0x108),
                offsets: vec![],
            },
        );
        let s = parse("[ENABLE]\n$hub:\nnop 1\n").unwrap();
        let p = resolve(&s.enable, &mem, &mods, &HashMap::new(), &vars, &[]).unwrap();
        assert_eq!(p.writes[0].address, BASE + 0x108);
    }
}
