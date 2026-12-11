//! The OS layer: everything that reaches the operating system lives here, one backend per
//! OS chosen at compile time. The engine sees a backend only through `Host`, `Memory` and
//! `Tracee`; code outside `platform/` never names an OS.
//!
//! A backend provides `host(&HostOptions)` and `CAPS`. Today there is `linux` and
//! `unsupported` (any other OS: the daemon and its UI run, but no process can be opened).

use std::io;
use std::net::Ipv4Addr;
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

/// This machine's IPv4 addresses other than loopback: the one that routes to the LAN
/// first (a UDP socket `connect`ed to a private address; no packet is sent), then the
/// other interfaces' addresses.
pub fn lan_ips() -> Vec<String> {
    let mut ips = Vec::new();
    if let Ok(s) = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        && s.connect((Ipv4Addr::new(10, 255, 255, 255), 1)).is_ok()
        && let Ok(std::net::SocketAddr::V4(a)) = s.local_addr()
    {
        ips.push(*a.ip());
    }
    ips.extend(interface_ips());
    let mut out: Vec<String> = Vec::new();
    for ip in ips {
        let s = ip.to_string();
        if !ip.is_loopback() && ip.octets()[0] != 0 && !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

#[cfg(unix)]
fn interface_ips() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills `head` with a list freed below; every node and address
    // pointer is checked before use.
    unsafe {
        if libc::getifaddrs(&mut head) != 0 {
            return out;
        }
        let mut p = head;
        while !p.is_null() {
            let a = (*p).ifa_addr;
            if !a.is_null() && i32::from((*a).sa_family) == libc::AF_INET {
                let sin = &*(a as *const libc::sockaddr_in);
                out.push(Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)));
            }
            p = (*p).ifa_next;
        }
        libc::freeifaddrs(head);
    }
    out
}

#[cfg(not(unix))]
fn interface_ips() -> Vec<Ipv4Addr> {
    Vec::new()
}

/// Fills `buf` from the OS's random source (for passwords).
pub fn random_bytes(buf: &mut [u8]) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom")?.read_exact(buf)
    }
    #[cfg(not(unix))]
    {
        let _ = buf;
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

/// Replaces this process with a fresh start of the same executable, with the same
/// arguments and environment (and the same PID, so whoever started it still has it).
/// Returns only on failure.
pub fn reexec() -> io::Error {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let mut args = std::env::args_os();
        let arg0 = args.next().unwrap_or_default();
        std::process::Command::new(backend::self_exe())
            .arg0(arg0)
            .args(args)
            .exec()
    }
    #[cfg(not(unix))]
    io::Error::from(io::ErrorKind::Unsupported)
}
