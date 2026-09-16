//! Saved results: a search tab's results in a file, loaded back into a tab later.
//! Both run as the tab's scan job (progress, Stop, the 409s of a scan).

use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use serde::Serialize;

use super::job::Job;
use super::saved::{Kind, file_error, open_saved};
use super::{Engine, Error, Result, Tab, summarize};
use crate::files;
use crate::maps::RangeSet;
use crate::memory::Memory;
use crate::scan::file::{Origin, read_set, write_set};
use crate::scan::{Progress, ScanSet};

/// Largest upload: more than the Deck's memory, so any file it saved fits.
pub const UPLOAD_LIMIT: u64 = 16 << 30;

#[derive(Serialize)]
pub struct LoadedScan {
    pub kept: u64,
    pub dropped: u64,
}

/// The scan job of tab `tab` while a file is written or read. When dropped (also by a
/// panic) it ends the job and gives the tab back the results it lent to the writer.
struct Busy<'a> {
    engine: &'a Engine,
    tab: u32,
    results: Option<ScanSet>,
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        let mut st = self.engine.lock();
        if st.job == Some(Job::Scan { tab: self.tab }) {
            st.job = None;
        }
        if let Some(r) = self.results.take()
            && let Ok(t) = st.tabs.get_mut(Some(self.tab))
        {
            t.results = Some(r);
        }
    }
}

/// Checks an uploaded results file: its format, not the process.
pub(super) fn check_file(r: &mut dyn Read, name: &str) -> Result<()> {
    read_set(r, None, u64::MAX, &Progress::default())
        .map(|_| ())
        .map_err(|e| Error::BadRequest(format!("{name:?} is not a results file: {e}")))
}

/// Readable memory of the process, merged.
fn readable(mem: &dyn Memory) -> Result<RangeSet> {
    let regions = mem
        .regions()
        .map_err(|e| Error::BadRequest(format!("reading the memory map: {e}")))?;
    Ok(RangeSet::merge(
        regions.iter().filter(|r| r.read).map(|r| (r.start, r.end)),
    ))
}

impl Engine {
    /// Saves tab `tab`'s results as `name` for the attached game, replacing a file of
    /// that name.
    pub fn save_scan_file(&self, tab: Option<u32>, name: &str) -> Result<()> {
        let (path, name, process, pid, id, set) = {
            let mut st = self.lock();
            let (path, name) = self.saved_path(&st, Kind::Scans, name)?;
            st.idle()?;
            let t = st.target()?;
            let (process, pid) = (t.name.clone(), t.pid);
            let tb = st.idle_tab(tab)?;
            let set = tb
                .results
                .take()
                .ok_or_else(|| Error::BadRequest("no results to save".into()))?;
            let id = tb.id;
            st.job = Some(Job::Scan { tab: id });
            self.progress.start();
            (path, name, process, pid, id, set)
        };
        let busy = Busy {
            engine: self,
            tab: id,
            results: Some(set),
        };
        let set = busy.results.as_ref().expect("lent above");
        let origin = Origin {
            process: &process,
            pid,
        };
        let res = files::write_private(&path, |w| write_set(w, set, origin, &self.progress));
        drop(busy);
        res.map_err(|e| match e.kind() {
            io::ErrorKind::Interrupted => Error::BadRequest("stopped; nothing was saved".into()),
            _ => Error::BadRequest(format!("saving {name:?}: {e}")),
        })
    }

    /// Replaces tab `tab`'s results with the saved results `name`, keeping those still
    /// in readable memory of the attached process.
    pub fn load_scan_file(&self, tab: Option<u32>, name: &str) -> Result<LoadedScan> {
        let (path, name, mem, id) = {
            let mut st = self.lock();
            let (path, name) = self.saved_path(&st, Kind::Scans, name)?;
            st.idle()?;
            let mem = st.target()?.mem.clone();
            let id = st.idle_tab(tab)?.id;
            st.job = Some(Job::Scan { tab: id });
            self.progress.start();
            (path, name, mem, id)
        };
        let busy = Busy {
            engine: self,
            tab: id,
            results: None,
        };
        let started = Instant::now();
        let f = open_saved(&path, name)?;
        let readable = readable(&*mem)?;
        let loaded = read_set(
            &mut io::BufReader::with_capacity(1 << 20, f),
            Some(&readable),
            self.free_budget(),
            &self.progress,
        )
        .map_err(|e| {
            Error::BadRequest(if e == "stopped" {
                "stopped; the tab's results are unchanged".into()
            } else {
                format!("loading {name:?}: {e}")
            })
        })?;
        {
            let mut st = self.lock();
            // Attach, detach and closing the tab are refused while the job runs.
            let same = st.target().is_ok_and(|t| Arc::ptr_eq(&t.mem, &mem));
            let t = st.tabs.get_mut(Some(id))?;
            if same {
                *t = Tab {
                    id,
                    name: std::mem::take(&mut t.name),
                    summary: Some(summarize(&loaded.set)),
                    results: Some(loaded.set),
                    duration_ms: started.elapsed().as_millis() as u64,
                    ..Tab::default()
                };
            }
        }
        drop(busy);
        Ok(LoadedScan {
            kept: loaded.kept,
            dropped: loaded.dropped,
        })
    }

    /// Where saved results `name` of the attached game are, with the game's name; the
    /// file must exist.
    pub fn scan_file_path(&self, name: &str) -> Result<(std::path::PathBuf, String)> {
        let st = self.lock();
        let (path, name) = self.saved_path(&st, Kind::Scans, name)?;
        let game = st.target()?.name.clone();
        drop(st);
        std::fs::metadata(&path).map_err(|e| file_error(name, "opening", e))?;
        Ok((path, game))
    }

    /// Stores saved results `name` from `chunks` (an upload, received as it arrives),
    /// once the whole file reads as results.
    pub fn upload_scan_file(
        &self,
        name: &str,
        chunks: impl IntoIterator<Item = io::Result<impl AsRef<[u8]>>>,
    ) -> Result<()> {
        let (path, name) = {
            let st = self.lock();
            let (p, n) = self.saved_path(&st, Kind::Scans, name)?;
            (p, n.to_string())
        };
        let mut msg = None;
        let res = files::write_checked(
            &path,
            |w| {
                let mut total = 0u64;
                for c in chunks {
                    let c = c?;
                    let c = c.as_ref();
                    total += c.len() as u64;
                    if total > UPLOAD_LIMIT {
                        return Err(io::Error::other(format!(
                            "uploads are at most {} GB",
                            UPLOAD_LIMIT >> 30
                        )));
                    }
                    w.write_all(c)?;
                }
                Ok(())
            },
            |tmp: &Path| {
                let f = std::fs::File::open(tmp)?;
                check_file(&mut io::BufReader::with_capacity(1 << 20, f), &name).map_err(|e| {
                    let m = e.message();
                    msg = Some(m.clone());
                    io::Error::new(io::ErrorKind::InvalidData, m)
                })
            },
        );
        res.map_err(|e| {
            Error::BadRequest(
                msg.take()
                    .unwrap_or_else(|| format!("saving {name:?}: {e}")),
            )
        })
    }
}
