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

    /// Refuses dowserd itself and, with a uid set, other users' processes, as the list
    /// leaves them out (`InvalidInput`). The hidden list only shortens the list.
    fn open(&self, pid: i32) -> io::Result<Arc<dyn Memory>> {
        let refuse = |m: String| io::Error::new(io::ErrorKind::InvalidInput, m);
        if pid == std::process::id() as i32 {
            return Err(refuse(format!("process {pid} is dowser itself")));
        }
        let mem = ProcMemory::open(pid)?;
        // Checked after opening: the fd stays bound to the process it opened, so a PID
        // reused meanwhile shows its new owner here and is refused, never let through.
        if let Some(uid) = self.uid {
            let owner = std::fs::metadata(format!("/proc/{pid}"))?.uid();
            if owner != uid {
                return Err(refuse(format!(
                    "process {pid} belongs to user {owner}, not {uid}; \"All users' processes\" in Settings lists every user's"
                )));
            }
        }
        Ok(Arc::new(mem))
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

    #[test]
    fn open_refuses_self_and_other_users() {
        let me = std::process::id() as i32;
        let mine = std::fs::metadata(format!("/proc/{me}")).unwrap().uid();
        let host = |uid| LinuxHost {
            uid,
            hidden: default_hidden(),
        };
        let kind = |h: &LinuxHost, pid| h.open(pid).err().map(|e| e.kind());
        assert_eq!(kind(&host(None), me), Some(io::ErrorKind::InvalidInput));
        let mut child = std::process::Command::new("sleep")
            .arg("10")
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        assert_eq!(
            kind(&host(Some(mine + 1)), pid),
            Some(io::ErrorKind::InvalidInput)
        );
        // Opening another process's memory needs ptrace rights (root in the Linux tests).
        if let Some(k) = kind(&host(Some(mine)), pid) {
            assert_ne!(k, io::ErrorKind::InvalidInput);
        }
        child.kill().unwrap();
        child.wait().unwrap();
    }
}
