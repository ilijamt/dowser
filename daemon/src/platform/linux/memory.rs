//! A live process through `/proc/<pid>/mem`.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

use crate::maps::{Region, parse_maps};
use crate::memory::Memory;
#[cfg(all(feature = "debugger", target_arch = "x86_64"))]
use crate::trace::Tracee;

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

    #[cfg(all(feature = "debugger", target_arch = "x86_64"))]
    fn tracee(&self) -> Option<&dyn Tracee> {
        Some(self)
    }
}

impl ProcMemory {
    #[cfg_attr(
        not(all(feature = "debugger", target_arch = "x86_64")),
        expect(dead_code)
    )]
    pub(super) fn pid(&self) -> i32 {
        self.pid
    }

    /// Fails once the attached process has exited (its PID may name another by now).
    pub(super) fn ensure_alive(&self) -> io::Result<()> {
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
fn start_time(pid: i32) -> io::Result<u64> {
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
