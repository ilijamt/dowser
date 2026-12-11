//! Find what writes / accesses an address: hardware data watchpoints set with ptrace on
//! every thread of the target for a few seconds, then removed.

use std::collections::HashMap;
use std::io;

use serde::{Deserialize, Serialize};

use crate::disasm::{self, Found};
use crate::maps::{RangeSet, Region};
use crate::memory::Memory;
use crate::regs::Regs;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, utoipa::ToSchema)]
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

/// One watchpoint hit: the thread's registers after the instruction ran.
#[derive(Clone, Copy, Debug)]
pub struct RawHit {
    pub tid: i32,
    pub regs: Regs,
}

/// Hits grouped by instruction.
pub struct Hits {
    pub items: Vec<Item>,
    index: HashMap<u64, usize>,
    pub total: u64,
    /// The code's bitness (`disasm::bitness`).
    bitness: u32,
}

/// Stack bytes searched for return addresses at each hit.
pub const STACK_SCAN: usize = 4096;
/// Return addresses kept per hit, innermost first.
pub const MAX_FRAMES: usize = 8;
/// Distinct call stacks kept per instruction.
pub const MAX_STACKS: usize = 8;
/// Frames that tell two call stacks apart.
const STACK_KEY: usize = 4;

/// Finds return addresses on a thread's stack: values that point into executable code
/// right after a call instruction. A heuristic, like Cheat Engine's stack view: stale
/// return addresses left from earlier calls also pass, but the innermost ones are
/// usually the real callers.
pub struct Callers {
    code: RangeSet,
    checked: HashMap<u64, bool>,
    /// Stack words and code: 8 bytes and 64-bit, or 4 and 32-bit (WoW64).
    ptr_size: usize,
}

impl Callers {
    pub fn new(regions: &[Region], ptr_size: usize) -> Self {
        Self {
            code: RangeSet::merge(regions.iter().filter(|r| r.exec).map(|r| (r.start, r.end))),
            checked: HashMap::new(),
            ptr_size: if ptr_size == 4 { 4 } else { 8 },
        }
    }

    /// The return addresses on the stack at `rsp`, innermost first, each with its offset
    /// from `rsp` (where a conditional catcher can compare it).
    pub fn at(&mut self, mem: &dyn Memory, rsp: u64) -> Vec<(u64, u32)> {
        let mut stack = vec![0u8; STACK_SCAN];
        let w = self.ptr_size;
        let n = mem.read_at(rsp, &mut stack) / w * w;
        let mut out = Vec::new();
        for (i, word) in stack[..n].chunks_exact(w).enumerate() {
            let mut v = [0u8; 8];
            v[..w].copy_from_slice(word);
            let v = u64::from_le_bytes(v);
            if v < 8 || !self.code.contains(v) {
                continue;
            }
            let bits = disasm::bitness(w);
            let call = *self.checked.entry(v).or_insert_with(|| {
                let mut before = [0u8; 7];
                mem.read_at(v - 7, &mut before) == 7 && disasm::call_before(&before, v, bits)
            });
            if call {
                out.push((v, (w * i) as u32));
                if out.len() == MAX_FRAMES {
                    break;
                }
            }
        }
        out
    }
}

/// One call stack seen at an instruction, and how often.
pub struct Stack {
    pub frames: Vec<u64>,
    /// Each frame's offset from rsp, at the first hit with this stack.
    pub offsets: Vec<u32>,
    pub count: u64,
}

pub struct Item {
    /// The instruction, when it could be decoded from the bytes before rip.
    pub found: Option<Found>,
    /// rip after the instruction: the key when the instruction is unknown.
    pub next_ip: u64,
    pub count: u64,
    pub first: Regs,
    pub latest: Regs,
    /// Call stacks, most seen first once listed.
    pub stacks: Vec<Stack>,
}

impl Item {
    fn add_stack(&mut self, stack: Vec<(u64, u32)>) {
        if stack.is_empty() {
            return;
        }
        let (frames, offsets): (Vec<u64>, Vec<u32>) = stack.into_iter().unzip();
        let key = &frames[..frames.len().min(STACK_KEY)];
        if let Some(s) = self
            .stacks
            .iter_mut()
            .find(|s| &s.frames[..s.frames.len().min(STACK_KEY)] == key)
        {
            s.count += 1;
        } else if self.stacks.len() < MAX_STACKS {
            self.stacks.push(Stack {
                frames,
                offsets,
                count: 1,
            });
        }
    }
}

impl Hits {
    pub fn new(bitness: u32) -> Self {
        Self {
            items: Vec::new(),
            index: HashMap::new(),
            total: 0,
            bitness,
        }
    }

    /// Whether an instruction ending at `rip` was hit already (its code is decoded).
    pub fn contains(&self, rip: u64) -> bool {
        self.index.contains_key(&rip)
    }

    /// Records a hit; `code` is the up to 15 bytes that end at its rip (only looked at
    /// when `contains` says no), `stack` the return addresses on its stack.
    pub fn add(&mut self, hit: &RawHit, code: &[u8], stack: Vec<(u64, u32)>, req: &Request) {
        self.total += 1;
        let rip = hit.regs.rip;
        if let Some(&i) = self.index.get(&rip) {
            let it = &mut self.items[i];
            it.count += 1;
            it.latest = hit.regs;
            it.add_stack(stack);
            return;
        }
        let watch = (req.address, req.address + req.size);
        self.index.insert(rip, self.items.len());
        let mut it = Item {
            found: disasm::before(code, rip, &hit.regs, watch, self.bitness),
            next_ip: rip,
            count: 1,
            first: hit.regs,
            latest: hit.regs,
            stacks: Vec::new(),
        };
        it.add_stack(stack);
        self.items.push(it);
    }
}

/// `mem`'s debugger operations, or why it has none.
pub fn tracee(mem: &dyn Memory) -> io::Result<&dyn Tracee> {
    mem.tracee().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "not supported on this platform (x86-64 Linux only)",
        )
    })
}

/// Debugger operations on a target: hardware watchpoints and code patching.
pub trait Tracee {
    /// Watches `req` with hardware watchpoints in every thread until `stop()`, calling
    /// `on_hit` while the hitting thread is stopped. Removes them before returning.
    fn watch(
        &self,
        req: &Request,
        stop: &dyn Fn() -> bool,
        on_hit: &mut dyn FnMut(RawHit),
    ) -> io::Result<()>;

    /// Maps `size` bytes (a multiple of a page) of read-write-execute memory within
    /// ±2 GB of `near` (so `jmp rel32` from there reaches all of it) and returns its
    /// address.
    fn alloc_near(&self, near: u64, size: u64) -> io::Result<u64>;

    /// With every thread of the target stopped and stepped out of the `avoid` ranges,
    /// checks that each patch's `expect` bytes are there, then writes each `new`: changes
    /// code no thread is executing. When any check fails nothing is written.
    fn patch_code(&self, patches: &[Patch<'_>], avoid: &[(u64, u64)]) -> io::Result<()>;
}

/// One change of the game's code: `new` over `expect` at `at`.
#[derive(Clone, Copy)]
pub struct Patch<'a> {
    pub at: u64,
    pub expect: &'a [u8],
    pub new: &'a [u8],
}

/// Checks every patch's `expect` in `mem`, then writes every `new`; for a `Tracee`'s
/// `patch_code` once the threads are stopped.
pub fn apply(mem: &dyn Memory, patches: &[Patch<'_>]) -> io::Result<()> {
    for p in patches {
        let mut now = vec![0u8; p.expect.len()];
        if mem.read_at(p.at, &mut now) != now.len() || now != p.expect {
            return Err(io::Error::other(format!(
                "the code at 0x{:x} changed; nothing was written",
                p.at
            )));
        }
    }
    for p in patches {
        mem.write_at(p.at, p.new)?;
    }
    Ok(())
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
    fn patches_check_every_expected_byte_first() {
        let mem = crate::memory::FakeMemory::new().with_region(0x1000, vec![0x90; 0x100]);
        let p = |at, expect: &'static [u8]| Patch {
            at,
            expect,
            new: &[0xcc, 0xcc],
        };
        // The second patch's bytes are not what it expects: neither is written.
        assert!(apply(&mem, &[p(0x1000, &[0x90, 0x90]), p(0x1010, &[0x90, 0x00])]).is_err());
        let mut b = [0u8; 2];
        mem.read_at(0x1000, &mut b);
        assert_eq!(b, [0x90, 0x90]);
        apply(&mem, &[p(0x1000, &[0x90, 0x90])]).unwrap();
        mem.read_at(0x1000, &mut b);
        assert_eq!(b, [0xcc, 0xcc]);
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
        let mut h = Hits::new(64);
        h.add(&RawHit { tid: 1, regs }, &code, Vec::new(), &req);
        assert!(h.contains(0x2002));
        regs.gpr[2] = 7;
        // A known instruction's code is not looked at again.
        h.add(&RawHit { tid: 2, regs }, &[], Vec::new(), &req);
        assert_eq!((h.total, h.items.len(), h.items[0].count), (2, 1, 2));
        let f = h.items[0].found.as_ref().unwrap();
        assert_eq!((f.start, f.text.as_str()), (0x2000, "mov [rax],edx"));
        assert_eq!(h.items[0].latest.gpr[2], 7);
        assert_eq!(h.items[0].first.gpr[2], 0);
    }
}
