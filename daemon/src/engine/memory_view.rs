//! The memory viewer: raw bytes around an address, with the mappings they lie in, or
//! the code there.

use std::fmt::Write as _;

use serde::Serialize;

use super::{Engine, Error, Result, fmt_addr};
use crate::disasm::{self, Disassembly, MAX_ROWS};
use crate::memory::read_pages;

/// Most bytes one request reads.
pub const MAX_VIEW: usize = 64 << 10;

#[derive(Serialize, utoipa::ToSchema)]
pub struct MemRegion {
    pub start: String,
    pub end: String,
    /// `rwxp`, as in /proc/<pid>/maps.
    pub perms: String,
    pub path: String,
}

#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MemoryView {
    /// The first byte's address.
    pub address: String,
    /// Two hex digits per byte; `??` for a byte that could not be read.
    pub data: String,
    pub regions: Vec<MemRegion>,
    pub pointer_size: usize,
}

impl Engine {
    /// Reads `length` bytes at `address` (`0x...` or `module+offset`).
    pub fn read_memory(&self, address: &str, length: usize) -> Result<MemoryView> {
        if !(1..=MAX_VIEW).contains(&length) {
            return Err(Error::BadRequest(format!(
                "the length must be 1 to {MAX_VIEW} bytes"
            )));
        }
        let (r, start) = self.address(address)?;
        let (mem, ptr_size) = (r.mem.clone(), r.ptr_size());

        let end = start
            .checked_add(length as u64)
            .ok_or_else(|| Error::BadRequest("the range runs past the end of memory".into()))?;

        let mut data = String::with_capacity(length * 2);
        for b in read_pages(&*mem, start, length) {
            match b {
                Some(b) => {
                    let _ = write!(data, "{b:02x}");
                }
                None => data.push_str("??"),
            }
        }

        let regions = mem
            .regions()
            .map_err(|e| Error::Failed(format!("reading the memory map: {e}")))?
            .into_iter()
            .filter(|r| r.start < end && start < r.end)
            .map(|r| MemRegion {
                start: fmt_addr(r.start),
                end: fmt_addr(r.end),
                perms: format!(
                    "{}{}{}{}",
                    if r.read { 'r' } else { '-' },
                    if r.write { 'w' } else { '-' },
                    if r.exec { 'x' } else { '-' },
                    if r.shared { 's' } else { 'p' },
                ),
                path: r.path,
            })
            .collect();
        Ok(MemoryView {
            address: fmt_addr(start),
            data,
            regions,
            pointer_size: ptr_size,
        })
    }

    /// `count` instructions at `address` (as `read_memory` takes it), the first up to
    /// `before` of them leading to it.
    pub fn disassemble(&self, address: &str, count: usize, before: usize) -> Result<Disassembly> {
        if !(1..=MAX_ROWS).contains(&count) || before > count {
            return Err(Error::BadRequest(format!(
                "count must be 1 to {MAX_ROWS}, and before at most count"
            )));
        }
        let (r, start) = self.address(address)?;
        Ok(disasm::disassemble(&*r.mem, &r.mods, start, before, count))
    }
}
