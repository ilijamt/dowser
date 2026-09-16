//! The one background job that may run at a time: a value scan, a pointer job, find
//! what writes or applying an edit preset.

use std::sync::{Arc, Mutex, MutexGuard};

use super::{Engine, Error, Result, State};
use crate::pointers::Phase;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Job {
    Scan {
        tab: u32,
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
        Error::Conflict(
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

    /// Status `job`, also the job thread's name.
    pub(super) fn name(self) -> &'static str {
        match self {
            Job::Scan { .. } => "scan",
            Job::Pointers { .. } => "pointers",
            #[cfg(feature = "debugger")]
            Job::Trace => "trace",
            Job::Preset => "preset",
        }
    }

    pub(super) fn scan_tab(self) -> Option<u32> {
        match self {
            Job::Scan { tab } => Some(tab),
            _ => None,
        }
    }

    pub(super) fn pointer_tab(self) -> Option<u32> {
        match self {
            Job::Pointers { tab, .. } => Some(tab),
            _ => None,
        }
    }

    pub(super) fn phase(self) -> Option<Phase> {
        match self {
            Job::Pointers { phase, .. } => Some(phase),
            _ => None,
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
        st
    }
}

impl Drop for JobGuard<'_> {
    fn drop(&mut self) {
        if !self.done {
            self.engine.lock().job = None;
        }
    }
}

impl Engine {
    /// Starts `job` on its own thread: `run` gets `data` and the guard that ends the job.
    /// `st` must have checked that no job runs. If the thread cannot start, the job is
    /// cleared and `restore` gets `data` back under the same lock.
    pub(super) fn spawn_job<D: Send + 'static>(
        self: &Arc<Self>,
        mut st: MutexGuard<'_, State>,
        job: Job,
        data: D,
        run: impl FnOnce(&Engine, D, JobGuard<'_>) + Send + 'static,
        restore: impl FnOnce(&mut State, D),
    ) -> Result<()> {
        st.job = Some(job);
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
            if let Some(data) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                restore(&mut st, data);
            }
            return Err(Error::BadRequest(format!(
                "starting the {}: {e}",
                job.name()
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::FakeHost;

    fn engine() -> Arc<Engine> {
        Engine::with_meminfo(Arc::new(FakeHost { procs: Vec::new() }), 1, 0, || None)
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
    fn a_panicking_job_clears_the_job() {
        let e = engine();
        let st = e.lock();
        e.spawn_job(
            st,
            Job::Scan { tab: 1 },
            (),
            |_, (), _guard| panic!("job failed"),
            |_, ()| {},
        )
        .unwrap();
        wait_idle(&e);
        assert!(e.lock().idle().is_ok());
    }

    #[test]
    fn a_finished_job_clears_only_its_own_job() {
        let e = engine();
        let st = e.lock();
        e.spawn_job(
            st,
            Job::Scan { tab: 1 },
            (),
            |_, (), guard| {
                let mut st = guard.finish();
                assert_eq!(st.job, None);
                // A job started once this one finished must stay.
                st.job = Some(Job::Scan { tab: 2 });
            },
            |_, ()| {},
        )
        .unwrap();
        for _ in 0..500 {
            if e.lock().job == Some(Job::Scan { tab: 2 }) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(e.lock().job, Some(Job::Scan { tab: 2 }));
    }
}
