use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use dowserd::api;
use dowserd::engine::{Config, Engine};
use dowserd::features::{Feature, Features};
use dowserd::platform::{self, HostOptions};
use dowserd::process::default_hidden;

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

    /// Opt-in features to switch on, comma-separated: `mcp` (the MCP endpoint for AI
    /// agents at /mcp) and `mcp-inject` (its code injection tools).
    #[arg(long, value_enum, value_delimiter = ',')]
    enable: Vec<Feature>,

    /// A shared knowledge repository on GitHub, `owner/name` or `owner/name@branch`:
    /// game notes and saved lists to download, and to upload as pull requests with the
    /// token in `DOWSER_REPO_TOKEN`. Repeat it (or separate with commas) for several; the
    /// first is the default. Needs `--data`.
    #[arg(long, value_delimiter = ',')]
    repo: Vec<String>,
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
    // Without a platform `Tracee` the UI should not offer them (tests still drive them
    // through the fake memory).
    if !platform::CAPS.debugger() {
        disabled.extend(Feature::DEBUGGER);
    }
    let mut enable = args.enable.clone();
    enable.retain(|&f| f != Feature::Repo);
    #[cfg(feature = "repo")]
    let mut remotes = Vec::new();
    #[cfg(feature = "repo")]
    for spec in args.repo.iter().filter(|s| !s.trim().is_empty()) {
        let token = std::env::var("DOWSER_REPO_TOKEN").ok();
        match dowserd::knowledge::repo::Remote::parse(spec, token) {
            Ok(r) => remotes.push(r),
            Err(e) => {
                eprintln!("dowserd: {e}");
                return ExitCode::from(2);
            }
        }
    }
    #[cfg(feature = "repo")]
    if !remotes.is_empty() {
        enable.push(Feature::Repo);
    }
    #[cfg(not(feature = "repo"))]
    if !args.repo.is_empty() {
        eprintln!("dowserd: this build has no shared repository support; --repo ignored");
    }
    let features = Features::with(&enable, &disabled, args.data.is_some());
    let hidden = match args.hide {
        Some(list) => list
            .iter()
            .map(|p| p.trim().to_ascii_lowercase())
            .filter(|p| !p.is_empty())
            .collect(),
        None => default_hidden(),
    };
    let host = platform::host(HostOptions { uid, hidden });
    let engine = Engine::new(
        host,
        Config {
            workers,
            reserve: args.reserve_mb << 20,
            features,
            data: args.data,
        },
    );
    #[cfg(feature = "repo")]
    if features.has(Feature::Repo) {
        engine.set_repos(remotes);
    } else if !remotes.is_empty() {
        eprintln!("dowserd: --repo needs --data; shared repositories are off");
    }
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
    let code = tokio::select! {
        r = api::serve(listener, router) => {
            if let Err(e) = &r {
                eprintln!("dowserd: {e}");
            }
            if r.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
        }
        r = platform::shutdown_signal() => match r {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("dowserd: cannot handle signals: {e}");
                ExitCode::FAILURE
            }
        },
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
