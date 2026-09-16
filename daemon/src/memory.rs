//! Access to a target's memory, behind a trait so the scanner can run against a fake.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

use crate::maps::{Region, parse_maps};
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

    /// Ends the target at once (SIGKILL).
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

/// A live process, accessed through `/proc/<pid>/mem`.
///
/// The fd is opened once at attach and kept: it stays bound to that process's memory,
/// so a reused PID can never receive reads or writes.
pub struct ProcMemory {
    pid: i32,
    start_time: u64,
    mem: File,
}

impl ProcMemory {
    pub fn open(pid: i32) -> io::Result<Self> {
        let start_time = start_time(pid)?;
        let mem = File::options()
            .read(true)
            .write(true)
            .open(format!("/proc/{pid}/mem"))?;
        Ok(Self {
            pid,
            start_time,
            mem,
        })
    }
}

impl Memory for ProcMemory {
    fn regions(&self) -> io::Result<Vec<Region>> {
        self.ensure_alive()?;
        let text = std::fs::read_to_string(format!("/proc/{}/maps", self.pid))?;
        Ok(parse_maps(&text))
    }

    fn read_at(&self, addr: u64, buf: &mut [u8]) -> usize {
        let mut done = 0;
        while done < buf.len() {
            match self.mem.read_at(&mut buf[done..], addr + done as u64) {
                Ok(0) => break,
                Ok(n) => done += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        done
    }

    fn write_at(&self, addr: u64, buf: &[u8]) -> io::Result<()> {
        self.mem.write_all_at(buf, addr)
    }

    fn alive(&self) -> bool {
        start_time(self.pid).is_ok_and(|t| t == self.start_time)
    }

    fn pause(&self) -> io::Result<()> {
        self.signal(libc::SIGSTOP)
    }

    fn resume(&self) {
        let _ = self.signal(libc::SIGCONT);
    }

    fn kill(&self) -> io::Result<()> {
        self.signal(libc::SIGKILL)
    }

    #[cfg(all(feature = "debugger", target_os = "linux", target_arch = "x86_64"))]
    fn tracee(&self) -> Option<&dyn Tracee> {
        Some(self)
    }
}

impl ProcMemory {
    #[cfg_attr(
        not(all(feature = "debugger", target_os = "linux", target_arch = "x86_64")),
        expect(dead_code)
    )]
    pub(crate) fn pid(&self) -> i32 {
        self.pid
    }

    /// Fails once the attached process has exited (its PID may name another by now).
    pub(crate) fn ensure_alive(&self) -> io::Result<()> {
        if self.alive() {
            Ok(())
        } else {
            Err(io::Error::new(io::ErrorKind::NotFound, "process exited"))
        }
    }

    /// Signals by PID, so check first that the PID still names the attached process.
    fn signal(&self, sig: i32) -> io::Result<()> {
        self.ensure_alive()?;
        // SAFETY: kill has no memory-safety preconditions.
        if unsafe { libc::kill(self.pid, sig) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// Field 22 of `/proc/<pid>/stat`: start time in clock ticks since boot. Together with
/// the PID it identifies a process uniquely.
pub fn start_time(pid: i32) -> io::Result<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    parse_start_time(&stat).ok_or_else(|| io::Error::other("unexpected /proc/<pid>/stat format"))
}

fn parse_start_time(stat: &str) -> Option<u64> {
    // comm (field 2) may contain spaces and parentheses; fields after the last ')' are fixed.
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_ascii_whitespace().nth(19)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_time_survives_odd_comm() {
        let stat = "1234 (my (weird) game) S 1 1234 1234 0 -1 4194304 100 0 0 0 5 3 0 0 20 0 8 0 987654 1000 200";
        assert_eq!(parse_start_time(stat), Some(987654));
    }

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

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use super::*;

    #[test]
    fn reads_and_writes_own_memory() {
        let value = Box::new(0x1122_3344_u32.to_le_bytes());
        let addr = value.as_ptr() as u64;
        let m = ProcMemory::open(std::process::id() as i32).unwrap();
        assert!(m.alive());
        assert!(
            m.regions()
                .unwrap()
                .iter()
                .any(|r| r.scannable() && r.start <= addr && addr < r.end)
        );

        let mut buf = [0u8; 4];
        assert_eq!(m.read_at(addr, &mut buf), 4);
        assert_eq!(u32::from_le_bytes(buf), 0x1122_3344);

        m.write_at(addr, &7u32.to_le_bytes()).unwrap();
        assert_eq!(u32::from_le_bytes(std::hint::black_box(*value)), 7);
    }
}
