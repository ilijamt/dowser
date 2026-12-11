//! The settings file (`--settings`): what the Decky panel and the web UI's Settings
//! screen change, read at start and turned into the daemon's configuration (`Launch`).
//! One implementation for both: the panel goes through `dowserd settings ...`, the web
//! through `GET`/`PUT /api/settings`.
//!
//! The JSON keys are the ones the plugin used before the daemon owned the file, so an
//! existing file loads unchanged. Every value is checked on load too: a bad one (a
//! hand-edited file) falls back to its default, except `listen`, which falls back to
//! `localhost` so it never exposes more than was chosen.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;
use serde_json::{Map, Value};

use crate::features::Feature;
use crate::platform;

pub const DEFAULT_PORT: u16 = 8787;
pub const DEFAULT_REPO: &str = "ilijamt/dowser-packs";
const MAX_HIDDEN: usize = 256;
const MAX_REPOS: usize = 8;
const MIN_PASSWORD: usize = 12;
/// The uid of the `deck` user, whose processes are listed unless `all_users`.
const DECK_UID: u32 = 1000;

/// The settings file's contents, every value checked.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Settings {
    /// Whether the plugin starts dowserd (the panel's Enable); not the daemon's business.
    pub enabled: bool,
    pub port: u16,
    /// `all`, `localhost` or an IPv4 address of this machine.
    pub listen: String,
    pub password: String,
    pub require_password: bool,
    /// Every user's processes, not only the `deck` user's.
    pub all_users: bool,
    /// Scan threads; None: one per CPU.
    pub workers: Option<usize>,
    /// Find what writes and code injection (the ptrace features).
    pub debugger: bool,
    pub mcp: bool,
    pub mcp_inject: bool,
    pub repos: Vec<String>,
    pub repo_token: String,
    /// None follows the built-in list; a list replaces it.
    pub hidden: Option<Vec<String>>,
}

/// What checking a value needs to know about this machine.
#[derive(Clone, Debug)]
pub struct Env {
    pub ips: Vec<String>,
    pub cpus: usize,
    /// The built-in hidden list (`process::default_hidden`), without duplicates.
    pub default_hidden: Vec<String>,
}

impl Env {
    pub fn current() -> Self {
        let mut default_hidden: Vec<String> = Vec::new();
        for p in crate::process::default_hidden() {
            if !default_hidden.contains(&p) {
                default_hidden.push(p);
            }
        }
        Self {
            ips: platform::lan_ips(),
            cpus: std::thread::available_parallelism().map_or(1, |n| n.get()),
            default_hidden,
        }
    }
}

/// What the daemon is started with, from the settings: two settings files that give the
/// same `Launch` need no restart between them.
#[derive(Clone, Debug, PartialEq)]
pub struct Launch {
    pub listen: SocketAddr,
    /// None: open mode.
    pub password: Option<String>,
    /// None lists every user's processes.
    pub uid: Option<u32>,
    pub workers: Option<usize>,
    /// None: the built-in list.
    pub hidden: Option<Vec<String>>,
    pub disable: Vec<Feature>,
    pub enable: Vec<Feature>,
    pub repos: Vec<String>,
    pub repo_token: Option<String>,
}

/// Renames a settings file that could not be used to `<file>.bad`, for the user to look at.
fn set_aside(path: &Path, e: &io::Error) {
    let mut bad = path.as_os_str().to_owned();
    bad.push(".bad");
    match std::fs::rename(path, &bad) {
        Ok(()) => eprintln!(
            "settings: {} could not be used ({e}); moved to {}, starting from the defaults on localhost",
            path.display(),
            Path::new(&bad).display()
        ),
        Err(r) => eprintln!(
            "settings: {} could not be used ({e}) nor moved aside ({r}); starting from the defaults on localhost",
            path.display()
        ),
    }
}

/// A new random password: 12 random bytes as 16 URL-safe characters.
pub fn new_password() -> io::Result<String> {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut b = [0u8; 12];
    platform::random_bytes(&mut b)?;
    let mut out = String::with_capacity(16);
    for c in b.chunks(3) {
        let n = u32::from(c[0]) << 16 | u32::from(c[1]) << 8 | u32::from(c[2]);
        for shift in [18, 12, 6, 0] {
            out.push(ABC[(n >> shift & 63) as usize] as char);
        }
    }
    Ok(out)
}

fn bool_value(v: &Value) -> Result<bool, String> {
    v.as_bool().ok_or_else(|| "must be true or false".into())
}

fn port(v: &Value) -> Result<u16, String> {
    v.as_u64()
        .filter(|p| (1024..=65535).contains(p))
        .map(|p| p as u16)
        .ok_or_else(|| "port must be 1024-65535".into())
}

fn listen(v: &Value, env: &Env) -> Result<String, String> {
    match v.as_str() {
        Some(s @ ("all" | "localhost")) => Ok(s.into()),
        Some(s) if env.ips.iter().any(|ip| ip == s) => Ok(s.into()),
        _ => Err("unknown listen address".into()),
    }
}

/// At boot the network may not be up yet, so a saved LAN IP is kept if it is an address
/// at all; a wrong one only fails to bind, it never widens what listens.
fn listen_saved(v: &Value) -> Result<String, String> {
    match v.as_str() {
        Some(s @ ("all" | "localhost")) => Ok(s.into()),
        Some(s) if s.parse::<Ipv4Addr>().is_ok() => Ok(s.into()),
        _ => Err("unknown listen address".into()),
    }
}

fn password(v: &Value) -> Result<String, String> {
    let s = v.as_str().ok_or("the password must be text")?;
    if s.chars().count() < MIN_PASSWORD {
        return Err(format!(
            "password must be at least {MIN_PASSWORD} characters"
        ));
    }
    if s.chars().any(char::is_whitespace) {
        return Err("password must not contain whitespace".into());
    }
    Ok(s.into())
}

fn workers(v: &Value, env: &Env) -> Result<Option<usize>, String> {
    if v.is_null() {
        return Ok(None);
    }
    v.as_u64()
        .filter(|&n| n >= 1 && n <= env.cpus as u64)
        .map(|n| Some(n as usize))
        .ok_or_else(|| format!("workers must be 1-{}", env.cpus))
}

fn printable(c: char) -> bool {
    c == ' ' || !(c.is_control() || c.is_whitespace())
}

fn hidden(v: &Value, env: &Env) -> Result<Option<Vec<String>>, String> {
    if v.is_null() {
        return Ok(None);
    }
    let list = v
        .as_array()
        .filter(|l| l.len() <= MAX_HIDDEN)
        .ok_or_else(|| format!("hidden processes must be a list of at most {MAX_HIDDEN}"))?;
    let mut out: Vec<String> = Vec::new();
    for p in list {
        let p = p.as_str().ok_or("a hidden process must be text")?;
        let p = p.trim().to_lowercase();
        let n = p.chars().count();
        if !(1..=64).contains(&n) || p.contains(',') || !p.chars().all(printable) {
            return Err("a hidden process is 1-64 characters, without commas".into());
        }
        if !out.contains(&p) {
            out.push(p);
        }
    }
    // The default list again: follow it, so later defaults still apply.
    Ok((out != env.default_hidden).then_some(out))
}

fn repo_part(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('.')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
}

fn repo(v: &Value) -> Result<String, String> {
    const BAD: &str = "a repository is owner/name or owner/name@branch";
    let s = v.as_str().ok_or("a repository must be text")?.trim();
    let (repo, branch) = match s.split_once('@') {
        Some((r, b)) => (r, Some(b)),
        None => (s, None),
    };
    let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
    let mut ok = repo_part(owner) && repo_part(name);
    if let Some(b) = branch {
        ok = ok
            && !b.is_empty()
            && !b.contains("..")
            && b.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_./-".contains(c));
    }
    if ok { Ok(s.into()) } else { Err(BAD.into()) }
}

fn repos(v: &Value) -> Result<Vec<String>, String> {
    let list = v
        .as_array()
        .filter(|l| l.len() <= MAX_REPOS)
        .ok_or_else(|| format!("repositories must be a list of at most {MAX_REPOS}"))?;
    let mut out: Vec<String> = Vec::new();
    for r in list {
        let r = repo(r)?;
        if !out.iter().any(|o| o.eq_ignore_ascii_case(&r)) {
            out.push(r);
        }
    }
    Ok(out)
}

fn repo_token(v: &Value) -> Result<String, String> {
    let s = v.as_str().ok_or("the token must be text")?.trim();
    if s.chars().count() > 255 || !s.chars().all(|c| printable(c) && c != ' ') {
        return Err("the token is up to 255 characters without spaces".into());
    }
    Ok(s.into())
}

/// The keys of the settings file, in its order.
pub const KEYS: &[&str] = &[
    "enabled",
    "port",
    "listen",
    "password",
    "require_password",
    "all_users",
    "workers",
    "debugger",
    "mcp",
    "mcp_inject",
    "repos",
    "repo_token",
    "hidden",
];

/// The API's name of a file key: camelCase (`require_password` is `requirePassword`).
pub fn api_name(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    let mut upper = false;
    for c in key.chars() {
        if c == '_' {
            upper = true;
        } else if upper {
            out.push(c.to_ascii_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

impl Settings {
    /// The defaults, with a new random password.
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            enabled: false,
            port: DEFAULT_PORT,
            listen: "all".into(),
            password: new_password()?,
            require_password: true,
            all_users: false,
            workers: None,
            debugger: true,
            mcp: false,
            mcp_inject: false,
            repos: vec![DEFAULT_REPO.into()],
            repo_token: String::new(),
            hidden: None,
        })
    }

    /// Sets `key` (a file key) to `v` after checking it.
    pub fn set(&mut self, key: &str, v: &Value, env: &Env) -> Result<(), String> {
        match key {
            "enabled" => self.enabled = bool_value(v)?,
            "port" => self.port = port(v)?,
            "listen" => self.listen = listen(v, env)?,
            "password" => self.password = password(v)?,
            "require_password" => self.require_password = bool_value(v)?,
            "all_users" => self.all_users = bool_value(v)?,
            "workers" => self.workers = workers(v, env)?,
            "debugger" => self.debugger = bool_value(v)?,
            "mcp" => self.mcp = bool_value(v)?,
            "mcp_inject" => self.mcp_inject = bool_value(v)?,
            "repos" => self.repos = repos(v)?,
            "repo_token" => self.repo_token = repo_token(v)?,
            "hidden" => self.hidden = hidden(v, env)?,
            _ => return Err("unknown setting".into()),
        }
        Ok(())
    }

    /// Applies every `(key, value)`, all or nothing; the error names each bad key.
    pub fn patch<'a>(
        &mut self,
        changes: impl IntoIterator<Item = (&'a str, &'a Value)>,
        env: &Env,
    ) -> Result<(), String> {
        self.patch_as(changes, env, str::to_string)
    }

    /// As `patch`, the error naming each bad key as `name` gives it.
    pub fn patch_as<'a>(
        &mut self,
        changes: impl IntoIterator<Item = (&'a str, &'a Value)>,
        env: &Env,
        name: impl Fn(&str) -> String,
    ) -> Result<(), String> {
        let mut next = self.clone();
        let mut errors = Vec::new();
        for (k, v) in changes {
            if let Err(e) = next.set(k, v, env) {
                errors.push(format!("{}: {e}", name(k)));
            }
        }
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
        *self = next;
        Ok(())
    }

    /// Reads a settings file: a missing one gives the defaults, a bad value its fallback,
    /// a missing password a new one. One that cannot be read or is not a JSON object is
    /// set aside as `<file>.bad` and the defaults used, listening on localhost only.
    /// Writes the file back when it changed anything (first run, a hand-edited file), so
    /// the password stays.
    pub fn load(path: &Path, env: &Env) -> io::Result<Self> {
        let read = std::fs::read(path).and_then(|b| {
            match serde_json::from_slice::<Value>(&b).map_err(io::Error::other)? {
                v @ Value::Object(_) => Ok(v),
                _ => Err(io::Error::other("not a JSON object")),
            }
        });
        let mut s = Self::new()?;
        let raw = match read {
            Ok(v) => v,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Value::Null,
            Err(e) => {
                set_aside(path, &e);
                // Whatever the file said, a damaged one never opens dowser to the network.
                s.listen = "localhost".into();
                Value::Null
            }
        };
        if let Value::Object(saved) = &raw {
            for &k in KEYS {
                let Some(v) = saved.get(k) else { continue };
                let r = if k == "listen" {
                    listen_saved(v).map(|l| s.listen = l)
                } else {
                    // Checked against this machine's CPUs and IPs, as a change would be.
                    s.set(k, v, env)
                };
                if r.is_err() && k == "listen" {
                    s.listen = "localhost".into();
                }
            }
        }
        if serde_json::to_value(&s).ok() != Some(raw) {
            s.save(path)?;
        }
        Ok(s)
    }

    /// Writes the file owner-only (0600), through a temporary file and a rename.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            platform::fs::private_dir(dir)?;
        }
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        let _ = std::fs::remove_file(&tmp);
        let mut f = platform::fs::private_file(&tmp)?;
        io::Write::write_all(&mut f, &serde_json::to_vec(self).map_err(io::Error::other)?)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    }

    /// The daemon's configuration these settings give.
    pub fn launch(&self) -> Launch {
        let ip: Ipv4Addr = match self.listen.as_str() {
            "all" => Ipv4Addr::UNSPECIFIED,
            "localhost" => Ipv4Addr::LOCALHOST,
            ip => ip.parse().unwrap_or(Ipv4Addr::LOCALHOST),
        };
        let mut enable = Vec::new();
        if self.mcp {
            enable.push(Feature::Mcp);
            // Code injection for agents needs the ptrace features as well.
            if self.mcp_inject && self.debugger {
                enable.push(Feature::McpInject);
            }
        }
        let disable = if self.debugger {
            Vec::new()
        } else {
            Feature::DEBUGGER.to_vec()
        };
        Launch {
            listen: SocketAddr::from((ip, self.port)),
            password: self.require_password.then(|| self.password.clone()),
            uid: (!self.all_users).then_some(DECK_UID),
            workers: self.workers,
            hidden: self.hidden.clone(),
            disable,
            enable,
            repos: self.repos.clone(),
            repo_token: (!self.repos.is_empty() && !self.repo_token.is_empty())
                .then(|| self.repo_token.clone()),
        }
    }

    /// The hidden list in force: the built-in one when not changed.
    pub fn hidden_list(&self, env: &Env) -> Vec<String> {
        self.hidden
            .clone()
            .unwrap_or_else(|| env.default_hidden.clone())
    }

    /// What `dowserd settings` prints for the Decky panel: the file's keys and the
    /// password (the panel shows it on the Deck), never the upload token, only whether
    /// there is one; the hidden list in force, and what the panel offers.
    pub fn panel(&self, env: &Env) -> Map<String, Value> {
        let mut m = match serde_json::to_value(self) {
            Ok(Value::Object(m)) => m,
            _ => Map::new(),
        };
        m.remove("repo_token");
        m.insert(
            "repo_token_set".into(),
            (!self.repo_token.is_empty()).into(),
        );
        m.insert("hidden".into(), self.hidden_list(env).into());
        m.insert("hidden_custom".into(), self.hidden.is_some().into());
        m.insert("ips".into(), env.ips.clone().into());
        m.insert("cpus".into(), env.cpus.into());
        m
    }
}

/// Where the API answers once restarted with these settings: `host` None keeps the
/// address the client uses (listening on every interface).
pub fn reconnect_host(listen: &str) -> Option<String> {
    match listen {
        "all" => None,
        "localhost" => Some("127.0.0.1".into()),
        ip => Some(ip.into()),
    }
}

/// The settings of a running daemon: its file, the configuration it was started with,
/// and the restart a change asks for.
pub struct Store {
    path: PathBuf,
    running: Launch,
    /// Serialises changes: each reads the file, changes it and writes it back.
    lock: Mutex<()>,
    env: Option<Env>,
    restart: tokio::sync::Notify,
    #[cfg(test)]
    pending: std::sync::atomic::AtomicBool,
}

/// A change saved by `Store::change`.
pub struct Changed {
    pub settings: Settings,
    /// The daemon restarts to apply it.
    pub restart: bool,
    /// The restarted daemon wants another password than the running one.
    pub password_changed: bool,
}

impl Store {
    /// `running`: what the daemon was started with (`Settings::launch` of the file then).
    pub fn new(path: PathBuf, running: Launch) -> Self {
        Self {
            path,
            running,
            lock: Mutex::new(()),
            env: None,
            restart: tokio::sync::Notify::new(),
            #[cfg(test)]
            pending: Default::default(),
        }
    }

    /// With a fixed `Env` (tests), instead of this machine's.
    pub fn with_env(mut self, env: Env) -> Self {
        self.env = Some(env);
        self
    }

    pub fn env(&self) -> Env {
        self.env.clone().unwrap_or_else(Env::current)
    }

    pub fn load(&self) -> io::Result<Settings> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        Settings::load(&self.path, &self.env())
    }

    /// Reads the file, applies `f`, writes it back, and asks for a restart when the
    /// result needs another configuration than the running one. `Err(Ok(msg))`: `f`
    /// refused; `Err(Err(e))`: the file could not be read or written.
    pub fn change(
        &self,
        f: impl FnOnce(&mut Settings, &Env) -> Result<(), String>,
    ) -> Result<Changed, Result<String, io::Error>> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let env = self.env();
        let mut s = Settings::load(&self.path, &env).map_err(Err)?;
        let before = s.clone();
        f(&mut s, &env).map_err(Ok)?;
        if s != before {
            s.save(&self.path).map_err(Err)?;
        }
        let next = s.launch();
        let restart = next != self.running;
        let password_changed = next.password.is_some() && next.password != self.running.password;
        if restart {
            #[cfg(test)]
            self.pending
                .store(true, std::sync::atomic::Ordering::SeqCst);
            self.restart.notify_one();
        }
        Ok(Changed {
            settings: s,
            restart,
            password_changed,
        })
    }

    /// Resolves once a change asked for a restart.
    pub async fn restart_requested(&self) {
        self.restart.notified().await
    }

    /// Whether a change has asked for a restart.
    #[cfg(test)]
    pub fn restart_pending(&self) -> bool {
        self.pending.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn env() -> Env {
        Env {
            ips: vec!["192.168.1.5".into()],
            cpus: 8,
            default_hidden: vec!["steam".into(), "wine*-preloader".into()],
        }
    }

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dowser-settings-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("settings.json")
    }

    #[test]
    fn first_run_makes_a_private_file_with_a_password() {
        let path = temp("first");
        let s = Settings::load(&path, &env()).unwrap();
        assert_eq!(s.password.len(), 16);
        assert!(s.require_password);
        assert_eq!(s.repos, [DEFAULT_REPO]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(
            Settings::load(&path, &env()).unwrap(),
            s,
            "the password stays"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn load_checks_every_value() {
        let path = temp("load");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = json!({"port": 80, "listen": "9.9.9.9", "enabled": "false", "workers": 0,
            "all_users": true, "debugger": 1, "password": "x", "hidden": ["ok", "a,b"],
            "unknown": 1});
        std::fs::write(&path, file.to_string()).unwrap();
        let s = Settings::load(&path, &env()).unwrap();
        assert_eq!(s.port, DEFAULT_PORT);
        // A LAN IP that is not up yet (boot) is kept, never widened to "all".
        assert_eq!(s.listen, "9.9.9.9");
        assert!(!s.enabled);
        assert_eq!(s.workers, None);
        assert!(s.debugger);
        assert!(s.all_users);
        assert_eq!(s.hidden, None);
        assert_eq!(s.password.len(), 16);
        std::fs::write(&path, r#"{"listen": "not an address"}"#).unwrap();
        assert_eq!(Settings::load(&path, &env()).unwrap().listen, "localhost");
        std::fs::write(&path, "[1]").unwrap();
        assert_eq!(Settings::load(&path, &env()).unwrap().port, DEFAULT_PORT);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_damaged_file_is_set_aside() {
        let path = temp("damaged");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        for text in ["{\"port\": 9000, \"listen\": \"all\"", "[1, 2]"] {
            std::fs::write(&path, text).unwrap();
            let s = Settings::load(&path, &env()).unwrap();
            assert_eq!(s.listen, "localhost");
            assert_eq!(s.port, DEFAULT_PORT);
            let mut bad = path.as_os_str().to_owned();
            bad.push(".bad");
            assert_eq!(std::fs::read_to_string(&bad).unwrap(), text);
            // The new file holds the defaults, and loads as it is.
            assert_eq!(Settings::load(&path, &env()).unwrap().password, s.password);
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn an_old_plugin_file_loads_unchanged() {
        let path = temp("old");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = json!({"enabled": true, "port": 9000, "listen": "192.168.1.5",
            "password": "a-long-enough-pw", "require_password": false, "all_users": true,
            "workers": 2, "debugger": false, "mcp": true, "mcp_inject": true,
            "repos": ["a/b@main"], "repo_token": "ghp_x", "hidden": ["foo"]});
        std::fs::write(&path, file.to_string()).unwrap();
        let s = Settings::load(&path, &env()).unwrap();
        assert_eq!(serde_json::to_value(&s).unwrap(), file);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn changes_are_checked() {
        let mut s = Settings::new().unwrap();
        let e = env();
        let bad = [
            ("port", json!(80)),
            ("port", json!(70000)),
            ("port", json!("x")),
            ("listen", json!("1.2.3.4")),
            ("password", json!("short")),
            ("password", json!("has space in it!!")),
            ("workers", json!(0)),
            ("workers", json!(9)),
            ("enabled", json!("false")),
            ("require_password", json!(0)),
            ("mcp", json!(1)),
            ("repos", json!("a/b")),
            ("repos", json!(["owner"])),
            ("repos", json!(["a/b/c"])),
            ("repos", json!(["a/.b"])),
            ("repos", json!(["a/b@x..y"])),
            ("repos", json!(["a/b --data /"])),
            ("repos", json!([""])),
            ("repos", json!(vec!["a/b"; 9])),
            ("repo_token", json!("has space")),
            ("repo_token", json!(5)),
            ("hidden", json!("steam")),
            ("hidden", json!(["a,b"])),
            ("hidden", json!([""])),
            ("hidden", json!([1])),
            ("hidden", json!(["x".repeat(65)])),
            ("hidden", json!(vec!["x"; 257])),
            ("hidden", json!(["tab\there"])),
            ("nope", json!(1)),
        ];
        for (k, v) in bad {
            assert!(s.set(k, &v, &e).is_err(), "{k} = {v}");
        }
        assert_eq!(s, s.clone());
        s.set("listen", &json!("192.168.1.5"), &e).unwrap();
        s.set("workers", &json!(null), &e).unwrap();
        s.set(
            "repos",
            &json!([" someone/packs@main ", DEFAULT_REPO, "SOMEONE/packs@main"]),
            &e,
        )
        .unwrap();
        assert_eq!(s.repos, ["someone/packs@main", DEFAULT_REPO]);
        s.set("hidden", &json!(["Steam", " MyHelper ", "steam"]), &e)
            .unwrap();
        assert_eq!(
            s.hidden.as_deref(),
            Some(&["steam".into(), "myhelper".into()][..])
        );
        s.set("hidden", &json!(["steam", "wine*-preloader"]), &e)
            .unwrap();
        assert_eq!(s.hidden, None, "the default list again follows the default");
        s.set("hidden", &json!([]), &e).unwrap();
        assert_eq!(s.hidden, Some(vec![]));

        let before = s.clone();
        let err = s
            .patch(
                [
                    ("port", &json!(9000)),
                    ("workers", &json!(0)),
                    ("listen", &json!("x")),
                ],
                &e,
            )
            .unwrap_err();
        assert!(err.contains("workers:") && err.contains("listen:"), "{err}");
        let err = s
            .patch_as([("require_password", &json!(1))], &e, api_name)
            .unwrap_err();
        assert!(err.starts_with("requirePassword:"), "{err}");
        assert_eq!(s, before, "all or nothing");
    }

    #[test]
    fn launch_follows_the_plugin_rules() {
        let mut s = Settings::new().unwrap();
        let l = s.launch();
        assert_eq!(l.listen, "0.0.0.0:8787".parse().unwrap());
        assert_eq!(l.password.as_deref(), Some(s.password.as_str()));
        assert_eq!(l.uid, Some(1000));
        assert!(l.disable.is_empty() && l.enable.is_empty());
        assert_eq!(l.repos, [DEFAULT_REPO]);
        assert_eq!(l.repo_token, None);

        s.mcp_inject = true;
        assert!(s.launch().enable.is_empty(), "inject alone does nothing");
        s.mcp = true;
        assert_eq!(s.launch().enable, [Feature::Mcp, Feature::McpInject]);
        s.debugger = false;
        assert_eq!(s.launch().enable, [Feature::Mcp]);
        assert_eq!(s.launch().disable, Feature::DEBUGGER);

        s.listen = "localhost".into();
        s.require_password = false;
        s.all_users = true;
        s.repo_token = "ghp_x".into();
        let l = s.launch();
        assert_eq!(l.listen, "127.0.0.1:8787".parse().unwrap());
        assert_eq!(l.password, None);
        assert_eq!(l.uid, None);
        assert_eq!(l.repo_token.as_deref(), Some("ghp_x"));
        s.repos.clear();
        assert_eq!(s.launch().repo_token, None, "no repository, no token");

        // The password matters only while it is required.
        let mut a = Settings::new().unwrap();
        a.require_password = false;
        let mut b = a.clone();
        b.password = "another-password".into();
        assert_eq!(a.launch(), b.launch());
    }

    #[test]
    fn panel_view_never_has_the_token() {
        let mut s = Settings::new().unwrap();
        s.repo_token = "ghp_secret".into();
        let m = s.panel(&env());
        assert!(!m.contains_key("repo_token"));
        assert_eq!(m["repo_token_set"], true);
        assert_eq!(m["hidden"], json!(["steam", "wine*-preloader"]));
        assert_eq!(m["hidden_custom"], false);
        assert_eq!(m["cpus"], 8);
        assert!(!Value::Object(m).to_string().contains("ghp_secret"));
    }

    #[test]
    fn passwords_are_random_and_url_safe() {
        let a = new_password().unwrap();
        assert_eq!(a.len(), 16);
        assert!(
            a.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        );
        assert_ne!(a, new_password().unwrap());
    }

    #[test]
    fn store_asks_for_a_restart_only_when_the_launch_changes() {
        let path = temp("store");
        let s = Settings::load(&path, &env()).unwrap();
        let store = Store::new(path.clone(), s.launch()).with_env(env());
        let c = store
            .change(|s, e| s.set("enabled", &json!(true), e))
            .unwrap();
        assert!(!c.restart && !store.restart_pending());
        let c = store.change(|s, e| s.set("port", &json!(9000), e)).unwrap();
        assert!(c.restart && !c.password_changed && store.restart_pending());
        let c = store
            .change(|s, e| s.set("password", &json!("a-long-enough-pw"), e))
            .unwrap();
        assert!(c.password_changed);
        assert!(matches!(
            store.change(|s, e| s.set("port", &json!(1), e)),
            Err(Ok(_))
        ));
        assert_eq!(Settings::load(&path, &env()).unwrap().port, 9000);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
