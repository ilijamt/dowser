//! Serves dowser against a memory snapshot instead of a live process, for working on the
//! UI and the IL2CPP readers without the Deck. A snapshot is a folder with `maps` (the
//! process's /proc/<pid>/maps), `process.txt` (its name) and `mem/<start>-<end>.bin` per
//! readable region. Writes stay in memory; the snapshot is never changed.
//!
//! Code injection is simulated (with the `debugger` feature), so catchers and scripts can
//! be installed and enabled: a page "allocated" in the game is a zeroed page in a free gap,
//! and code patches are plain writes. Find what writes is not.
//!
//! `cargo run --release --example snapshot -- <dir> [127.0.0.1:8790] [web dir]`; the
//! environment may set `DOWSER_DISABLE` (features to switch off, as `--disable`),
//! `DOWSER_ENABLE` (opt-in features, as `--enable`: `mcp`, `mcp-inject`) and
//! `DOWSER_DATA` (a data folder, for saved lists) and `DOWSER_REPO` (a shared knowledge
//! repositories, comma-separated, as `--repo`, with `DOWSER_REPO_TOKEN`).

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use clap::ValueEnum;
use dowserd::features::{Feature, Features};
use dowserd::maps::{Region, parse_maps};
use dowserd::memory::Memory;
use dowserd::process::{Host, ProcInfo};

const PAGE: u64 = 4096;

struct Snapshot {
    regions: Vec<Region>,
    files: Vec<Option<File>>,
    /// Pages written to, by page address.
    written: RwLock<HashMap<u64, Vec<u8>>>,
    /// Pages allocated in the "game" (their bytes are in `written`).
    allocated: RwLock<Vec<Region>>,
}

impl Snapshot {
    fn open(dir: &Path) -> io::Result<Self> {
        let regions = parse_maps(&std::fs::read_to_string(dir.join("maps"))?);
        let files = regions
            .iter()
            .map(|r| File::open(dir.join(format!("mem/{:016x}-{:016x}.bin", r.start, r.end))).ok())
            .collect();
        Ok(Self {
            regions,
            files,
            written: RwLock::default(),
            allocated: RwLock::default(),
        })
    }

    fn region(&self, addr: u64) -> Option<usize> {
        let i = self.regions.partition_point(|r| r.start <= addr);
        (i > 0 && addr < self.regions[i - 1].end).then(|| i - 1)
    }

    /// One page's worth from `addr` (not past the page end): the written copy or the file.
    fn read_page(&self, addr: u64, buf: &mut [u8]) -> usize {
        let page = addr & !(PAGE - 1);
        if let Some(p) = self.written.read().unwrap().get(&page) {
            let o = (addr - page) as usize;
            buf.copy_from_slice(&p[o..o + buf.len()]);
            return buf.len();
        }
        let Some(i) = self.region(addr) else { return 0 };
        let r = &self.regions[i];
        let n = buf.len().min((r.end - addr) as usize);
        match &self.files[i] {
            Some(f) => f.read_at(&mut buf[..n], addr - r.start).unwrap_or(0),
            None => 0,
        }
    }
}

impl Memory for Snapshot {
    fn regions(&self) -> io::Result<Vec<Region>> {
        let mut all: Vec<Region> = self
            .regions
            .iter()
            .zip(&self.files)
            .filter(|(_, f)| f.is_some())
            .map(|(r, _)| r.clone())
            .chain(self.allocated.read().unwrap().iter().cloned())
            .collect();
        all.sort_by_key(|r| r.start);
        Ok(all)
    }

    fn read_at(&self, mut addr: u64, buf: &mut [u8]) -> usize {
        let mut done = 0;
        while done < buf.len() {
            let room = (PAGE - (addr & (PAGE - 1))) as usize;
            let k = room.min(buf.len() - done);
            let n = self.read_page(addr, &mut buf[done..done + k]);
            done += n;
            if n < k {
                break;
            }
            addr += n as u64;
        }
        done
    }

    fn write_at(&self, addr: u64, buf: &[u8]) -> io::Result<()> {
        let mut off = 0;
        while off < buf.len() {
            let a = addr + off as u64;
            let page = a & !(PAGE - 1);
            let mut w = self.written.write().unwrap();
            if !w.contains_key(&page) {
                let mut p = vec![0u8; PAGE as usize];
                drop(w);
                self.read_at(page, &mut p);
                w = self.written.write().unwrap();
                w.entry(page).or_insert(p);
            }
            let p = w.get_mut(&page).unwrap();
            let o = (a - page) as usize;
            let k = (PAGE as usize - o).min(buf.len() - off);
            p[o..o + k].copy_from_slice(&buf[off..off + k]);
            off += k;
        }
        Ok(())
    }

    fn alive(&self) -> bool {
        true
    }

    #[cfg(feature = "debugger")]
    fn tracee(&self) -> Option<&dyn dowserd::trace::Tracee> {
        Some(self)
    }
}

/// Simulated code injection: no threads to stop, so a patch is a checked write.
#[cfg(feature = "debugger")]
impl dowserd::trace::Tracee for Snapshot {
    fn watch(
        &self,
        _: &dowserd::trace::Request,
        _: &dyn Fn() -> bool,
        _: &mut dyn FnMut(dowserd::trace::RawHit),
    ) -> io::Result<()> {
        Err(io::Error::other("a snapshot has no threads to watch"))
    }

    fn alloc_near(&self, near: u64, size: u64) -> io::Result<u64> {
        let mapped: Vec<(u64, u64)> = self
            .regions
            .iter()
            .chain(self.allocated.read().unwrap().iter())
            .map(|r| (r.start, r.end))
            .collect();
        let at = *dowserd::inject::free_near(near, &mapped, size)
            .first()
            .ok_or_else(|| io::Error::other("no free page near"))?;
        let mut written = self.written.write().unwrap();
        for p in (at..at + size).step_by(PAGE as usize) {
            written.insert(p, vec![0; PAGE as usize]);
        }
        drop(written);
        self.allocated.write().unwrap().push(Region {
            start: at,
            end: at + size,
            read: true,
            write: true,
            exec: true,
            shared: false,
            offset: 0,
            path: String::new(),
        });
        Ok(at)
    }

    fn patch_code(
        &self,
        patches: &[dowserd::trace::Patch<'_>],
        _: &[(u64, u64)],
    ) -> io::Result<()> {
        dowserd::trace::apply(self, patches)
    }
}

struct SnapshotHost {
    name: String,
    mem: Arc<Snapshot>,
}

impl Host for SnapshotHost {
    fn processes(&self) -> io::Result<Vec<ProcInfo>> {
        Ok(vec![ProcInfo {
            pid: 1,
            name: self.name.clone(),
            cmdline: format!("snapshot of {}", self.name),
        }])
    }

    fn open(&self, _pid: i32) -> io::Result<Arc<dyn Memory>> {
        Ok(self.mem.clone())
    }
}

#[tokio::main]
async fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(args.next().expect("usage: snapshot <dir> [listen] [web]"));
    let listen = args.next().unwrap_or_else(|| "127.0.0.1:8790".into());
    let web = args.next().map_or_else(
        || PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../dist/web")),
        PathBuf::from,
    );
    // `{'pid': 1, 'name': 'Game.exe', ...}` or a bare name.
    let raw = std::fs::read_to_string(dir.join("process.txt")).unwrap_or_default();
    let name = raw
        .split("'name': '")
        .nth(1)
        .and_then(|r| r.split('\'').next())
        .unwrap_or(raw.trim())
        .trim_end_matches(".exe")
        .to_string();
    let mem = Arc::new(Snapshot::open(&dir)?);
    let n = mem.files.iter().filter(|f| f.is_some()).count();
    let features = |var: &str| -> Vec<Feature> {
        std::env::var(var)
            .unwrap_or_default()
            .split(',')
            .filter(|s| !s.is_empty())
            .map(|s| {
                Feature::from_str(s, true).unwrap_or_else(|_| panic!("an unknown feature in {var}"))
            })
            .collect()
    };
    #[cfg_attr(not(feature = "repo"), allow(unused_mut))]
    let (mut enabled, disabled) = (features("DOWSER_ENABLE"), features("DOWSER_DISABLE"));
    #[cfg(feature = "repo")]
    let remotes: Vec<_> = std::env::var("DOWSER_REPO")
        .unwrap_or_default()
        .split(',')
        .filter(|s| !s.trim().is_empty())
        .map(|spec| {
            let token = std::env::var("DOWSER_REPO_TOKEN").ok();
            dowserd::knowledge::repo::Remote::parse(spec, token).expect("DOWSER_REPO")
        })
        .collect();
    #[cfg(feature = "repo")]
    if !remotes.is_empty() {
        enabled.push(Feature::Repo);
    }
    let data = std::env::var_os("DOWSER_DATA").map(PathBuf::from);
    let config = dowserd::engine::Config {
        features: Features::with(&enabled, &disabled, data.is_some()),
        data,
        ..dowserd::engine::Config::with_workers(8)
    };
    let engine = dowserd::engine::Engine::new(Arc::new(SnapshotHost { name, mem }), config);
    #[cfg(feature = "repo")]
    engine.set_repos(remotes);
    let web = web.join("index.html").is_file().then_some(web);
    let router = dowserd::api::router(engine, None, web.as_deref());
    eprintln!(
        "snapshot {} ({n} regions) on http://{listen}",
        dir.display()
    );
    dowserd::api::serve(tokio::net::TcpListener::bind(&listen).await?, router).await
}
