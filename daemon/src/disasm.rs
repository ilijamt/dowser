//! x86-64 decoding with iced-x86: the instruction that hit a data watchpoint, and the
//! memory viewer's disassembly.

use iced_x86::{
    Code, Decoder, DecoderError, DecoderOptions, FlowControl, Formatter, Instruction,
    InstructionInfoFactory, IntelFormatter, OpAccess, OpKind, Register,
};
use serde::Serialize;

use crate::memory::{Memory, read_pages};
use crate::modules::Modules;
use crate::regs::{Gpr, Regs};
use crate::value::{fmt_addr, hex_read};

/// Longest x86 instruction.
pub const MAX_LEN: usize = 15;

/// Code bitness for a game whose pointers are `ptr_size` bytes (4: 32-bit, WoW64).
pub fn bitness(ptr_size: usize) -> u32 {
    if ptr_size == 4 { 32 } else { 64 }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub start: u64,
    pub bytes: Vec<u8>,
    /// Intel syntax.
    pub text: String,
    /// `read`, `write` or `read-write`, for the memory operand that covers the address.
    pub access: &'static str,
    /// The memory operand's address, worked out from the registers.
    pub effective: Option<u64>,
    /// The register a catcher here most likely keeps, as the disassembly suggests it.
    pub register: Option<&'static str>,
}

/// A register's value from `r` (iced's register numbering), narrowed to its size.
fn reg_value(r: &Regs, reg: Register, next_ip: u64) -> Option<u64> {
    match reg {
        Register::RIP => return Some(next_ip),
        Register::EIP => return Some(next_ip & 0xffff_ffff),
        Register::FS => return Some(r.fs_base),
        Register::GS => return Some(r.gs_base),
        Register::ES | Register::CS | Register::SS | Register::DS => return Some(0),
        _ => {}
    }
    let v = r.gpr[Gpr::from_iced(reg)?.index()];
    // AH, CH, DH, BH are bits 8..16 of their register.
    let high = matches!(
        reg,
        Register::AH | Register::CH | Register::DH | Register::BH
    );
    let v = if high { v >> 8 } else { v };
    Some(match reg.size() {
        1 => v & 0xff,
        2 => v & 0xffff,
        4 => v & 0xffff_ffff,
        _ => v,
    })
}

fn access_name(a: OpAccess) -> Option<&'static str> {
    Some(match a {
        OpAccess::Read | OpAccess::CondRead => "read",
        OpAccess::Write | OpAccess::CondWrite => "write",
        OpAccess::ReadWrite | OpAccess::ReadCondWrite => "read-write",
        _ => return None,
    })
}

/// The instruction that ends at `next_ip`, from `code`, the bytes just before it.
///
/// A data watchpoint traps after the instruction ran, so only its end is known. Every
/// start in the last 15 bytes is tried; a candidate must decode to exactly the bytes up
/// to `next_ip` and touch memory. The longest one whose memory operand covers `watch`
/// wins (a shorter tail of the same bytes, such as one without its REX prefix, can cover
/// it too); otherwise the longest. Registers are read after the instruction, so one that changed
/// its own base register (e.g. `pop rax` through `[rax]`) can still miss the watch.
pub fn before(
    code: &[u8],
    next_ip: u64,
    regs: &Regs,
    watch: (u64, u64),
    bitness: u32,
) -> Option<Found> {
    let mut factory = InstructionInfoFactory::new();
    let mut fallback = None;
    for len in (1..=code.len().min(MAX_LEN)).rev() {
        let start = next_ip.checked_sub(len as u64)?;
        let bytes = &code[code.len() - len..];
        let mut dec = Decoder::with_ip(bitness, bytes, start, DecoderOptions::NONE);
        let ins = dec.decode();
        if ins.is_invalid() || ins.len() != len {
            continue;
        }
        let info = factory.info(&ins);
        let mut best = None;
        for m in info.used_memory() {
            let Some(access) = access_name(m.access()) else {
                continue;
            };
            let ea = m.virtual_address(0, |reg, _, _| reg_value(regs, reg, next_ip));
            let size = m.memory_size().size().max(1) as u64;
            let covers = ea.is_some_and(|a| a < watch.1 && watch.0 < a.saturating_add(size));
            if covers || best.is_none() {
                best = Some((covers, access, ea));
            }
            if covers {
                break;
            }
        }
        let Some((covers, access, effective)) = best else {
            continue;
        };
        let mut text = String::new();
        IntelFormatter::new().format(&ins, &mut text);
        let found = Found {
            start,
            bytes: bytes.to_vec(),
            text,
            access,
            effective,
            register: catch_register(&ins),
        };
        if covers {
            return Some(shed_prefixes(found, ins.code(), next_ip, bitness));
        }
        if fallback.is_none() {
            fallback = Some(shed_prefixes(found, ins.code(), next_ip, bitness));
        }
    }
    fallback
}

/// The shortest tail of `found` that decodes to the same instruction. Leading bytes that
/// change nothing (`40 ff 00` is `ff 00`, `inc dword ptr [rax]`) are far more likely the
/// end of the instruction before, as compilers do not emit an empty REX; a pointer
/// catcher placed one byte early would corrupt that instruction.
fn shed_prefixes(found: Found, code: Code, next_ip: u64, bitness: u32) -> Found {
    for len in 1..found.bytes.len() {
        let bytes = &found.bytes[found.bytes.len() - len..];
        let start = next_ip - len as u64;
        let ins = Decoder::with_ip(bitness, bytes, start, DecoderOptions::NONE).decode();
        if ins.is_invalid() || ins.len() != len || ins.code() != code {
            continue;
        }
        let mut text = String::new();
        IntelFormatter::new().format(&ins, &mut text);
        if text == found.text {
            return Found {
                start,
                bytes: bytes.to_vec(),
                ..found
            };
        }
    }
    found
}

/// Whether the bytes just before `ret` end in a call, so `ret` is a return address.
/// `before` is up to 7 bytes ending at `ret` (the longest call: REX, FF, ModRM, SIB,
/// disp32).
pub fn call_before(before: &[u8], ret: u64, bitness: u32) -> bool {
    (2..=before.len().min(7)).any(|k| {
        let code = &before[before.len() - k..];
        let ins = Decoder::with_ip(bitness, code, ret - k as u64, DecoderOptions::NONE).decode();
        !ins.is_invalid()
            && ins.len() == k
            && matches!(
                ins.flow_control(),
                FlowControl::Call | FlowControl::IndirectCall
            )
    })
}

/// `code`, placed at `ip`, as disassembly rows (a catcher's original code, patch and
/// stub): the same rows as `disassemble`, without reading the code from memory.
pub fn rows(mem: &dyn Memory, mods: &Modules, code: &[u8], ip: u64) -> Vec<Row> {
    let w = Window {
        bytes: code.iter().copied().map(Some).collect(),
        lo: ip,
        bitness: bitness(mods.ptr_size),
    };
    let mut f = IntelFormatter::new();
    let mut out = Vec::new();
    let mut i = 0;
    while i < code.len() {
        let row = w.row(i, mem, mods, &mut f);
        i += row.len;
        out.push(row);
    }
    out
}

const PAGE: u64 = 4096;

/// Most instructions one disassembly lists.
pub const MAX_ROWS: usize = 256;

/// One row of the memory viewer's disassembly.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub address: String,
    /// `module+offset` inside a module's image.
    #[serde(rename = "static", skip_serializing_if = "Option::is_none")]
    pub static_name: Option<String>,
    /// Hex, space-separated; `??` for bytes that could not be read.
    pub bytes: String,
    /// Intel syntax; `??` for bytes that could not be read (or an instruction they cut
    /// off), `(bad)` for a byte that starts no instruction.
    pub text: String,
    pub len: usize,
    /// Where a branch or call goes: its operand, or the pointer an indirect one reads
    /// from a fixed address (an import slot).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_static: Option<String>,
    /// A memory operand's fixed address (RIP-relative or absolute).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operand: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operand_static: Option<String>,
    /// The memory operand's size in bytes, when it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operand_size: Option<usize>,
    /// The register a pointer catcher here most likely keeps: the memory operand's base,
    /// else the first register operand (64-bit name; never rsp or rip).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub register: Option<&'static str>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct Disassembly {
    /// The first row's address.
    pub address: String,
    /// The address right after the last row.
    pub next: String,
    pub items: Vec<Row>,
}

/// What the bytes at one place hold.
enum Piece {
    Ins(Instruction),
    /// Readable bytes that do not decode, and the text for them.
    Bad(usize, &'static str),
    /// A byte that could not be read.
    Unread,
}

/// Bytes read around the requested address.
struct Window {
    bytes: Vec<Option<u8>>,
    /// The address of `bytes[0]`.
    lo: u64,
    bitness: u32,
}

impl Window {
    fn piece(&self, i: usize) -> Piece {
        if self.bytes[i].is_none() {
            return Piece::Unread;
        }
        let run: Vec<u8> = self.bytes[i..]
            .iter()
            .take(MAX_LEN)
            .map_while(|b| *b)
            .collect();
        let mut dec =
            Decoder::with_ip(self.bitness, &run, self.lo + i as u64, DecoderOptions::NONE);
        let ins = dec.decode();
        if !ins.is_invalid() {
            return Piece::Ins(ins);
        }
        let cut = dec.last_error() == DecoderError::NoMoreBytes
            && self.bytes.get(i + run.len()).is_some_and(Option::is_none);
        if cut {
            Piece::Bad(run.len(), "??")
        } else {
            Piece::Bad(1, "(bad)")
        }
    }

    /// The length of the instruction at `i`, if one decodes there.
    fn ins_len(&self, i: usize) -> Option<usize> {
        match self.piece(i) {
            Piece::Ins(ins) => Some(ins.len()),
            _ => None,
        }
    }

    /// The starts of up to `want` instructions that run into `at` exactly.
    ///
    /// x86 code cannot be decoded backwards, so every start before `at` is tried and
    /// the one whose instructions land on `at` from furthest away wins: decoding falls
    /// into step with the real instructions after a few, so the longest run is the
    /// likeliest to be the real code (padding between functions can still mislead it).
    fn before(&self, at: usize, want: usize) -> Vec<usize> {
        // reach[p]: how many instructions from p land on `at`; 0 when they miss it.
        let mut reach = vec![0usize; at];
        for p in (0..at).rev() {
            if let Some(n) = self.ins_len(p).map(|l| p + l) {
                reach[p] = match n.cmp(&at) {
                    std::cmp::Ordering::Equal => 1,
                    std::cmp::Ordering::Less if reach[n] > 0 => reach[n] + 1,
                    _ => 0,
                };
            }
        }
        let Some(mut p) = (0..at).find(|&p| reach[p] > 0) else {
            return Vec::new();
        };
        let mut starts = Vec::new();
        while p < at {
            starts.push(p);
            p += self.ins_len(p).expect("on the chain");
        }
        starts.split_off(starts.len().saturating_sub(want))
    }

    fn row(&self, i: usize, mem: &dyn Memory, mods: &Modules, f: &mut IntelFormatter) -> Row {
        let addr = self.lo + i as u64;
        let hex = |n: usize| hex_read(self.bytes[i..i + n].iter().copied(), " ");
        let base = |len: usize, text: &str| Row {
            address: fmt_addr(addr),
            static_name: mods.static_name(addr),
            bytes: hex(len),
            text: text.into(),
            len,
            ..Row::default()
        };
        let ins = match self.piece(i) {
            Piece::Ins(ins) => ins,
            Piece::Bad(n, text) => return base(n, text),
            Piece::Unread => return base(1, "??"),
        };
        let mut text = String::new();
        f.format(&ins, &mut text);
        let mut row = base(ins.len(), &text);

        let kinds: Vec<OpKind> = (0..ins.op_count()).map(|k| ins.op_kind(k)).collect();
        let mut target = kinds
            .iter()
            .any(|k| {
                matches!(
                    k,
                    OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64
                )
            })
            .then(|| ins.near_branch_target());
        let operand = if !kinds.contains(&OpKind::Memory) {
            None
        } else if ins.is_ip_rel_memory_operand() {
            Some(ins.ip_rel_memory_address())
        } else if ins.memory_base() == Register::None
            && ins.memory_index() == Register::None
            // fs: and gs: point into thread blocks: not a fixed address.
            && matches!(ins.segment_prefix(), Register::None | Register::DS)
        {
            Some(ins.memory_displacement64())
        } else {
            None
        };
        if let Some(op) = operand {
            let size = ins.memory_size().size();
            row.operand_size = (size > 0).then_some(size);
            if matches!(
                ins.flow_control(),
                FlowControl::IndirectBranch | FlowControl::IndirectCall
            ) {
                let mut p = [0u8; 8];
                let n = mods.ptr_size.min(8);
                if mem.read_at(op, &mut p[..n]) == n {
                    target = Some(u64::from_le_bytes(p)).filter(|&t| t != 0);
                }
            }
            row.operand = Some(fmt_addr(op));
            row.operand_static = mods.static_name(op);
        }
        if let Some(t) = target {
            row.target = Some(fmt_addr(t));
            row.target_static = mods.static_name(t);
        }
        row.register = catch_register(&ins);
        row
    }
}

/// The general register a catcher at `ins` is most likely meant to keep: the object a
/// store or load goes through (`rsi` for `mov [rsi+80h],r8d`), else the register it
/// writes or reads (`r8` for `mov r8d,[rip+x]`). rsp is skipped: a stack slot's base
/// is rarely the value wanted.
fn catch_register(ins: &Instruction) -> Option<&'static str> {
    let usable = |r: Register| Gpr::from_iced(r).filter(|&g| g != Gpr::RSP).map(Gpr::name);
    let base = (0..ins.op_count())
        .any(|k| ins.op_kind(k) == OpKind::Memory)
        .then(|| usable(ins.memory_base()))
        .flatten();
    base.or_else(|| {
        (0..ins.op_count())
            .filter(|&k| ins.op_kind(k) == OpKind::Register)
            .find_map(|k| usable(ins.op_register(k)))
    })
}

/// `count` rows of code from `addr`; with `before`, the first up to `before` of them are
/// the instructions that lead to `addr` (for scrolling up). Decoded as 32-bit code when
/// the game is 32-bit (`mods.ptr_size` 4).
pub fn disassemble(
    mem: &dyn Memory,
    mods: &Modules,
    addr: u64,
    before: usize,
    count: usize,
) -> Disassembly {
    let bitness = bitness(mods.ptr_size);
    let mut f = IntelFormatter::new();
    let lo = addr.saturating_sub((before * MAX_LEN) as u64);
    let back = Window {
        bytes: read_pages(mem, lo, (addr - lo) as usize + MAX_LEN),
        lo,
        bitness,
    };
    let starts = back.before((addr - lo) as usize, before);
    let mut items: Vec<Row> = starts
        .iter()
        .map(|&p| back.row(p, mem, mods, &mut f))
        .collect();

    // Each row takes at most MAX_LEN bytes, so one read covers the rest unless a hole
    // stops it; a hole is one row up to the next readable memory, and reading goes on there.
    let mut a = addr;
    while items.len() < count {
        let w = Window {
            bytes: read_pages(mem, a, (count - items.len()) * MAX_LEN),
            lo: a,
            bitness,
        };
        let mut i = 0;
        while items.len() < count && w.bytes.get(i).is_some_and(Option::is_some) {
            let row = w.row(i, mem, mods, &mut f);
            i += row.len;
            items.push(row);
        }
        a += i as u64;
        if items.len() == count {
            break;
        }
        let Some(next) = readable_after(mem, a) else {
            break;
        };
        items.push(Row {
            address: fmt_addr(a),
            static_name: mods.static_name(a),
            bytes: "??".into(),
            text: "??".into(),
            len: (next - a) as usize,
            ..Row::default()
        });
        a = next;
    }
    Disassembly {
        address: fmt_addr(starts.first().map_or(addr, |&p| lo + p as u64)),
        next: fmt_addr(a),
        items,
    }
}

/// Where readable memory starts again after the unreadable byte at `a`: the next page
/// inside a readable mapping (a page that failed to read), else the next readable
/// mapping; None past the last one.
fn readable_after(mem: &dyn Memory, a: u64) -> Option<u64> {
    let page = (a / PAGE + 1) * PAGE;
    let regions = mem.regions().ok()?;
    let r = regions.iter().find(|r| r.read && r.end > a)?;
    Some(if r.start <= a {
        page.min(r.end)
    } else {
        r.start
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_return_addresses() {
        // call rel32, call rax, call [rip+x], call qword [rbx+8]
        assert!(call_before(&[0x90, 0x90, 0xe8, 1, 2, 3, 4], 0x1000, 64));
        assert!(call_before(&[0xff, 0xd0], 0x1000, 64));
        assert!(call_before(&[0x90, 0xff, 0x15, 0, 1, 0, 0], 0x1000, 64));
        assert!(call_before(
            &[0x90, 0x90, 0x90, 0x90, 0xff, 0x53, 0x08],
            0x1000,
            64
        ));
        // mov eax,ebx; a jmp
        assert!(!call_before(&[0x90, 0x89, 0xd8], 0x1000, 64));
        assert!(!call_before(&[0xe9, 1, 2, 3, 4], 0x1000, 64));
        // A far call exists only in 32-bit code.
        let far = [0x9a, 1, 2, 3, 4, 5, 6];
        assert!(call_before(&far, 0x1000, 32));
        assert!(!call_before(&far, 0x1000, 64));
    }

    #[test]
    fn decodes_32_bit_code() {
        // 48 89 10: mov [rax],rdx in 64-bit code; in 32-bit code `dec eax` and then
        // mov [eax],edx, the instruction that wrote.
        let mut buf = vec![0xcc; MAX_LEN - 3];
        buf.extend_from_slice(&[0x48, 0x89, 0x10]);
        let next_ip = 0x1000 + buf.len() as u64;
        let f = before(&buf, next_ip, &regs(&[(RAX, 0x5000)]), (0x5000, 0x5004), 32)
            .expect("an instruction");
        assert_eq!((f.text.as_str(), f.bytes.len()), ("mov [eax],edx", 2));
        assert_eq!((f.effective, f.register), (Some(0x5000), Some("rax")));
    }

    const RAX: usize = 0;
    const RCX: usize = 1;
    const RBX: usize = 3;

    fn regs(set: &[(usize, u64)]) -> Regs {
        let mut r = Regs::default();
        for &(i, v) in set {
            r.gpr[i] = v;
        }
        r
    }

    /// `code` ends at `next_ip`, with junk in front so earlier starts are tried too.
    fn run(code: &[u8], regs: &Regs, watch: u64, size: u64) -> Found {
        let mut buf = vec![0xcc; MAX_LEN - code.len()];
        buf.extend_from_slice(code);
        let next_ip = 0x1000 + buf.len() as u64;
        before(&buf, next_ip, regs, (watch, watch + size), 64).expect("an instruction")
    }

    #[test]
    fn mov_store_with_index() {
        // mov [rax+rcx*4+0x40], edx
        let f = run(
            &[0x89, 0x54, 0x88, 0x40],
            &regs(&[(RAX, 0x5000), (RCX, 3)]),
            0x504c,
            4,
        );
        assert_eq!(f.text, "mov [rax+rcx*4+40h],edx");
        assert_eq!((f.access, f.effective), ("write", Some(0x504c)));
        assert_eq!(f.start, 0x1000 + (MAX_LEN - 4) as u64);
    }

    #[test]
    fn add_to_memory_is_read_write() {
        // add dword ptr [rbx+8], 1
        let f = run(
            &[0x83, 0x43, 0x08, 0x01],
            &regs(&[(RBX, 0x7000)]),
            0x7008,
            4,
        );
        assert_eq!((f.access, f.effective), ("read-write", Some(0x7008)));
    }

    #[test]
    fn load_is_a_read() {
        // mov eax, [rbx+0x10]
        let f = run(&[0x8b, 0x43, 0x10], &regs(&[(RBX, 0x9000)]), 0x9010, 4);
        assert_eq!(f.text, "mov eax,[rbx+10h]");
        assert_eq!(f.access, "read");
    }

    #[test]
    fn push_writes_the_stack() {
        // push rax: writes [rsp] after rsp moved down, so rsp now points at it.
        let mut r = regs(&[(RAX, 1)]);
        r.gpr[4] = 0x8ff8;
        let f = run(&[0x50], &r, 0x8ff8, 8);
        assert_eq!((f.text.as_str(), f.access), ("push rax", "write"));
    }

    #[test]
    fn rep_movs_writes_rdi() {
        // rep movsb: after one step rdi has moved past the byte it wrote, so the
        // recomputed address misses; the instruction is still found.
        let r = regs(&[(RCX, 5)]);
        let f = run(&[0xf3, 0xa4], &r, 0x2000, 1);
        assert_eq!(f.text, "rep movsb [rdi],[rsi]");
    }

    #[test]
    fn gs_relative() {
        // mov rax, gs:[0x30] (Wine's TEB)
        let r = Regs {
            gs_base: 0x7ffe_0000,
            ..Regs::default()
        };
        let f = run(
            &[0x65, 0x48, 0x8b, 0x04, 0x25, 0x30, 0, 0, 0],
            &r,
            0x7ffe_0030,
            8,
        );
        assert_eq!(f.effective, Some(0x7ffe_0030));
    }

    #[test]
    fn prefers_the_candidate_that_covers_the_address() {
        // 48 89 41 08 is mov [rcx+8],rax; its tail 89 41 08 alone is mov [rcx+8],eax,
        // which covers the address too. The REX prefix belongs to the instruction.
        let f = run(
            &[0x48, 0x89, 0x41, 0x08],
            &regs(&[(RCX, 0x3000)]),
            0x3008,
            8,
        );
        assert_eq!(f.text, "mov [rcx+8],rax");
        assert_eq!(f.effective, Some(0x3008));
    }

    #[test]
    fn leaves_an_empty_rex_to_the_instruction_before() {
        // mov rax,[rsp+40h] then inc dword ptr [rax]: the 40 before ff 00 is the mov's
        // displacement, seen on the Deck (a hook placed there crashed the target).
        let f = run(
            &[0x48, 0x8b, 0x44, 0x24, 0x40, 0xff, 0x00],
            &regs(&[(RAX, 0x5000)]),
            0x5000,
            4,
        );
        assert_eq!(f.text, "inc dword ptr [rax]");
        assert_eq!(f.bytes, [0xff, 0x00]);
    }

    use crate::memory::FakeMemory;

    /// Game.exe at 0x1000..0x3000: code at 0x1000, an import slot at 0x2000 holding
    /// 0x1100.
    fn game() -> (FakeMemory, Modules) {
        let mut image = vec![0xcc; 0x2000];
        let code: &[u8] = &[
            0x48, 0x8b, 0x05, 0xf9, 0x0f, 0x00, 0x00, // 0x1000 mov rax,[rip+0xff9] = [0x2000]
            0xe8, 0xf4, 0x00, 0x00, 0x00, // 0x1007 call 0x1100
            0x74, 0x02, // 0x100c je 0x1010
            0xff, 0x25, 0xec, 0x0f, 0x00, 0x00, // 0x100e jmp [rip+0xfec] = [0x2000]
            0xc3, // 0x1014 ret
            0x65, 0x48, 0x8b, 0x04, 0x25, 0x30, 0, 0, 0, // 0x1015 mov rax,gs:[30h]
        ];
        image[..code.len()].copy_from_slice(code);
        image[0x1000..0x1008].copy_from_slice(&0x1100u64.to_le_bytes());
        (
            FakeMemory::new().with_region(0x1000, image),
            Modules::one("Game.exe", 0x1000, 0x3000, 8),
        )
    }

    #[test]
    fn lists_branches_and_fixed_operands() {
        let (mem, mods) = game();
        let d = disassemble(&mem, &mods, 0x1000, 0, 6);
        assert_eq!((d.address.as_str(), d.next.as_str()), ("0x1000", "0x101e"));
        let it = &d.items;
        assert_eq!(it.len(), 6);
        assert_eq!(it[0].text, "mov rax,[2000h]");
        assert_eq!(it[0].bytes, "48 8b 05 f9 0f 00 00");
        assert_eq!(it[0].static_name.as_deref(), Some("Game.exe+0x0"));
        assert_eq!(it[0].operand.as_deref(), Some("0x2000"));
        assert_eq!(it[0].operand_static.as_deref(), Some("Game.exe+0x1000"));
        assert_eq!((it[0].operand_size, &it[0].target), (Some(8), &None));

        assert_eq!(it[1].text, "call 0000000000001100h");
        assert_eq!(it[1].target.as_deref(), Some("0x1100"));
        assert_eq!(it[1].target_static.as_deref(), Some("Game.exe+0x100"));
        assert_eq!(it[1].operand, None);
        assert_eq!(it[2].target.as_deref(), Some("0x1010"));

        // An indirect jump through a fixed slot goes where the slot points.
        assert_eq!(it[3].operand.as_deref(), Some("0x2000"));
        assert_eq!(it[3].target.as_deref(), Some("0x1100"));
        assert_eq!((it[4].text.as_str(), it[4].len), ("ret", 1));
        // gs: is the thread block, not an address.
        assert_eq!((it[5].len, &it[5].operand), (9, &None));
    }

    #[test]
    fn suggests_the_register_to_catch() {
        let code: &[u8] = &[
            0x44, 0x89, 0x86, 0x80, 0, 0, 0, // mov [rsi+80h],r8d: the base
            0x48, 0x89, 0x44, 0x24, 0x28, // mov [rsp+28h],rax: not rsp, the source
            0x48, 0x8b, 0x05, 0, 0, 0, 0, // mov rax,[rip]: not rip, the destination
            0x48, 0x8b, 0xd3, // mov rdx,rbx
            0xe8, 0, 0, 0, 0,    // call: none
            0xc3, // ret: none
        ];
        let mem = FakeMemory::new().with_region(0x1000, code.to_vec());
        let d = disassemble(&mem, &Modules::default(), 0x1000, 0, 6);
        let regs: Vec<_> = d.items.iter().map(|r| r.register).collect();
        assert_eq!(
            regs,
            [
                Some("rsi"),
                Some("rax"),
                Some("rax"),
                Some("rdx"),
                None,
                None
            ]
        );
    }

    #[test]
    fn steps_back_onto_the_instructions_before() {
        let (mem, mods) = game();
        let d = disassemble(&mem, &mods, 0x1014, 2, 3);
        assert_eq!(d.address, "0x100c");
        let at: Vec<_> = d.items.iter().map(|r| r.address.as_str()).collect();
        assert_eq!(at, ["0x100c", "0x100e", "0x1014"]);
        // Nothing readable before the module: no rows before it.
        let d = disassemble(&mem, &mods, 0x1000, 4, 4);
        assert_eq!(
            (d.address.as_str(), d.items[0].address.as_str()),
            ("0x1000", "0x1000")
        );
        assert_eq!(d.items.len(), 4);
    }

    #[test]
    fn unreadable_pages_become_one_row() {
        // nop, then a 7-byte mov cut off by an unmapped page, then nop after it.
        let mut a = vec![0x90; 0x1000];
        a[0xffd..].copy_from_slice(&[0x48, 0x8b, 0x05]);
        let mem = FakeMemory::new()
            .with_region(0x4000, a)
            .with_region(0x6000, vec![0x90; 0x1000]);
        let mods = Modules::default();
        let d = disassemble(&mem, &mods, 0x4ffc, 0, 4);
        let rows: Vec<_> = d
            .items
            .iter()
            .map(|r| (r.address.as_str(), r.bytes.as_str(), r.text.as_str(), r.len))
            .collect();
        assert_eq!(
            rows,
            [
                ("0x4ffc", "90", "nop", 1),
                ("0x4ffd", "48 8b 05", "??", 3),
                ("0x5000", "??", "??", 0x1000),
                ("0x6000", "90", "nop", 1),
            ]
        );
        assert_eq!(rows.iter().filter(|r| r.0 == "0x6000").count(), 1);
    }
}
