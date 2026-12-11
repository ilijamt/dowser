//! The `Host` trait that lists processes and hands out their memory, and the name rules
//! every backend lists them by (`platform/` has the backends).

use std::io;
use std::sync::Arc;

use serde::Serialize;

use crate::memory::Memory;

#[derive(Clone, Debug, Serialize, PartialEq, Eq, utoipa::ToSchema)]
pub struct ProcInfo {
    pub pid: i32,
    pub name: String,
    pub cmdline: String,
}

pub trait Host: Send + Sync {
    /// Attachable processes, newest PID first.
    fn processes(&self) -> io::Result<Vec<ProcInfo>>;
    /// A process's memory. `NotFound`: no such process; `InvalidInput`: one that may not
    /// be attached to (the message says why); anything else is the OS failing.
    fn open(&self, pid: i32) -> io::Result<Arc<dyn Memory>>;
}

/// Short names (without `.exe`, case-insensitive) that are never games, one pattern a line;
/// `*` matches any run of characters. Shipped in the plugin too, as the panel's default.
const DEFAULT_HIDDEN: &str = include_str!("hidden.txt");

/// The built-in hidden-process patterns.
pub fn default_hidden() -> Vec<String> {
    DEFAULT_HIDDEN
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_ascii_lowercase)
        .collect()
}

/// Interpreters whose script (argv[1]) names the process for blacklisting.
const INTERPRETERS: &[&str] = &["python*", "sh", "bash", "perl"];

fn glob(pattern: &str, s: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == s,
        Some((head, tail)) => {
            let Some(rest) = s.strip_prefix(head) else {
                return false;
            };
            (0..=rest.len()).any(|i| rest.is_char_boundary(i) && glob(tail, &rest[i..]))
        }
    }
}

fn listed<S: AsRef<str>>(list: &[S], name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    list.iter().any(|p| glob(p.as_ref(), &name))
}

/// Last path component, for Unix and Windows paths (Proton games report `Z:\...\Game.exe`).
fn basename(arg: &str) -> &str {
    arg.rsplit(['/', '\\']).next().unwrap_or(arg)
}

fn strip_exe(name: &str) -> &str {
    let n = name.len();
    if n > 4 && name[n - 4..].eq_ignore_ascii_case(".exe") {
        &name[..n - 4]
    } else {
        name
    }
}

/// Returns `(display name, hidden)` for a command line split into arguments.
pub fn classify(hidden: &[String], args: &[&str]) -> (String, bool) {
    let display = basename(args[0]);
    let mut blocked = listed(hidden, strip_exe(display));
    if listed(INTERPRETERS, display)
        && let Some(script) = args.get(1)
    {
        blocked |= listed(hidden, strip_exe(basename(script)));
    }
    (display.to_string(), blocked)
}

/// Fixed process list backed by fake memory, for tests.
#[cfg(any(test, feature = "fake"))]
pub struct FakeHost {
    pub procs: Vec<(ProcInfo, Arc<dyn Memory>)>,
}

#[cfg(any(test, feature = "fake"))]
impl Host for FakeHost {
    fn processes(&self) -> io::Result<Vec<ProcInfo>> {
        Ok(self.procs.iter().map(|(p, _)| p.clone()).collect())
    }

    fn open(&self, pid: i32) -> io::Result<Arc<dyn Memory>> {
        self.procs
            .iter()
            .find(|(p, _)| p.pid == pid)
            .map(|(_, m)| m.clone())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such process"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(glob("xdg-*", "xdg-desktop-portal-kde"));
        assert!(glob("wine*-preloader", "wine64-preloader"));
        assert!(glob("steam", "steam"));
        assert!(!glob("steam", "steamapp"));
        assert!(!glob("sshd*", "xsshd"));
    }

    fn classify(args: &[&str]) -> (String, bool) {
        super::classify(&default_hidden(), args)
    }

    #[test]
    fn default_list_parses() {
        let list = default_hidden();
        assert!(list.contains(&"wine*-preloader".to_string()));
        assert!(list.iter().all(|p| !p.is_empty() && !p.starts_with('#')));
    }

    #[test]
    fn names_and_blacklist() {
        assert_eq!(
            classify(&[r"Z:\home\deck\Games\Hades\Hades.exe"]),
            ("Hades.exe".into(), false)
        );
        assert_eq!(
            classify(&[r"C:\windows\system32\services.exe"]),
            ("services.exe".into(), true)
        );
        assert_eq!(
            classify(&[
                "/usr/bin/python3",
                "/steam/Proton/proton",
                "waitforexitandrun",
                "Game.exe"
            ]),
            ("python3".into(), true)
        );
        assert_eq!(
            classify(&[
                "/home/deck/.steam/ubuntu12_32/reaper",
                "SteamLaunch",
                "Game.exe"
            ]),
            ("reaper".into(), true)
        );
        assert_eq!(
            classify(&["/usr/bin/Xwayland", ":0"]),
            ("Xwayland".into(), true)
        );
        assert_eq!(classify(&["./celeste"]), ("celeste".into(), false));
        // Seen on a Deck next to a Proton game.
        for helper in [
            r"S:\steamapps\common\Game\UnityCrashHandler64.exe",
            r"\\?\S:\steamapps\common\Proton 11.0\files\share\wine/../xalia/xalia.exe",
            "/usr/lib/pressure-vessel/from-host/libexec/steam-runtime-tools-0/pv-adverb",
            "/x/srt-bwrap",
            "steam-runtime-launch-client",
            "/x/x86_64-linux-gnu-srt-launcher-service",
            "/usr/lib/ibus/ibus-engine-simple",
            "/usr/lib/at-spi2-registryd",
            "/proc/self/exe",
            "/usr/lib/speech-dispatcher/speech-dispatcher-modules/sd_espeak-ng",
            "(sd-pam)",
        ] {
            assert!(classify(&[helper]).1, "{helper}");
        }
    }

    #[test]
    fn hidden_list_is_replaceable() {
        let only = vec!["celeste".to_string()];
        assert!(super::classify(&only, &["./celeste"]).1);
        assert!(!super::classify(&only, &["/usr/bin/Xwayland"]).1);
        assert!(!super::classify(&[], &["./celeste"]).1);
    }
}
