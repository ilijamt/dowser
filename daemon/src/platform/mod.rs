//! The OS layer: everything that reaches the operating system lives here, one backend per
//! OS chosen at compile time. The engine sees a backend only through `Host`, `Memory` and
//! `Tracee`; code outside `platform/` never names an OS.
//!
//! A backend provides `host(&HostOptions)` and `CAPS`. Today there is `linux` and
//! `unsupported` (any other OS: the daemon and its UI run, but no process can be opened).

use std::sync::Arc;

use crate::process::Host;

pub mod fs;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as backend;

#[cfg(not(target_os = "linux"))]
mod unsupported;
#[cfg(not(target_os = "linux"))]
use unsupported as backend;

pub use backend::CAPS;

/// What the command line says about which processes to list.
pub struct HostOptions {
    /// Only processes of this user (a uid on Linux); None lists all.
    pub uid: Option<u32>,
    /// Lowercase name patterns never listed (`process::default_hidden` unless `--hide`).
    pub hidden: Vec<String>,
}

/// What this build's backend can do; features it cannot serve are switched off at start.
pub struct Caps {
    /// `Memory::tracee()` can return a `Tracee` (find what writes, code injection).
    pub tracee: bool,
    /// The machine code the `Tracee` and the assembler handle.
    pub code_arch: Option<Arch>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    X86_64,
}

impl Caps {
    /// Whether the debugger features (ptrace on Linux) can run here.
    pub fn debugger(&self) -> bool {
        cfg!(feature = "debugger") && self.tracee && self.code_arch == Some(Arch::X86_64)
    }
}

/// The process host for this OS.
pub fn host(opts: HostOptions) -> Arc<dyn Host> {
    backend::host(opts)
}

/// Resolves when the OS asks dowserd to stop (SIGTERM or SIGINT on Unix, Ctrl+C
/// elsewhere); the caller then runs `Engine::shutdown`.
pub async fn shutdown_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate())?;
        let mut int = signal(SignalKind::interrupt())?;
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
        Ok(())
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}
