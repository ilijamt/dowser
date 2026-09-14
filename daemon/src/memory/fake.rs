//! In-memory target for tests and benchmarks (the `fake` cargo feature).

use std::io;
use std::sync::RwLock;

use super::Memory;
use crate::maps::Region;

#[cfg(feature = "debugger")]
mod tracer;

/// In-memory target for tests and benchmarks.
pub struct FakeMemory {
    regions: Vec<(Region, RwLock<Vec<u8>>)>,
    /// Address ranges that fail to read, to simulate memory unmapped mid-scan.
    holes: RwLock<Vec<(u64, u64)>>,
    alive: std::sync::atomic::AtomicBool,
    /// Sleep per read, in microseconds, to keep scans running in tests.
    delay_us: std::sync::atomic::AtomicU64,
    paused: std::sync::atomic::AtomicBool,
    #[cfg(feature = "debugger")]
    scripted: tracer::Scripted,
}

impl FakeMemory {
    pub fn new() -> Self {
        Self {
            regions: Vec::new(),
            holes: RwLock::new(Vec::new()),
            alive: true.into(),
            delay_us: 0.into(),
            paused: false.into(),
            #[cfg(feature = "debugger")]
            scripted: Default::default(),
        }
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

    /// Makes the last region added executable (code).
    pub fn executable(mut self) -> Self {
        self.regions.last_mut().unwrap().0.exec = true;
        self
    }

    pub fn add_hole(&self, start: u64, end: u64) {
        self.holes.write().unwrap().push((start, end));
    }

    pub fn set_read_delay(&self, d: std::time::Duration) {
        self.delay_us
            .store(d.as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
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

    fn kill(&self) -> io::Result<()> {
        FakeMemory::kill(self);
        Ok(())
    }

    #[cfg(feature = "debugger")]
    fn tracee(&self) -> Option<&dyn crate::trace::Tracee> {
        Some(self)
    }
}
