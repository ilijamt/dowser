use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;

/// Memory scanner daemon for the Steam Deck, driven over HTTP.
///
/// The password comes from DOWSER_PASSWORD, never from argv: argv is visible to every
/// user in `ps`.
#[derive(Parser, Debug)]
#[command(version)]
struct Args {
    /// Address to listen on.
    #[arg(long, default_value = "0.0.0.0:8787")]
    listen: SocketAddr,

    /// Folder with the built UI. Default: ../dist/web relative to the binary.
    #[arg(long)]
    web: Option<PathBuf>,

    /// Only list processes of this user; -1 lists all.
    #[arg(long, default_value_t = 1000, allow_negative_numbers = true)]
    uid: i64,

    /// Scan threads. Default: number of CPUs.
    #[arg(long)]
    workers: Option<usize>,
}

/// Matches the Decky plugin layout: bin/dowserd next to dist/web.
fn default_web_dir(exe: &Path) -> PathBuf {
    exe.parent()
        .unwrap_or(Path::new("."))
        .join("..")
        .join("dist")
        .join("web")
}

fn main() -> ExitCode {
    let args = Args::parse();

    let password = std::env::var("DOWSER_PASSWORD").unwrap_or_default();
    if password.is_empty() {
        eprintln!("dowserd: DOWSER_PASSWORD is not set");
        return ExitCode::from(2);
    }

    let web = args.web.unwrap_or_else(|| {
        let exe = std::env::current_exe().unwrap_or_default();
        default_web_dir(&exe)
    });
    let workers = args
        .workers
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()));

    eprintln!(
        "dowserd {}: listen {}, web {}, uid {}, workers {}",
        env!("CARGO_PKG_VERSION"),
        args.listen,
        web.display(),
        args.uid,
        workers
    );
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_dir_is_next_to_bin() {
        let dir = default_web_dir(Path::new("/plugins/dowser/bin/dowserd"));
        assert_eq!(dir, PathBuf::from("/plugins/dowser/bin/../dist/web"));
    }

    #[test]
    fn negative_uid_lists_all() {
        let args = Args::try_parse_from(["dowserd", "--uid", "-1"]).unwrap();
        assert_eq!(args.uid, -1);
    }
}
