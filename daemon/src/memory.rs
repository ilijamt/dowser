//! Access to a target's memory, behind a trait so the scanner can run against a fake.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::sync::RwLock;

use crate::maps::{Region, parse_maps};
use crate::trace::{RawHit, Request};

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

    /// Watches `req` with hardware watchpoints in every thread until `stop()`, calling
    /// `on_hit` while the hitting thread is stopped. Removes them before returning.
    fn watch(
        &self,
        _req: &Request,
        _stop: &dyn Fn() -> bool,
        _on_hit: &mut dyn FnMut(RawHit),
    ) -> io::Result<()> {
        Err(unsupported())
    }

    /// Maps one read-write-execute page within ±2 GB of `near` (so `jmp rel32` from
    /// there reaches it) and returns its address.
    fn alloc_near(&self, _near: u64) -> io::Result<u64> {
        Err(unsupported())
    }

    /// With every thread of the target stopped and stepped out of the `avoid` ranges,
    /// writes each `(address, bytes)`: changes code no thread is executing.
    fn patch_code(&self, _writes: &[(u64, &[u8])], _avoid: &[(u64, u64)]) -> io::Result<()> {
        Err(unsupported())
    }
}

fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "not supported on this platform (x86-64 Linux only)",
    )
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
        if !self.alive() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "process exited"));
        }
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

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn watch(
        &self,
        req: &Request,
        stop: &dyn Fn() -> bool,
        on_hit: &mut dyn FnMut(RawHit),
    ) -> io::Result<()> {
        if !self.alive() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "process exited"));
        }
        crate::trace::linux::watch(self.pid, req, stop, on_hit)
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn alloc_near(&self, near: u64) -> io::Result<u64> {
        use crate::inject::{PAGE, free_near};
        let mapped: Vec<(u64, u64)> = self.regions()?.iter().map(|r| (r.start, r.end)).collect();
        let mut st = crate::trace::linux::Stopped::new(self.pid)?;
        for at in free_near(near, &mapped).into_iter().take(16) {
            let got = st.mmap(self, at, PAGE)?;
            if got == at as i64 {
                return Ok(at);
            }
            // -EEXIST: something took the gap since maps was read; try the next one.
            if got != -(libc::EEXIST as i64) {
                return Err(io::Error::other(format!(
                    "mapping a page at 0x{at:x} failed ({got})"
                )));
            }
        }
        Err(io::Error::other("no free page within 2 GB of the code"))
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn patch_code(&self, writes: &[(u64, &[u8])], avoid: &[(u64, u64)]) -> io::Result<()> {
        if !self.alive() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "process exited"));
        }
        let mut st = crate::trace::linux::Stopped::new(self.pid)?;
        st.leave(avoid)?;
        for &(at, bytes) in writes {
            self.write_at(at, bytes)?;
        }
        Ok(())
    }
}

impl ProcMemory {
    /// Signals by PID, so check first that the PID still names the attached process.
    fn signal(&self, sig: i32) -> io::Result<()> {
        if !self.alive() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "process exited"));
        }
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

/// In-memory target for tests and benchmarks.
pub struct FakeMemory {
    regions: Vec<(Region, RwLock<Vec<u8>>)>,
    /// Address ranges that fail to read, to simulate memory unmapped mid-scan.
    holes: RwLock<Vec<(u64, u64)>>,
    alive: std::sync::atomic::AtomicBool,
    /// Sleep per read, in microseconds, to keep scans running in tests.
    delay_us: std::sync::atomic::AtomicU64,
    paused: std::sync::atomic::AtomicBool,
    /// Hits a watch reports, in order, before it waits for `stop`.
    hits: RwLock<Vec<RawHit>>,
    /// Pages `alloc_near` hands out, in order (added with `with_spare_page`).
    spare: RwLock<Vec<u64>>,
}

impl FakeMemory {
    pub fn new() -> Self {
        Self {
            regions: Vec::new(),
            holes: RwLock::new(Vec::new()),
            alive: true.into(),
            delay_us: 0.into(),
            paused: false.into(),
            hits: RwLock::default(),
            spare: RwLock::default(),
        }
    }

    /// A zeroed page that `alloc_near` returns, as if it mapped it.
    pub fn with_spare_page(self, at: u64) -> Self {
        let me = self.with_region(at, vec![0; crate::inject::PAGE as usize]);
        me.spare.write().unwrap().push(at);
        me
    }

    /// Adds a readable and writable region; regions must be added in address order.
    pub fn with_region(mut self, start: u64, bytes: Vec<u8>) -> Self {
        let region = Region {
            start,
            end: start + bytes.len() as u64,
            read: true,
            write: true,
            exec: false,
            shared: false,
            offset: 0,
            path: String::new(),
        };
        self.regions.push((region, RwLock::new(bytes)));
        self
    }

    /// Like `with_region`, as a mapping of the file at `path` (a module).
    pub fn with_file(self, start: u64, bytes: Vec<u8>, path: &str) -> Self {
        let mut me = self.with_region(start, bytes);
        me.regions.last_mut().unwrap().0.path = path.into();
        me
    }

    pub fn add_hole(&self, start: u64, end: u64) {
        self.holes.write().unwrap().push((start, end));
    }

    pub fn set_read_delay(&self, d: std::time::Duration) {
        self.delay_us
            .store(d.as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn set_watch_hits(&self, hits: Vec<RawHit>) {
        *self.hits.write().unwrap() = hits;
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn kill(&self) {
        self.alive
            .store(false, std::sync::atomic::Ordering::Relaxed);
    }

    fn find(&self, addr: u64) -> Option<&(Region, RwLock<Vec<u8>>)> {
        self.regions
            .iter()
            .find(|(r, _)| addr >= r.start && addr < r.end)
    }

    /// Readable length from `addr`, stopping at the region end or the first hole.
    fn readable(&self, addr: u64, want: usize) -> usize {
        let Some((r, _)) = self.find(addr) else {
            return 0;
        };
        let mut end = r.end.min(addr + want as u64);
        for &(hs, he) in self.holes.read().unwrap().iter() {
            if hs <= addr && addr < he {
                return 0;
            }
            if hs > addr && hs < end {
                end = hs;
            }
        }
        (end - addr) as usize
    }
}

impl Default for FakeMemory {
    fn default() -> Self {
        Self::new()
    }
}

impl Memory for FakeMemory {
    fn regions(&self) -> io::Result<Vec<Region>> {
        Ok(self.regions.iter().map(|(r, _)| r.clone()).collect())
    }

    fn read_at(&self, addr: u64, buf: &mut [u8]) -> usize {
        let delay = self.delay_us.load(std::sync::atomic::Ordering::Relaxed);
        if delay > 0 {
            std::thread::sleep(std::time::Duration::from_micros(delay));
        }
        let n = self.readable(addr, buf.len());
        if n == 0 {
            return 0;
        }
        let (r, bytes) = self.find(addr).unwrap();
        let off = (addr - r.start) as usize;
        buf[..n].copy_from_slice(&bytes.read().unwrap()[off..off + n]);
        n
    }

    fn write_at(&self, addr: u64, buf: &[u8]) -> io::Result<()> {
        if self.readable(addr, buf.len()) < buf.len() {
            return Err(io::Error::other("write outside mapped memory"));
        }
        let (r, bytes) = self.find(addr).unwrap();
        let off = (addr - r.start) as usize;
        bytes.write().unwrap()[off..off + buf.len()].copy_from_slice(buf);
        Ok(())
    }

    fn pause(&self) -> io::Result<()> {
        self.paused
            .store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    fn resume(&self) {
        self.paused
            .store(false, std::sync::atomic::Ordering::Relaxed);
    }

    fn alive(&self) -> bool {
        self.alive.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn watch(
        &self,
        _req: &Request,
        stop: &dyn Fn() -> bool,
        on_hit: &mut dyn FnMut(RawHit),
    ) -> io::Result<()> {
        let hits = std::mem::take(&mut *self.hits.write().unwrap());
        for h in hits {
            on_hit(h);
        }
        while !stop() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Ok(())
    }

    fn alloc_near(&self, _near: u64) -> io::Result<u64> {
        let mut spare = self.spare.write().unwrap();
        if spare.is_empty() {
            return Err(io::Error::other("no spare page"));
        }
        Ok(spare.remove(0))
    }

    fn patch_code(&self, writes: &[(u64, &[u8])], _avoid: &[(u64, u64)]) -> io::Result<()> {
        for &(at, bytes) in writes {
            self.write_at(at, bytes)?;
        }
        Ok(())
    }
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
