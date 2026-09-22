//! Access to a target's memory, behind a trait so the scanner can run against a fake.

use std::io;

use crate::maps::Region;
#[cfg(feature = "debugger")]
use crate::trace::Tracee;

#[cfg(any(test, feature = "fake"))]
mod fake;
#[cfg(any(test, feature = "fake"))]
pub use fake::FakeMemory;

pub trait Memory: Send + Sync {
    /// Current memory map of the target.
    fn regions(&self) -> io::Result<Vec<Region>>;

    /// Reads as much of `buf` as possible starting at `addr` and returns the number of
    /// bytes read. A short read is normal: the target may unmap memory at any time.
    fn read_at(&self, addr: u64, buf: &mut [u8]) -> usize;

    fn write_at(&self, addr: u64, buf: &[u8]) -> io::Result<()>;

    /// False once the attached process has exited.
    fn alive(&self) -> bool;

    /// Stops the target (all its threads) until `resume`.
    fn pause(&self) -> io::Result<()> {
        Ok(())
    }

    fn resume(&self) {}

    /// Ends the target at once.
    fn kill(&self) -> io::Result<()> {
        Err(io::Error::other("this process cannot be killed"))
    }

    /// Debugger operations, where the target supports them.
    #[cfg(feature = "debugger")]
    fn tracee(&self) -> Option<&dyn Tracee> {
        None
    }
}

const PAGE: u64 = 4096;

/// `len` bytes at `addr`, read page by page so an unreadable page does not hide the
/// ones after it; `None` for a byte that could not be read.
pub fn read_pages(mem: &dyn Memory, addr: u64, len: usize) -> Vec<Option<u8>> {
    let end = addr.saturating_add(len as u64);
    let mut out = Vec::with_capacity(len);
    let mut buf = vec![0u8; PAGE as usize];
    let mut a = addr;
    while a < end {
        let stop = ((a / PAGE).saturating_add(1).saturating_mul(PAGE)).min(end);
        let want = (stop - a) as usize;
        let n = mem.read_at(a, &mut buf[..want]);
        out.extend(buf[..n].iter().map(|&b| Some(b)));
        out.resize(out.len() + want - n, None);
        a = stop;
    }
    out
}

/// Pauses the target for its lifetime, so it resumes even if the scan panics.
pub struct Paused<'a>(&'a dyn Memory);

impl<'a> Paused<'a> {
    pub fn new(mem: &'a dyn Memory) -> io::Result<Self> {
        mem.pause()?;
        Ok(Self(mem))
    }
}

impl Drop for Paused<'_> {
    fn drop(&mut self) {
        self.0.resume();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_short_reads_and_writes() {
        let m = FakeMemory::new().with_region(0x1000, (0..=255).collect());
        let mut buf = [0u8; 8];
        assert_eq!(m.read_at(0x10fc, &mut buf), 4); // region end
        assert_eq!(&buf[..4], &[252, 253, 254, 255]);
        assert_eq!(m.read_at(0x2000, &mut buf), 0); // unmapped

        m.add_hole(0x1004, 0x1008);
        assert_eq!(m.read_at(0x1000, &mut buf), 4);
        assert_eq!(m.read_at(0x1005, &mut buf), 0);

        m.write_at(0x1010, &[9, 9]).unwrap();
        assert_eq!(m.read_at(0x1010, &mut buf[..2]), 2);
        assert_eq!(&buf[..2], &[9, 9]);
        assert!(m.write_at(0x10ff, &[1, 2]).is_err());
    }
}
