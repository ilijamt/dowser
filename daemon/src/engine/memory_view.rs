//! The memory viewer: raw bytes around an address, with the mappings they lie in.

use std::fmt::Write as _;

use serde::Serialize;

use super::{Engine, Error, Result, fmt_addr};
use crate::location::Location;

/// Most bytes one request reads.
pub const MAX_VIEW: usize = 64 << 10;
const PAGE: u64 = 4096;

#[derive(Serialize)]
pub struct MemRegion {
    pub start: String,
    pub end: String,
    /// `rwxp`, as in /proc/<pid>/maps.
    pub perms: String,
    pub path: String,
}

#[derive(Serialize)]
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
        let loc = Location::parse(address, &[]).map_err(Error::BadRequest)?;
        let (mem, start, ptr_size) = {
            let mut st = self.lock();
            let vars = st.vars.clone();
            let t = st
                .target
                .as_mut()
                .ok_or_else(|| Error::BadRequest("attach to a process first".into()))?;
            let mem = t.mem.clone();
            let mods = t.modules(loc.needs_module_in(&vars).into_iter());
            let start = loc
                .resolve_in(&*mem, mods, &vars)
                .ok_or_else(|| Error::BadRequest(format!("no module for {address:?}")))?;
            (mem, start, mods.ptr_size)
        };
        let end = start
            .checked_add(length as u64)
            .ok_or_else(|| Error::BadRequest("the range runs past the end of memory".into()))?;

        // Page by page, so an unmapped page in the middle does not hide what follows.
        let mut data = String::with_capacity(length * 2);
        let mut buf = vec![0u8; PAGE as usize];
        let mut a = start;
        while a < end {
            let stop = ((a / PAGE + 1) * PAGE).min(end);
            let want = (stop - a) as usize;
            let n = mem.read_at(a, &mut buf[..want]);
            for b in &buf[..n] {
                let _ = write!(data, "{b:02x}");
            }
            data.push_str(&"??".repeat(want - n));
            a = stop;
        }

        let regions = mem
            .regions()
            .map_err(|e| Error::BadRequest(format!("reading the memory map: {e}")))?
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
}
