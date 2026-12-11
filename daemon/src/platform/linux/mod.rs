//! Linux: `/proc` for processes, maps and memory, signals for pause and kill, ptrace for
//! the debugger features (x86-64 only).

use std::sync::Arc;

use super::{Arch, Caps, HostOptions};
use crate::process::Host;

mod memory;
mod process;
#[cfg(all(feature = "debugger", target_arch = "x86_64"))]
mod ptrace;

pub use memory::ProcMemory;
pub use process::LinuxHost;

pub const CAPS: Caps = Caps {
    tracee: cfg!(target_arch = "x86_64"),
    code_arch: if cfg!(target_arch = "x86_64") {
        Some(Arch::X86_64)
    } else {
        None
    },
};

pub fn host(opts: HostOptions) -> Arc<dyn Host> {
    Arc::new(LinuxHost {
        uid: opts.uid,
        hidden: opts.hidden,
    })
}

/// The running executable, for restarting it: still the same file after a reinstall
/// replaced the one on disk.
pub fn self_exe() -> std::path::PathBuf {
    "/proc/self/exe".into()
}
