//! Process listing from `/proc`.

use std::io;
use std::os::unix::fs::MetadataExt;
use std::sync::Arc;

use super::ProcMemory;
use crate::memory::Memory;
use crate::process::{Host, ProcInfo, classify};

pub struct LinuxHost {
    /// Only list processes of this uid; None lists all.
    pub uid: Option<u32>,
    /// Lowercase name patterns never listed (`default_hidden` unless `--hide` says otherwise).
    pub hidden: Vec<String>,
}

impl Host for LinuxHost {
    fn processes(&self) -> io::Result<Vec<ProcInfo>> {
        let me = std::process::id() as i32;
        let mut out = Vec::new();
        for entry in std::fs::read_dir("/proc")? {
            let Ok(entry) = entry else { continue };
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<i32>().ok())
            else {
                continue;
            };
            if pid == me {
                continue;
            }
            if let Some(uid) = self.uid
                && entry.metadata().map(|m| m.uid()).ok() != Some(uid)
            {
                continue;
            }
            let Ok(raw) = std::fs::read(entry.path().join("cmdline")) else {
                continue;
            };
            let raw = String::from_utf8_lossy(&raw);
            let args: Vec<&str> = raw.split('\0').filter(|a| !a.is_empty()).collect();
            if args.is_empty() {
                continue; // kernel thread
            }
            let (name, blocked) = classify(&self.hidden, &args);
            if !blocked {
                out.push(ProcInfo {
                    pid,
                    name,
                    cmdline: args.join(" "),
                });
            }
        }
        out.sort_by_key(|p| std::cmp::Reverse(p.pid));
        Ok(out)
    }

    fn open(&self, pid: i32) -> io::Result<Arc<dyn Memory>> {
        Ok(Arc::new(ProcMemory::open(pid)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::default_hidden;

    #[test]
    fn lists_processes_without_self() {
        let procs = LinuxHost {
            uid: None,
            hidden: default_hidden(),
        }
        .processes()
        .unwrap();
        let me = std::process::id() as i32;
        assert!(procs.iter().all(|p| p.pid != me));
        assert!(procs.windows(2).all(|w| w[0].pid > w[1].pid));
    }
}
