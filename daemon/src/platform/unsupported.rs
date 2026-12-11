//! Any OS without a backend yet: the daemon and its UI run (useful for UI work), but
//! listing or opening a process fails with `Unsupported`.

use std::io;
use std::sync::Arc;

use super::{Caps, HostOptions};
use crate::memory::Memory;
use crate::process::{Host, ProcInfo};

pub const CAPS: Caps = Caps {
    tracee: false,
    code_arch: None,
};

struct NoHost;

fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "process access is not supported on this OS yet",
    )
}

impl Host for NoHost {
    fn processes(&self) -> io::Result<Vec<ProcInfo>> {
        Err(unsupported())
    }

    fn open(&self, _pid: i32) -> io::Result<Arc<dyn Memory>> {
        Err(unsupported())
    }
}

pub fn host(_opts: HostOptions) -> Arc<dyn Host> {
    Arc::new(NoHost)
}

/// The running executable, for restarting it.
pub fn self_exe() -> std::path::PathBuf {
    std::env::current_exe().unwrap_or_default()
}
