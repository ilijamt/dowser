use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use dowserd::api;
use dowserd::engine::{Config, Engine};
use dowserd::features::{Feature, Features};
use dowserd::platform::{self, HostOptions};
use dowserd::process::default_hidden;
use dowserd::settings::{self, Env, Launch, Settings, Store};

/// Memory scanner daemon for the Steam Deck, driven over HTTP.
///
/// The password comes from DOWSER_PASSWORD (or the settings file), never from argv: argv
/// is visible to every user in `ps`.
#[derive(Parser, Debug)]
#[command(version, args_conflicts_with_subcommands = true)]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,

    /// The settings file (the Decky plugin's): port, listen address, password, threads,
    /// features, repositories and hidden processes come from it instead of the flags and
    /// environment, and the web UI can change it (the daemon then restarts itself).
    #[arg(long, conflicts_with_all = ["listen", "uid", "workers", "no_auth", "hide", "enable", "repo"])]
    settings: Option<PathBuf>,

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

#[derive(Subcommand, Debug)]
enum Command {
    /// Reads or changes a settings file without a running daemon (the Decky panel's way
    /// to it). Prints the settings as JSON, with the password but never the upload token;
    /// a refused change prints `{"error": ...}` and exits with 1.
    Settings {
        #[command(subcommand)]
        op: SettingsOp,
    },
}

#[derive(Subcommand, Debug)]
enum SettingsOp {
    /// Prints the settings (creating the file, with a new password, on first use).
    Get(SettingsFile),
    /// Applies a JSON object of changes read from stdin, all or nothing; the output adds
    /// `restart`: whether a running daemon must restart to apply them.
    Set(SettingsFile),
    /// Saves a new random password.
    GeneratePassword(SettingsFile),
}

#[derive(clap::Args, Debug)]
struct SettingsFile {
    #[arg(long)]
    settings: PathBuf,
}

/// A change `dowserd settings` makes to the loaded file.
type Change = Box<dyn FnOnce(&mut Settings, &Env) -> Result<(), String>>;

/// `dowserd settings ...`: the output, and the exit code.
fn settings_command(op: SettingsOp, stdin: impl std::io::Read) -> (serde_json::Value, u8) {
    let env = Env::current();
    let fail = |code, msg: String| (serde_json::json!({ "error": msg }), code);
    let (path, change): (_, Option<Change>) = match op {
        SettingsOp::Get(f) => (f.settings, None),
        SettingsOp::Set(f) => {
            let patch: serde_json::Map<String, serde_json::Value> =
                match serde_json::from_reader(stdin) {
                    Ok(p) => p,
                    Err(e) => return fail(1, format!("not a JSON object: {e}")),
                };
            (
                f.settings,
                Some(Box::new(move |s: &mut Settings, env: &Env| {
                    s.patch(patch.iter().map(|(k, v)| (k.as_str(), v)), env)
                })),
            )
        }
        SettingsOp::GeneratePassword(f) => match settings::new_password() {
            Ok(p) => (
                f.settings,
                Some(Box::new(move |s: &mut Settings, _: &Env| {
                    s.password = p;
                    Ok(())
                })),
            ),
            Err(e) => return fail(2, e.to_string()),
        },
    };
    let s = match Settings::load(&path, &env) {
        Ok(s) => s,
        Err(e) => return fail(2, format!("{}: {e}", path.display())),
    };
    let (s, restart) = match change {
        None => (s, false),
        Some(change) => {
            let store = Store::new(path.clone(), s.launch()).with_env(env.clone());
            match store.change(change) {
                Ok(c) => (c.settings, c.restart),
                Err(Ok(e)) => return fail(1, e),
                Err(Err(e)) => return fail(2, format!("{}: {e}", path.display())),
            }
        }
    };
    let mut out = s.panel(&env);
    out.insert("restart".into(), restart.into());
    (out.into(), 0)
}

/// Matches the Decky plugin layout: bin/dowserd next to dist/web.
fn default_web_dir(exe: &Path) -> PathBuf {
    exe.parent()
        .unwrap_or(Path::new("."))
        .join("..")
        .join("dist")
        .join("web")
}

/// How long dowserd gives itself to let go of the game when it stops or restarts.
const SHUTDOWN_LIMIT: std::time::Duration = std::time::Duration::from_millis(3500);

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    if let Some(Command::Settings { op }) = args.command {
        let (out, code) = settings_command(op, std::io::stdin().lock());
        println!("{out}");
        return ExitCode::from(code);
    }

    let (launch, store) = match &args.settings {
        Some(path) => match Settings::load(path, &Env::current()) {
            Ok(s) => {
                let launch = s.launch();
                let store = Arc::new(Store::new(path.clone(), launch.clone()));
                (launch, Some(store))
            }
            Err(e) => {
                eprintln!("dowserd: settings {}: {e}", path.display());
                return ExitCode::from(2);
            }
        },
        None => match launch_from_args(&args) {
            Ok(l) => (l, None),
            Err(e) => {
                eprintln!("dowserd: {e}");
                return ExitCode::from(2);
            }
        },
    };
    let password = launch.password.as_deref();
    let no_auth = password.is_none();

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
    let workers = launch
        .workers
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()));
    let uid = launch.uid;

    let mut disabled = args.disable.clone();
    disabled.extend(&launch.disable);
    // Without a platform `Tracee` the UI should not offer them (tests still drive them
    // through the fake memory).
    if !platform::CAPS.debugger() {
        disabled.extend(Feature::DEBUGGER);
    }
    let mut enable = launch.enable.clone();
    enable.retain(|&f| f != Feature::Repo);
    #[cfg(feature = "repo")]
    let mut remotes = Vec::new();
    #[cfg(feature = "repo")]
    for spec in launch.repos.iter().filter(|s| !s.trim().is_empty()) {
        let token = launch.repo_token.clone();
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
    if !launch.repos.is_empty() {
        eprintln!("dowserd: this build has no shared repository support; --repo ignored");
    }
    let features = Features::with(&enable, &disabled, args.data.is_some());
    let hidden = match launch.hidden {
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
    let router = api::router_with(engine.clone(), password, web.as_deref(), store.clone());

    let listener = match tokio::net::TcpListener::bind(launch.listen).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("dowserd: listening on {}: {e}", launch.listen);
            return ExitCode::FAILURE;
        }
    };
    eprintln!(
        "dowserd {} listening on {} (uid {}, {workers} scan threads, features: {}{})",
        env!("CARGO_PKG_VERSION"),
        launch.listen,
        uid.map_or("all".into(), |u| u.to_string()),
        features.names().join(","),
        if no_auth { ", NO PASSWORD" } else { "" },
    );
    let closing = engine.clone();
    let restart = async {
        match &store {
            Some(s) => s.restart_requested().await,
            None => std::future::pending().await,
        }
        // Nothing new starts in the wait below; shutdown stops what runs.
        closing.close();
        // Lets the answer that asked for it reach the client first.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    };
    let mut restarting = false;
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
        () = restart => {
            restarting = true;
            ExitCode::SUCCESS
        }
    };
    // Whatever holds the release up, the process ends (or restarts) before the plugin's
    // 4 s wait and Decky's 5 s limit, past which Decky kills the plugin and can leave the
    // Steam UI waiting. Exiting is no worse than that SIGKILL: the kernel detaches any
    // ptrace session.
    std::thread::spawn(move || {
        std::thread::sleep(SHUTDOWN_LIMIT);
        eprintln!(
            "dowserd: letting go of the game took longer than {} s; {}",
            SHUTDOWN_LIMIT.as_secs_f32(),
            if restarting {
                "restarting anyway"
            } else {
                "exiting anyway"
            }
        );
        if restarting {
            let e = platform::reexec();
            eprintln!("dowserd: cannot restart: {e}");
        }
        std::process::exit(1);
    });
    let started = std::time::Instant::now();
    // Also on an error: the game must not keep our hooks or stay paused.
    let _ = tokio::task::spawn_blocking(move || engine.shutdown()).await;
    if started.elapsed() > std::time::Duration::from_secs(1) {
        eprintln!(
            "dowserd: letting go of the game took {} ms",
            started.elapsed().as_millis()
        );
    }
    if restarting {
        eprintln!("dowserd: restarting with the new settings");
        let e = platform::reexec();
        eprintln!("dowserd: cannot restart: {e}");
        return ExitCode::FAILURE;
    }
    eprintln!("dowserd: stopped");
    // Not a return: dropping the runtime waits for every blocking task, and one stuck in a
    // request would keep the process alive past the plugin's wait (2026-12-11 on the Deck).
    std::process::exit(if code == ExitCode::SUCCESS { 0 } else { 1 })
}

/// The configuration from the flags and environment, without `--settings`.
fn launch_from_args(args: &Args) -> Result<Launch, String> {
    let password = std::env::var("DOWSER_PASSWORD").unwrap_or_default();
    if password.is_empty() && !args.no_auth {
        return Err("DOWSER_PASSWORD is not set (or pass --no-auth)".into());
    }
    Ok(Launch {
        listen: args.listen,
        password: (!args.no_auth).then_some(password),
        uid: u32::try_from(args.uid).ok(),
        workers: args.workers,
        hidden: args.hide.clone(),
        disable: Vec::new(),
        enable: args.enable.clone(),
        repos: args.repo.clone(),
        repo_token: std::env::var("DOWSER_REPO_TOKEN").ok(),
    })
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
    fn settings_replaces_the_flags_it_covers() {
        let args =
            Args::try_parse_from(["dowserd", "--settings", "/s.json", "--data", "/d"]).unwrap();
        assert_eq!(args.settings.unwrap(), PathBuf::from("/s.json"));
        for extra in [
            &["--listen", "127.0.0.1:1"][..],
            &["--no-auth"],
            &["--uid", "1"],
            &["--repo", "a/b"],
        ] {
            let mut argv = vec!["dowserd", "--settings", "/s.json"];
            argv.extend(extra);
            assert!(Args::try_parse_from(argv).is_err(), "{extra:?}");
        }
    }

    fn file(name: &str) -> SettingsFile {
        let dir = std::env::temp_dir().join(format!("dowser-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        SettingsFile {
            settings: dir.join("settings.json"),
        }
    }

    #[test]
    fn settings_command_reads_and_changes_the_file() {
        let f = file("cmd");
        let path = f.settings.clone();
        let (out, code) = settings_command(SettingsOp::Get(f), std::io::empty());
        assert_eq!(code, 0);
        let pw = out["password"].as_str().unwrap().to_string();
        assert_eq!(pw.len(), 16);
        assert!(out.get("repo_token").is_none());
        assert_eq!(out["restart"], false);

        let set = |json: &str| {
            let f = SettingsFile {
                settings: path.clone(),
            };
            settings_command(SettingsOp::Set(f), json.as_bytes())
        };
        let (out, code) = set(r#"{"enabled": true, "repo_token": "ghp_secret"}"#);
        assert_eq!(code, 0, "{out}");
        assert_eq!(out["enabled"], true);
        assert_eq!(out["repo_token_set"], true);
        assert_eq!(
            out["restart"], true,
            "the token goes to the default repository"
        );
        assert!(!out.to_string().contains("ghp_secret"));
        let (out, code) = set(r#"{"port": 80, "workers": 0}"#);
        assert_eq!(code, 1);
        let e = out["error"].as_str().unwrap();
        assert!(e.contains("port:") && e.contains("workers:"), "{e}");
        let (out, code) = set(r#"{"port": 9000}"#);
        assert_eq!(
            (code, &out["port"], &out["restart"]),
            (0, &9000.into(), &true.into())
        );
        let (out, code) = set("[1]");
        assert_eq!(code, 1, "{out}");

        let f = SettingsFile {
            settings: path.clone(),
        };
        let (out, code) = settings_command(SettingsOp::GeneratePassword(f), std::io::empty());
        assert_eq!(code, 0);
        assert_ne!(out["password"], pw.as_str());
        assert_eq!(out["restart"], true);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn negative_uid_lists_all() {
        let args = Args::try_parse_from(["dowserd", "--uid", "-1"]).unwrap();
        assert_eq!(args.uid, -1);
    }
}
