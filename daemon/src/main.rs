use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::Parser;
use dowserd::api;
use dowserd::engine::{Config, Engine};
use dowserd::features::{Feature, Features};
use dowserd::process::{LinuxHost, default_hidden};
use tokio::signal::unix::{SignalKind, signal};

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

    /// Serve the API without a password. Then it only answers same-origin requests to an
    /// IP address or local hostname.
    #[arg(long)]
    no_auth: bool,

    /// Memory (MB) a first scan leaves free for the game.
    #[arg(long, default_value_t = 1024)]
    reserve_mb: u64,

    /// Folder for saved address and pointer lists, one subfolder per game. Without it
    /// the `files` feature is off.
    #[arg(long)]
    data: Option<PathBuf>,

    /// Process name patterns never listed, comma-separated (`*` matches any run of
    /// characters); replaces the built-in list. Empty lists everything.
    #[arg(long, value_delimiter = ',')]
    hide: Option<Vec<String>>,

    /// Features to switch off, comma-separated: their routes and status fields are
    /// left out.
    #[arg(long, value_enum, value_delimiter = ',')]
    disable: Vec<Feature>,
}

/// Matches the Decky plugin layout: bin/dowserd next to dist/web.
fn default_web_dir(exe: &Path) -> PathBuf {
    exe.parent()
        .unwrap_or(Path::new("."))
        .join("..")
        .join("dist")
        .join("web")
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();

    let password = std::env::var("DOWSER_PASSWORD").unwrap_or_default();
    if password.is_empty() && !args.no_auth {
        eprintln!("dowserd: DOWSER_PASSWORD is not set (or pass --no-auth)");
        return ExitCode::from(2);
    }
    let password = (!args.no_auth).then_some(password.as_str());

    let web = args.web.unwrap_or_else(|| {
        let exe = std::env::current_exe().unwrap_or_default();
        default_web_dir(&exe)
    });
    let web = if web.join("index.html").is_file() {
        Some(web)
    } else {
        eprintln!("dowserd: no UI at {}; serving the API only", web.display());
        None
    };
    let workers = args
        .workers
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()));
    let uid = u32::try_from(args.uid).ok();

    let mut disabled = args.disable.clone();
    // ptrace and the debug registers are only wired up for x86-64 Linux; elsewhere the
    // UI should not offer them (tests still drive them through the fake memory).
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        disabled.extend([
            Feature::Trace,
            Feature::Catchers,
            Feature::Scripts,
            Feature::Speedhack,
        ]);
    }
    let features = Features::new(&disabled, args.data.is_some());
    let hidden = match args.hide {
        Some(list) => list
            .iter()
            .map(|p| p.trim().to_ascii_lowercase())
            .filter(|p| !p.is_empty())
            .collect(),
        None => default_hidden(),
    };
    let host = LinuxHost { uid, hidden };
    let engine = Engine::new(
        Arc::new(host),
        Config {
            workers,
            reserve: args.reserve_mb << 20,
            features,
            data: args.data,
        },
    );
    engine.start_freezer();
    let router = api::router(engine.clone(), password, web.as_deref());

    let listener = match tokio::net::TcpListener::bind(args.listen).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("dowserd: listening on {}: {e}", args.listen);
            return ExitCode::FAILURE;
        }
    };
    eprintln!(
        "dowserd {} listening on {} (uid {}, {workers} scan threads, features: {}{})",
        env!("CARGO_PKG_VERSION"),
        args.listen,
        uid.map_or("all".into(), |u| u.to_string()),
        features.names().join(","),
        if args.no_auth { ", NO PASSWORD" } else { "" },
    );
    let (Ok(mut term), Ok(mut int)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    ) else {
        eprintln!("dowserd: cannot handle signals");
        return ExitCode::FAILURE;
    };
    let code = tokio::select! {
        r = api::serve(listener, router) => {
            if let Err(e) = &r {
                eprintln!("dowserd: {e}");
            }
            if r.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
        }
        _ = term.recv() => ExitCode::SUCCESS,
        _ = int.recv() => ExitCode::SUCCESS,
    };
    // Also on an error: the game must not keep our hooks or stay paused.
    let _ = tokio::task::spawn_blocking(move || engine.shutdown()).await;
    eprintln!("dowserd: stopped");
    code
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
    fn disable_takes_known_feature_names() {
        let args = Args::try_parse_from(["dowserd", "--disable", "trace,catchers"]).unwrap();
        assert_eq!(args.disable, [Feature::Trace, Feature::Catchers]);
        let err = Args::try_parse_from(["dowserd", "--disable", "trace,debug"]).unwrap_err();
        assert!(err.to_string().contains("invalid value 'debug'"), "{err}");
    }

    #[test]
    fn hide_takes_a_list_or_nothing() {
        let args = Args::try_parse_from(["dowserd", "--hide", "Foo*,bar"]).unwrap();
        assert_eq!(args.hide.unwrap(), ["Foo*", "bar"]);
        let args = Args::try_parse_from(["dowserd", "--hide", ""]).unwrap();
        assert!(args.hide.is_some());
        assert!(Args::try_parse_from(["dowserd"]).unwrap().hide.is_none());
    }

    #[test]
    fn negative_uid_lists_all() {
        let args = Args::try_parse_from(["dowserd", "--uid", "-1"]).unwrap();
        assert_eq!(args.uid, -1);
    }
}
