//! The shared repository: a GitHub repository with one folder per game
//! (`games/<game>/`), read through GitHub's API and raw file host and written as a pull
//! request, which the repository's maintainers review before anything is shared.
//!
//! Uploading needs a token: `repo_token` in the settings file (`--settings`), else
//! `DOWSER_REPO_TOKEN`. Without push access to the repository, the branch goes to the
//! token owner's fork.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use ureq::Agent;
use ureq::tls::{TlsConfig, TlsProvider};

use super::FILE_MAX;

const API: &str = "https://api.github.com";
const RAW: &str = "https://raw.githubusercontent.com";
/// A listing of the repository's tree: every path of every game.
const TREE_MAX: u64 = 32 << 20;
const JSON_MAX: u64 = 1 << 20;

pub struct Remote {
    api: String,
    raw: String,
    /// `owner/name`.
    pub repo: String,
    pub branch: String,
    token: Option<String>,
    agent: Agent,
}

/// A file in the repository, by its path from the repository's root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    /// Git's blob id.
    pub sha: String,
    pub size: u64,
}

/// The branch's files at one commit.
pub struct Tree {
    pub commit: String,
    pub files: Vec<Entry>,
}

pub struct Uploaded {
    /// The pull request's page.
    pub url: String,
    /// The branch it comes from (`owner:branch` from a fork).
    pub branch: String,
}

type Res<T> = Result<T, String>;

/// Percent-encodes each segment of a path for a URL.
fn encode_path(p: &str) -> String {
    let mut out = String::with_capacity(p.len());
    for b in p.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A branch name from a game folder: letters, digits and `-` (git refuses spaces, `..`,
/// a trailing `.` and more).
fn slug(s: &str) -> String {
    let s: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let s = s.trim_matches('-');
    if s.is_empty() {
        "game".into()
    } else {
        s.into()
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Remote {
    /// `owner/name` or `owner/name@branch` (default `main`).
    pub fn parse(spec: &str, token: Option<String>) -> Res<Self> {
        let (repo, branch) = spec.trim().split_once('@').unwrap_or((spec.trim(), "main"));
        let part = |s: &str| {
            !s.is_empty()
                && !s.starts_with('.')
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        };
        let ok = repo
            .split_once('/')
            .is_some_and(|(o, n)| part(o) && part(n))
            && !branch.is_empty()
            && branch
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c))
            && !branch.contains("..");
        if !ok {
            return Err(format!(
                "--repo {spec:?}: expected owner/name or owner/name@branch"
            ));
        }
        // ring rather than aws-lc-rs: it builds for musl without cmake. It lacks only the
        // post-quantum key exchange, which reading and writing public packs can go without.
        #[allow(deprecated)]
        let tls = TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .build();
        let agent = Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .http_status_as_error(false)
            .user_agent("dowser")
            .tls_config(tls)
            .build()
            .into();
        Ok(Self {
            api: API.into(),
            raw: RAW.into(),
            repo: repo.into(),
            branch: branch.into(),
            token: token.filter(|t| !t.trim().is_empty()),
            agent,
        })
    }

    /// Another API and raw host (tests' fake GitHub).
    pub fn with_hosts(mut self, api: &str, raw: &str) -> Self {
        self.api = api.into();
        self.raw = raw.into();
        self
    }

    pub fn can_upload(&self) -> bool {
        self.token.is_some()
    }

    /// The repository's page.
    pub fn url(&self) -> String {
        format!("https://github.com/{}", self.repo)
    }

    fn request(&self, method: &str, url: &str, body: Option<&Value>) -> Res<(u16, Vec<u8>)> {
        let fail = |e: ureq::Error| format!("the repository could not be reached: {e}");
        let auth = self.token.as_ref().map(|t| format!("Bearer {t}"));
        macro_rules! headers {
            ($r:expr) => {{
                let mut r = $r
                    .header("Accept", "application/vnd.github+json")
                    .header("X-GitHub-Api-Version", "2022-11-28");
                if let Some(a) = &auth {
                    r = r.header("Authorization", a);
                }
                r
            }};
        }
        let mut resp = match (method, body) {
            ("GET", _) => headers!(self.agent.get(url)).call(),
            (m, b) => {
                let r = match m {
                    "PATCH" => self.agent.patch(url),
                    "PUT" => self.agent.put(url),
                    _ => self.agent.post(url),
                };
                headers!(r)
                    .header("Content-Type", "application/json")
                    .send(b.unwrap_or(&Value::Null).to_string())
            }
        }
        .map_err(fail)?;
        let status = resp.status().as_u16();
        let limit = if url.contains("/git/trees/") {
            TREE_MAX
        } else {
            JSON_MAX.max(FILE_MAX)
        };
        let bytes = resp
            .body_mut()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(fail)?;
        Ok((status, bytes))
    }

    /// A GitHub API call; an answer other than 2xx is an error with GitHub's message.
    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Res<Value> {
        let url = format!("{}{path}", self.api);
        let (status, bytes) = self.request(method, &url, body)?;
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if !(200..300).contains(&status) {
            let msg = v["message"].as_str().unwrap_or("no message");
            return Err(match status {
                401 => "the repository token was refused (check it in dowser's settings)".into(),
                403 | 429 if msg.contains("rate limit") => {
                    "GitHub's rate limit was reached; try again later or set a token".into()
                }
                404 => format!("{}: not found on GitHub ({msg})", self.repo),
                _ => format!("GitHub answered {status}: {msg}"),
            });
        }
        Ok(v)
    }

    /// The branch's head commit and its tree.
    fn head(&self, repo: &str) -> Res<(String, String)> {
        let v = self.call(
            "GET",
            &format!("/repos/{repo}/branches/{}", self.branch),
            None,
        )?;
        let commit = v["commit"]["sha"].as_str();
        let tree = v["commit"]["commit"]["tree"]["sha"].as_str();
        match (commit, tree) {
            (Some(c), Some(t)) => Ok((c.into(), t.into())),
            _ => Err("GitHub's answer has no branch head".into()),
        }
    }

    /// Every file of the branch.
    pub fn tree(&self) -> Res<Tree> {
        let (commit, tree) = self.head(&self.repo)?;
        let v = self.call(
            "GET",
            &format!("/repos/{}/git/trees/{tree}?recursive=1", self.repo),
            None,
        )?;
        if v["truncated"].as_bool() == Some(true) {
            return Err("the repository is too large to list".into());
        }
        let files = v["tree"]
            .as_array()
            .map(|a| a.as_slice())
            .unwrap_or_default()
            .iter()
            .filter(|e| e["type"] == "blob")
            .filter_map(|e| {
                Some(Entry {
                    path: e["path"].as_str()?.into(),
                    sha: e["sha"].as_str()?.into(),
                    size: e["size"].as_u64().unwrap_or(0),
                })
            })
            .collect();
        Ok(Tree { commit, files })
    }

    /// A file's contents at `commit`, at most `FILE_MAX` bytes.
    pub fn fetch(&self, commit: &str, path: &str) -> Res<Vec<u8>> {
        let url = format!("{}/{}/{commit}/{}", self.raw, self.repo, encode_path(path));
        let (status, bytes) = self.request("GET", &url, None)?;
        if status != 200 {
            return Err(format!("downloading {path}: GitHub answered {status}"));
        }
        if bytes.len() as u64 > FILE_MAX {
            return Err(format!("{path} is larger than {} KB", FILE_MAX >> 10));
        }
        Ok(bytes)
    }

    /// Commits `files` (paths from the repository's root, text) on a new branch and opens
    /// a pull request into the branch.
    pub fn upload(
        &self,
        game: &str,
        files: &[(String, String)],
        title: &str,
        body: &str,
    ) -> Res<Uploaded> {
        if self.token.is_none() {
            return Err("uploading needs a repository token (set it in dowser's settings)".into());
        }
        let info = self.call("GET", &format!("/repos/{}", self.repo), None)?;
        let push = info["permissions"]["push"].as_bool() == Some(true);
        let target = if push {
            self.repo.clone()
        } else {
            self.fork()?
        };
        let (base, base_tree) = self.head(&target)?;
        let entries: Vec<Value> = files
            .iter()
            .map(|(path, text)| json!({"path": path, "mode": "100644", "type": "blob", "content": text}))
            .collect();
        let tree = self.call(
            "POST",
            &format!("/repos/{target}/git/trees"),
            Some(&json!({"base_tree": base_tree, "tree": entries})),
        )?;
        let tree = tree["sha"].as_str().ok_or("GitHub's answer has no tree")?;
        let commit = self.call(
            "POST",
            &format!("/repos/{target}/git/commits"),
            Some(&json!({"message": title, "tree": tree, "parents": [base]})),
        )?;
        let commit = commit["sha"]
            .as_str()
            .ok_or("GitHub's answer has no commit")?;
        let branch = format!("dowser/{}-{}", slug(game), now());
        self.call(
            "POST",
            &format!("/repos/{target}/git/refs"),
            Some(&json!({"ref": format!("refs/heads/{branch}"), "sha": commit})),
        )?;
        let head = if push {
            branch
        } else {
            format!("{}:{branch}", target.split('/').next().unwrap_or_default())
        };
        let pr = self.call(
            "POST",
            &format!("/repos/{}/pulls", self.repo),
            Some(&json!({"title": title, "head": head, "base": self.branch, "body": body})),
        )?;
        Ok(Uploaded {
            url: pr["html_url"].as_str().unwrap_or_default().into(),
            branch: head,
        })
    }

    /// The token owner's fork of the repository, made when there is none and brought up
    /// to date with it.
    fn fork(&self) -> Res<String> {
        let v = self.call(
            "POST",
            &format!("/repos/{}/forks", self.repo),
            Some(&json!({})),
        )?;
        let fork = v["full_name"]
            .as_str()
            .ok_or("GitHub's answer has no fork")?
            .to_string();
        // A new fork is created in the background: wait until its branch is there.
        for i in 0..20 {
            match self.head(&fork) {
                Ok(_) => break,
                Err(e) if i == 19 => return Err(format!("the fork {fork} is not ready: {e}")),
                Err(_) => std::thread::sleep(Duration::from_millis(500)),
            }
        }
        // An older fork may lag; a failed sync still leaves a branch to open the request from.
        let _ = self.call(
            "POST",
            &format!("/repos/{fork}/merge-upstream"),
            Some(&json!({"branch": self.branch})),
        );
        Ok(fork)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs() {
        let r = Remote::parse("someone/dowser-packs", None).unwrap();
        assert_eq!(
            (r.repo.as_str(), r.branch.as_str()),
            ("someone/dowser-packs", "main")
        );
        assert!(!r.can_upload());
        let r = Remote::parse("a/b@packs/v1", Some("t".into())).unwrap();
        assert_eq!(r.branch, "packs/v1");
        assert!(r.can_upload());
        for bad in [
            "", "a", "a/", "/b", "a/b/c", "a/../b", "a/b@", "a/b@x..y", "a b/c",
        ] {
            assert!(Remote::parse(bad, None).is_err(), "{bad}");
        }
        assert!(!Remote::parse("a/b", Some(" ".into())).unwrap().can_upload());
    }

    #[test]
    fn paths_and_branches() {
        assert_eq!(
            encode_path("games/My Game/watch/a+b.json"),
            "games/My%20Game/watch/a%2Bb.json"
        );
        assert_eq!(slug("My Game.exe"), "My-Game-exe");
        assert_eq!(slug(".."), "game");
    }
}
