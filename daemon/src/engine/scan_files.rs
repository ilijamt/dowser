//! Saved results: a search tab's results in a file, loaded back into a tab later.
//! Both run as the tab's scan job (progress, Stop, the 409s of a scan); status `file`
//! tells how the last one ended.

use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use serde::Serialize;

use super::job::{FileOp, Job, JobGuard, Outcome};
use super::saved::{Kind, open_saved};
use super::{Engine, Error, Result, Tab, summarize};
use crate::files;
use crate::maps::RangeSet;
use crate::memory::Memory;
use crate::scan::file::{Origin, read_set, write_set};
use crate::scan::{Progress, ScanError, ScanSet};

/// How a tab's last save or load of a results file ended.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FileOutcome {
    pub op: FileOp,
    pub name: String,
    #[serde(flatten)]
    pub outcome: Outcome,
    /// After a load: the results kept, and those dropped as no longer in readable memory.
    pub kept: u64,
    pub dropped: u64,
}

/// What a save or load job needs.
struct FileJob {
    tab: u32,
    name: String,
    path: PathBuf,
    work: Work,
}

enum Work {
    /// The tab's results, lent to the writer.
    Save {
        set: ScanSet,
        process: String,
        pid: i32,
    },
    Load {
        file: std::fs::File,
        mem: Arc<dyn Memory>,
        session: u64,
    },
}

/// Results lent to the writer: given back to tab `tab` when dropped, also by a panic.
struct Lent<'a> {
    engine: &'a Engine,
    tab: u32,
    set: Option<ScanSet>,
}

impl Drop for Lent<'_> {
    fn drop(&mut self) {
        if let Some(set) = self.set.take() {
            give_back(&mut self.engine.lock(), self.tab, set);
        }
    }
}

fn give_back(st: &mut super::State, tab: u32, set: ScanSet) {
    if let Ok(t) = st.tabs.get_mut(Some(tab)) {
        t.results = Some(set);
    }
}

/// Checks an uploaded results file: its format, not the process.
pub(super) fn check_file(r: &mut dyn Read, name: &str) -> Result<()> {
    read_set(r, None, u64::MAX, &Progress::default())
        .map(|_| ())
        .map_err(|e| Error::BadRequest(format!("{name:?} is not a results file: {e}")))
}

/// Readable memory of the process, merged.
fn readable(mem: &dyn Memory) -> std::result::Result<RangeSet, String> {
    let regions = mem
        .regions()
        .map_err(|e| format!("reading the memory map: {e}"))?;
    Ok(RangeSet::merge(
        regions.iter().filter(|r| r.read).map(|r| (r.start, r.end)),
    ))
}

impl Engine {
    /// Saves tab `tab`'s results as `name` for the attached game, replacing a file of
    /// that name. In the background; poll status.
    pub fn save_scan_file(self: &Arc<Self>, tab: Option<u32>, name: &str) -> Result<()> {
        let mut st = self.lock();
        let (path, name) = self.saved_path(&st, Kind::Scans, name)?;
        let name = name.to_string();
        st.idle()?;
        let t = st.target()?;
        let (process, pid) = (t.name.clone(), t.pid);
        let tb = st.idle_tab(tab)?;
        let set = tb
            .results
            .take()
            .ok_or_else(|| Error::BadRequest("no results to save".into()))?;
        tb.file = None;
        let job = FileJob {
            tab: tb.id,
            name,
            path,
            work: Work::Save { set, process, pid },
        };
        self.start_file_job(st, FileOp::Save, job)
    }

    /// Replaces tab `tab`'s results with the saved results `name`, keeping those still
    /// in readable memory of the attached process. In the background; poll status.
    pub fn load_scan_file(self: &Arc<Self>, tab: Option<u32>, name: &str) -> Result<()> {
        let mut st = self.lock();
        let (path, name) = self.saved_path(&st, Kind::Scans, name)?;
        let name = name.to_string();
        st.idle()?;
        let t = st.target()?;
        let (mem, session) = (t.mem.clone(), t.session);
        // Opened now, so a missing file is refused rather than reported later.
        let file = open_saved(&path, &name)?;
        let tb = st.idle_tab(tab)?;
        tb.file = None;
        let job = FileJob {
            tab: tb.id,
            name,
            path,
            work: Work::Load { file, mem, session },
        };
        self.start_file_job(st, FileOp::Load, job)
    }

    fn start_file_job(
        self: &Arc<Self>,
        st: std::sync::MutexGuard<'_, super::State>,
        op: FileOp,
        job: FileJob,
    ) -> Result<()> {
        let tab = job.tab;
        self.spawn_job(
            st,
            Job::Scan {
                tab,
                file: Some(op),
            },
            job,
            Self::run_file_job,
            |st, job| {
                if let Work::Save { set, .. } = job.work {
                    give_back(st, job.tab, set);
                }
            },
        )
    }

    fn run_file_job(&self, job: FileJob, guard: JobGuard<'_>) {
        let FileJob {
            tab,
            name,
            path,
            work,
        } = job;
        let started = Instant::now();
        match work {
            Work::Save { set, process, pid } => {
                let mut lent = Lent {
                    engine: self,
                    tab,
                    set: Some(set),
                };
                let origin = Origin {
                    process: &process,
                    pid,
                };
                let set = lent.set.as_ref().expect("lent above");
                let err =
                    files::write_private(&path, |w| write_set(w, set, origin, &self.progress))
                        .err()
                        .map(|e| match e.kind() {
                            io::ErrorKind::Interrupted => ScanError::Cancelled,
                            _ => format!("saving {name:?}: {e}").into(),
                        });
                let set = lent.set.take().expect("lent above");
                let mut st = guard.finish();
                give_back(&mut st, tab, set);
                if let Ok(t) = st.tabs.get_mut(Some(tab)) {
                    t.file = Some(FileOutcome {
                        op: FileOp::Save,
                        name,
                        outcome: Outcome::ended(started, err, Some("stopped; nothing was saved")),
                        kept: 0,
                        dropped: 0,
                    });
                }
            }
            Work::Load { file, mem, session } => {
                let loaded = readable(&*mem)
                    .map_err(ScanError::Failed)
                    .and_then(|readable| {
                        read_set(
                            &mut io::BufReader::with_capacity(1 << 20, file),
                            Some(&readable),
                            self.free_budget(),
                            &self.progress,
                        )
                    })
                    .map_err(|e| match e {
                        ScanError::Cancelled => e,
                        e => format!("loading {name:?}: {e}").into(),
                    });
                let mut st = guard.finish();
                // Attach, detach and closing the tab are refused while the job runs.
                let same = st.same_session(session).is_ok();
                let Ok(t) = st.tabs.get_mut(Some(tab)) else {
                    return;
                };
                let (err, kept, dropped) = match loaded {
                    Ok(l) if same => {
                        *t = Tab {
                            id: tab,
                            name: std::mem::take(&mut t.name),
                            summary: Some(summarize(&l.set)),
                            results: Some(l.set),
                            outcome: Outcome::ended(started, None, None),
                            ..Tab::default()
                        };
                        (None, l.kept, l.dropped)
                    }
                    Ok(_) => (Some("the process changed meanwhile".into()), 0, 0),
                    Err(e) => (Some(e), 0, 0),
                };
                t.file = Some(FileOutcome {
                    op: FileOp::Load,
                    name,
                    outcome: Outcome::ended(
                        started,
                        err,
                        Some("stopped; the tab's results are unchanged"),
                    ),
                    kept,
                    dropped,
                });
            }
        }
    }
}
