//! Find what writes / accesses an address: hardware data watchpoints set with ptrace on
//! every thread of the target for a few seconds, then removed.

use std::collections::HashMap;
use std::io;

use serde::{Deserialize, Serialize};

use crate::disasm::{self, Found};
use crate::memory::Memory;
use crate::regs::Regs;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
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
#[derive(Default)]
pub struct Hits {
    pub items: Vec<Item>,
    index: HashMap<u64, usize>,
    pub total: u64,
}

pub struct Item {
    /// The instruction, when it could be decoded from the bytes before rip.
    pub found: Option<Found>,
    /// rip after the instruction: the key when the instruction is unknown.
    pub next_ip: u64,
    pub count: u64,
    pub first: Regs,
    pub latest: Regs,
}

impl Hits {
    /// Records a hit; `code` is the up to 15 bytes that end at its rip.
    pub fn add(&mut self, hit: &RawHit, code: &[u8], req: &Request) {
        self.total += 1;
        let rip = hit.regs.rip;
        if let Some(&i) = self.index.get(&rip) {
            let it = &mut self.items[i];
            it.count += 1;
            it.latest = hit.regs;
            return;
        }
        let watch = (req.address, req.address + req.size);
        self.index.insert(rip, self.items.len());
        self.items.push(Item {
            found: disasm::before(code, rip, &hit.regs, watch),
            next_ip: rip,
            count: 1,
            first: hit.regs,
            latest: hit.regs,
        });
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

    /// Maps one read-write-execute page within ±2 GB of `near` (so `jmp rel32` from
    /// there reaches it) and returns its address.
    fn alloc_near(&self, near: u64) -> io::Result<u64>;

    /// With every thread of the target stopped and stepped out of the `avoid` ranges,
    /// writes each `(address, bytes)`: changes code no thread is executing.
    fn patch_code(&self, writes: &[(u64, &[u8])], avoid: &[(u64, u64)]) -> io::Result<()>;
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
        let mut h = Hits::default();
        h.add(&RawHit { tid: 1, regs }, &code, &req);
        regs.gpr[2] = 7;
        h.add(&RawHit { tid: 2, regs }, &code, &req);
        assert_eq!((h.total, h.items.len(), h.items[0].count), (2, 1, 2));
        let f = h.items[0].found.as_ref().unwrap();
        assert_eq!((f.start, f.text.as_str()), (0x2000, "mov [rax],edx"));
        assert_eq!(h.items[0].latest.gpr[2], 7);
        assert_eq!(h.items[0].first.gpr[2], 0);
    }
}
