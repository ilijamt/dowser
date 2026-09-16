//! Serves dowser against a memory snapshot instead of a live process, for working on the
//! UI and the IL2CPP readers without the Deck. A snapshot is a folder with `maps` (the
//! process's /proc/<pid>/maps), `process.txt` (its name) and `mem/<start>-<end>.bin` per
//! readable region. Writes stay in memory; the snapshot is never changed.
//!
//! `cargo run --release --example snapshot -- <dir> [127.0.0.1:8790] [web dir]`

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use dowserd::features::Features;
use dowserd::maps::{Region, parse_maps};
use dowserd::memory::Memory;
use dowserd::process::{Host, ProcInfo};

const PAGE: u64 = 4096;

struct Snapshot {
    regions: Vec<Region>,
    files: Vec<Option<File>>,
    /// Pages written to, by page address.
    written: RwLock<HashMap<u64, Vec<u8>>>,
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
        Ok(self
            .regions
            .iter()
            .zip(&self.files)
            .filter(|(_, f)| f.is_some())
            .map(|(r, _)| r.clone())
            .collect())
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
    let engine = dowserd::engine::Engine::new(Arc::new(SnapshotHost { name, mem }), 8, 0);
    let features = Features::new(&[], false);
    let web = web.join("index.html").is_file().then_some(web);
    let router = dowserd::api::router(engine, None, web.as_deref(), features);
    eprintln!(
        "snapshot {} ({n} regions) on http://{listen}",
        dir.display()
    );
    dowserd::api::serve(tokio::net::TcpListener::bind(&listen).await?, router).await
}
