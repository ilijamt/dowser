//! The one background job that may run at a time: a value scan, a pointer job, find
//! what writes or applying an edit preset.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use serde::Serialize;

use super::tabs::TabKind;
use super::{Engine, Error, Result, State};
use crate::memory::Memory;
use crate::pointers::Phase;
use crate::scan::{Ctx, ScanError};

/// What a search tab's job does with a results file instead of scanning.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum FileOp {
    Save,
    Load,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Job {
    /// A value scan, or saving or loading the tab's results (`file`).
    Scan {
        tab: u32,
        file: Option<FileOp>,
    },
    Pointers {
        tab: u32,
        phase: Phase,
    },
    #[cfg(feature = "debugger")]
    Trace,
    Preset,
}

impl Job {
    /// The refusal for anything this job excludes.
    pub(super) fn busy(self) -> Error {
        Error::Busy(
            match self {
                Job::Scan { .. } => "a scan is running; stop it first",
                Job::Pointers { .. } => "a pointer scan is running; stop it first",
                #[cfg(feature = "debugger")]
                Job::Trace => "find what writes is running; stop it first",
                Job::Preset => "a preset is being applied; stop it first",
            }
            .into(),
        )
    }

    /// Status `job.kind`, also the job thread's name.
    pub(super) fn name(self) -> &'static str {
        match self {
            Job::Scan { .. } => "scan",
            Job::Pointers { .. } => "pointers",
            #[cfg(feature = "debugger")]
            Job::Trace => "trace",
            Job::Preset => "preset",
        }
    }

    /// The tab of kind `kind` this job works on.
    pub(super) fn tab(self, kind: TabKind) -> Option<u32> {
        match (self, kind) {
            (Job::Scan { tab, .. }, TabKind::Search)
            | (Job::Pointers { tab, .. }, TabKind::Pointer) => Some(tab),
            _ => None,
        }
    }

    pub(super) fn phase(self) -> Option<Phase> {
        match self {
            Job::Pointers { phase, .. } => Some(phase),
            _ => None,
        }
    }

    pub(super) fn file_op(self) -> Option<FileOp> {
        match self {
            Job::Scan { file, .. } => file,
            _ => None,
        }
    }
}

/// The running job, as status shows it.
#[derive(Serialize, utoipa::ToSchema)]
pub struct JobStatus {
    /// Numbers jobs, so a Stop names the one it means (`POST /api/stop {id}`).
    pub id: u64,
    /// `scan`, `pointers`, `trace` or `preset`.
    pub kind: &'static str,
    /// The search tab (`scan`) or pointer tab (`pointers`) it works on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab: Option<u32>,
    /// A pointer job's step: `map` (reading memory), `paths` or `rescan`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<Phase>,
    /// A scan job that saves or loads a results file instead: `save` or `load`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<FileOp>,
    /// The preset being applied.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// 0 to 1.
    pub progress: f64,
}

/// How a job ended, kept with what it worked on (a search tab, a pointer tab).
#[derive(Clone, Debug, Default, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub error: Option<String>,
    /// Stopped by the user.
    pub stopped: bool,
    pub duration_ms: u64,
}

impl Outcome {
    /// A job that started at `started` ended with `err`; a stop (`Cancelled`) is reported
    /// as `stopped`, with `stop_message` as its error when given.
    pub(super) fn ended(
        started: Instant,
        err: Option<ScanError>,
        stop_message: Option<&str>,
    ) -> Self {
        let (error, stopped) = match err {
            None => (None, false),
            Some(ScanError::Cancelled) => (stop_message.map(Into::into), true),
            Some(e) => (Some(e.to_string()), false),
        };
        Self {
            error,
            stopped,
            duration_ms: started.elapsed().as_millis() as u64,
        }
    }
}

/// Held by a job's thread: clears the job when the thread ends, also by a panic, so the
/// daemon never stays busy.
pub(super) struct JobGuard<'a> {
    engine: &'a Engine,
    done: bool,
}

impl<'a> JobGuard<'a> {
    /// Ends the job: the state, with the job cleared, to publish the results in.
    pub(super) fn finish(mut self) -> MutexGuard<'a, State> {
        self.done = true;
        let mut st = self.engine.lock();
        st.job = None;
        self.engine.job_ended.notify_all();
        st
    }
}

impl Drop for JobGuard<'_> {
    fn drop(&mut self) {
        if !self.done {
            self.engine.lock().job = None;
            self.engine.job_ended.notify_all();
        }
    }
}

impl State {
    /// The running job, if any.
    pub(super) fn job_status(&self, progress: f64) -> Option<JobStatus> {
        let j = self.job?;
        Some(JobStatus {
            id: self.job_id,
            kind: j.name(),
            tab: j.tab(TabKind::Search).or(j.tab(TabKind::Pointer)),
            phase: j.phase(),
            file: j.file_op(),
            preset: (j == Job::Preset)
                .then(|| self.preset_run.as_ref().map(|r| r.name.clone()))
                .flatten(),
            progress,
        })
    }
}

impl Engine {
    /// Stops the running job; with `id`, only when that is the job running (a job another
    /// client started meanwhile goes on).
    pub fn stop(&self, id: Option<u64>) {
        let st = self.lock();
        if id.is_none_or(|id| st.job.is_some() && st.job_id == id) {
            self.progress.cancel();
        }
    }

    /// The running job's number (status `job.id`), if one runs.
    pub fn running_job(&self) -> Option<u64> {
        let st = self.lock();
        st.job.map(|_| st.job_id)
    }

    /// Waits up to `timeout` for job `id` to end; whether it has. Another job started
    /// since does not count as `id` still running.
    pub fn wait_job(&self, id: u64, timeout: std::time::Duration) -> bool {
        let runs = |st: &mut State| st.job.is_some() && st.job_id == id;
        let st = self.lock();
        let (mut st, _) = self
            .job_ended
            .wait_timeout_while(st, timeout, runs)
            .unwrap_or_else(|e| e.into_inner());
        !runs(&mut st)
    }

    /// What the scanner needs to run a job on `mem` within `budget` bytes.
    pub(super) fn ctx<'a>(&'a self, mem: &'a dyn Memory, budget: u64) -> Ctx<'a> {
        Ctx {
            mem,
            pool: &self.pool,
            progress: &self.progress,
            budget,
        }
    }

    /// Starts `job` on its own thread: `run` gets `data` and the guard that ends the job.
    /// `st` must have checked that no job runs. If the thread cannot start, the job is
    /// cleared and `restore` gets `data` back under the same lock. Returns the job's id.
    pub(super) fn spawn_job<D: Send + 'static>(
        self: &Arc<Self>,
        mut st: MutexGuard<'_, State>,
        job: Job,
        data: D,
        run: impl FnOnce(&Engine, D, JobGuard<'_>) + Send + 'static,
        restore: impl FnOnce(&mut State, D),
    ) -> Result<u64> {
        if let Err(e) = st.open() {
            restore(&mut st, data);
            return Err(e);
        }
        st.job = Some(job);
        st.job_id += 1;
        let id = st.job_id;
        self.progress.start();
        drop(st);
        // Shared with the thread, so a failed spawn hands the data back.
        let slot = Arc::new(Mutex::new(Some(data)));
        let theirs = slot.clone();
        let me = self.clone();
        let spawned = std::thread::Builder::new()
            .name(job.name().into())
            .spawn(move || {
                let guard = JobGuard {
                    engine: &me,
                    done: false,
                };
                let data = theirs.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some(data) = data {
                    run(&me, data, guard);
                }
            });
        if let Err(e) = spawned {
            let mut st = self.lock();
            st.job = None;
            self.job_ended.notify_all();
            if let Some(data) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                restore(&mut st, data);
            }
            return Err(Error::Failed(format!("starting the {}: {e}", job.name())));
        }
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::FakeHost;

    fn engine() -> Arc<Engine> {
        Engine::with_meminfo(
            Arc::new(FakeHost { procs: Vec::new() }),
            super::super::Config::with_workers(1),
            || None,
        )
    }

    fn wait_idle(e: &Engine) {
        for _ in 0..500 {
            if e.lock().job.is_none() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the job was never cleared");
    }

    #[test]
    fn wait_job_returns_when_the_job_ends() {
        let e = engine();
        let st = e.lock();
        let id = e
            .spawn_job(
                st,
                Job::Scan { tab: 1, file: None },
                (),
                |_, (), _guard| std::thread::sleep(std::time::Duration::from_millis(50)),
                |_, ()| {},
            )
            .unwrap();
        assert_eq!(e.running_job(), Some(id));
        assert!(!e.wait_job(id, std::time::Duration::from_millis(1)));
        assert!(e.wait_job(id, std::time::Duration::from_secs(5)));
        assert_eq!(e.running_job(), None);
    }

    #[test]
    fn a_panicking_job_clears_the_job() {
        let e = engine();
        let st = e.lock();
        e.spawn_job(
            st,
            Job::Scan { tab: 1, file: None },
            (),
            |_, (), _guard| panic!("job failed"),
            |_, ()| {},
        )
        .unwrap();
        wait_idle(&e);
        assert!(e.lock().idle().is_ok());
    }

    #[test]
    fn nothing_starts_once_shutting_down() {
        let e = engine();
        let st = e.lock();
        let id = e
            .spawn_job(
                st,
                Job::Scan { tab: 1, file: None },
                (),
                |e, (), _guard| {
                    while !e.progress.cancelled() {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                },
                |_, ()| {},
            )
            .unwrap();
        e.shutdown();
        assert!(e.wait_job(id, std::time::Duration::from_secs(5)));
        let conflict =
            |r: Result<u64>| matches!(r, Err(Error::Conflict(m)) if m.contains("stopping"));
        let mut restored = false;
        let st = e.lock();
        assert!(conflict(e.spawn_job(
            st,
            Job::Preset,
            (),
            |_, (), _| {},
            |_, ()| restored = true
        )));
        assert!(restored);
        assert!(matches!(e.attach(1), Err(Error::Conflict(_))));
        assert!(matches!(e.set_paused(true), Err(Error::Conflict(_))));
    }

    #[test]
    fn a_finished_job_clears_only_its_own_job() {
        let e = engine();
        let st = e.lock();
        e.spawn_job(
            st,
            Job::Scan { tab: 1, file: None },
            (),
            |_, (), guard| {
                let mut st = guard.finish();
                assert_eq!(st.job, None);
                // A job started once this one finished must stay.
                st.job = Some(Job::Scan { tab: 2, file: None });
            },
            |_, ()| {},
        )
        .unwrap();
        for _ in 0..500 {
            if e.lock().job == Some(Job::Scan { tab: 2, file: None }) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(e.lock().job, Some(Job::Scan { tab: 2, file: None }));
    }
}
