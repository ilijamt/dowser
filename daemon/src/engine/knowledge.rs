//! The knowledge base of the attached game: its notes, the version they were written for,
//! and (`repo`) the shared repository's copy of its pack.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use serde::Serialize;

use super::saved::Kind;
use super::{Engine, Error, Result};
use crate::files;
#[cfg(feature = "repo")]
use crate::knowledge::File;
use crate::knowledge::{self, LISTS, NOTES, NOTES_MAX, PACK, Pack};
use crate::memory::Memory;
use crate::modules::Modules;

/// A game's notes and the version they were written for.
#[derive(Serialize, Debug, utoipa::ToSchema)]
pub struct Notes {
    /// The game's folder (its process name, made safe).
    pub game: String,
    pub text: String,
    /// The running game's version.
    pub fingerprint: Option<String>,
    /// The version the notes were written for.
    pub written: Option<String>,
    /// Written for another version: offsets and code addresses in them may be off.
    pub stale: bool,
    /// The platform tags that apply here; sections tagged otherwise are for others.
    pub platform: Vec<&'static str>,
    /// The platform the notes were written on, as `linux proton`.
    #[serde(rename = "writtenOn")]
    pub written_on: Option<String>,
    /// Seconds since 1970; 0 when there are no notes.
    pub updated: u64,
}

/// What the knowledge base holds for the attached game (MCP's attach answer).
#[derive(Serialize, Debug)]
pub struct Summary {
    pub notes: Notes,
    /// Saved list names by kind (address lists, pointer lists).
    pub lists: Vec<(Kind, Vec<String>)>,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A shareable file here: its size, and its bytes unless it is too large to share.
#[cfg(feature = "repo")]
pub(super) type LocalFile = (File, u64, Option<Vec<u8>>);

/// The attached game as the knowledge base needs it, taken under the lock.
pub(super) struct Game {
    /// `<data>/<game>`.
    pub root: PathBuf,
    pub folder: String,
    pub process: String,
    mem: Arc<dyn Memory>,
    mods: Arc<Modules>,
}

impl Game {
    pub fn fingerprint(&self) -> Option<String> {
        knowledge::fingerprint(&*self.mem, &self.mods, &self.process)
    }

    /// The platform tags that apply to this game here (`linux`, `proton`).
    pub fn platform(&self) -> Vec<&'static str> {
        knowledge::platform(&*self.mem, &self.mods, &self.process)
    }

    pub fn pack(&self) -> Option<Pack> {
        let bytes = std::fs::read(self.root.join(PACK)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    #[cfg(feature = "repo")]
    pub fn path(&self, f: &File) -> PathBuf {
        self.root.join(f.rel())
    }

    /// The pack's shareable files that exist here, with their size and contents; a file
    /// larger than `FILE_MAX` is not read (None), since it is never shared.
    #[cfg(feature = "repo")]
    pub fn local_files(&self) -> Result<Vec<LocalFile>> {
        let mut found = vec![File::Notes];
        for kind in LISTS {
            let list = files::list(&self.root.join(kind.folder()), kind.ext())
                .map_err(|e| Error::Failed(format!("listing saved lists: {e}")))?;
            found.extend(list.into_iter().map(|i| File::List(kind, i.name)));
        }
        let mut out = Vec::new();
        for f in found {
            let path = self.path(&f);
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            if meta.len() > crate::knowledge::FILE_MAX {
                out.push((f, meta.len(), None));
            } else if let Ok(b) = std::fs::read(&path) {
                out.push((f, b.len() as u64, Some(b)));
            }
        }
        Ok(out)
    }

    pub fn write_pack(&self, fingerprint: Option<String>, platform: Option<String>) -> Result<()> {
        let pack = Pack {
            game: self.process.clone(),
            fingerprint,
            updated: now(),
            platform,
        };
        let json = serde_json::to_vec_pretty(&pack).expect("a pack serializes");
        files::write_private(&self.root.join(PACK), |w: &mut dyn Write| {
            w.write_all(&json)
        })
        .map_err(|e| Error::Failed(format!("writing {PACK}: {e}")))
    }

    fn notes(&self) -> Notes {
        let text = std::fs::read_to_string(self.root.join(NOTES)).unwrap_or_default();
        let pack = self.pack().filter(|_| !text.is_empty());
        let fingerprint = self.fingerprint();
        let written = pack.as_ref().and_then(|p| p.fingerprint.clone());
        let written_on = pack.as_ref().and_then(|p| p.platform.clone());
        Notes {
            platform: self.platform(),
            written_on,
            game: self.folder.clone(),
            stale: matches!((&fingerprint, &written), (Some(a), Some(b)) if a != b),
            text,
            fingerprint,
            written,
            updated: pack.map_or(0, |p| p.updated),
        }
    }
}

impl Engine {
    /// The attached game's folder in the data folder, its memory and modules.
    pub(super) fn game(&self) -> Result<Game> {
        let mut st = self.lock();
        let (root, folder) = self.game_root(&st)?;
        let t = st.target_mut()?;
        Ok(Game {
            root,
            folder,
            process: t.name.clone(),
            mem: t.mem.clone(),
            mods: t.modules(std::iter::empty()).clone(),
        })
    }

    pub fn notes(&self) -> Result<Notes> {
        Ok(self.game()?.notes())
    }

    /// Replaces the notes (empty removes them), recording the game version they are for.
    pub fn set_notes(&self, text: &str) -> Result<Notes> {
        self.edit_notes(|_| text.to_string())
    }

    /// Replaces the notes with `edit` of them, as `set_notes` does; edits never interleave,
    /// so two appends both land.
    pub fn edit_notes(&self, edit: impl FnOnce(&str) -> String) -> Result<Notes> {
        static EDITS: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = EDITS.lock().unwrap_or_else(|e| e.into_inner());
        let g = self.game()?;
        let path = g.root.join(NOTES);
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        let text = edit(&old);
        if text.len() > NOTES_MAX {
            return Err(Error::BadRequest(format!(
                "notes are at most {} KB",
                NOTES_MAX >> 10
            )));
        }
        if text.trim().is_empty() {
            match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(Error::Failed(format!("removing the notes: {e}")));
                }
                _ => {}
            }
        } else {
            files::write_private(&path, |w: &mut dyn Write| w.write_all(text.as_bytes()))
                .map_err(|e| Error::Failed(format!("writing the notes: {e}")))?;
            g.write_pack(g.fingerprint(), Some(g.platform().join(" ")))?;
        }
        Ok(g.notes())
    }

    /// The notes and saved lists of the attached game.
    pub fn knowledge(&self) -> Result<Summary> {
        let g = self.game()?;
        let mut lists = Vec::new();
        for kind in LISTS {
            let names = files::list(&g.root.join(kind.folder()), kind.ext())
                .map_err(|e| Error::Failed(format!("listing saved lists: {e}")))?
                .into_iter()
                .map(|i| i.name)
                .collect();
            lists.push((kind, names));
        }
        Ok(Summary {
            notes: g.notes(),
            lists,
        })
    }
}

#[cfg(feature = "repo")]
pub use repo::*;

#[cfg(feature = "repo")]
mod repo {
    use super::*;
    use crate::knowledge::repo::{Remote, Tree};
    use crate::knowledge::{FILE_MAX, FILES_MAX, blob_sha};

    /// A file of the pack, here and in the repository.
    #[derive(Serialize, Debug, utoipa::ToSchema)]
    #[serde(rename_all = "camelCase")]
    pub struct RepoFile {
        pub path: String,
        /// Its size here, absent when only the repository has it.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub local: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub remote: Option<u64>,
        /// `same`, `differs`, `local` (only here) or `remote` (only there).
        pub state: &'static str,
    }

    #[derive(Serialize, Debug, utoipa::ToSchema)]
    #[serde(rename_all = "camelCase")]
    pub struct RepoStatus {
        pub repo: String,
        pub url: String,
        pub branch: String,
        pub can_upload: bool,
        pub game: String,
        /// The commit the listing is from.
        pub commit: String,
        pub files: Vec<RepoFile>,
        /// The version the repository's pack was written for.
        #[serde(skip_serializing_if = "Option::is_none")]
        pub written: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub fingerprint: Option<String>,
        /// The repository's pack is for another version of the game.
        pub stale: bool,
    }

    #[derive(Serialize, Debug, utoipa::ToSchema)]
    #[serde(rename_all = "camelCase")]
    pub struct RepoInfo {
        pub repo: String,
        pub url: String,
        pub branch: String,
        pub can_upload: bool,
    }

    #[derive(Serialize, Debug, utoipa::ToSchema)]
    pub struct RepoGame {
        pub game: String,
        pub files: usize,
    }

    #[derive(Serialize, Debug, utoipa::ToSchema)]
    pub struct Transfer {
        pub path: String,
        /// `downloaded`, `same`, `kept` (differs here; not overwritten), `failed`.
        pub result: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
    }

    #[derive(Serialize, Debug, utoipa::ToSchema)]
    pub struct Downloaded {
        pub items: Vec<Transfer>,
    }

    #[derive(Serialize, Debug, utoipa::ToSchema)]
    #[schema(as = UploadSkipped)]
    pub struct Skipped {
        pub path: String,
        pub reason: String,
    }

    #[derive(Serialize, Debug, utoipa::ToSchema)]
    pub struct Uploaded {
        /// The pull request.
        pub url: String,
        pub branch: String,
        pub files: Vec<String>,
        pub skipped: Vec<Skipped>,
    }

    fn failed(e: String) -> Error {
        Error::Failed(e)
    }

    /// The repository's files of `folder`, by their path in the pack.
    fn remote_files(tree: &Tree, folder: &str) -> Vec<(File, String, u64)> {
        let prefix = format!("games/{folder}/");
        tree.files
            .iter()
            .filter_map(|e| {
                let rel = e.path.strip_prefix(&prefix)?;
                Some((File::parse(rel)?, e.sha.clone(), e.size))
            })
            .collect()
    }

    impl Engine {
        /// Sets the shared repositories (`--repo`, in order); once, at start.
        pub fn set_repos(&self, remotes: Vec<Remote>) {
            let _ = self.repo.set(remotes);
        }

        /// The repository `name` (`owner/name`, case ignored), or the first one.
        fn remote(&self, name: Option<&str>) -> Result<&Remote> {
            let all = self.repo.get().map(Vec::as_slice).unwrap_or_default();
            match name.map(str::trim).filter(|n| !n.is_empty()) {
                None => all.first().ok_or_else(|| {
                    Error::BadRequest("no shared repository is set (--repo)".into())
                }),
                Some(n) => all
                    .iter()
                    .find(|r| {
                        r.repo
                            .eq_ignore_ascii_case(n.split('@').next().unwrap_or(n))
                    })
                    .ok_or_else(|| Error::NotFound(format!("no shared repository {n:?}"))),
            }
        }

        /// The shared repositories, in order: the first is the default.
        pub fn repos(&self) -> Vec<RepoInfo> {
            self.repo
                .get()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .map(|r| RepoInfo {
                    repo: r.repo.clone(),
                    url: r.url(),
                    branch: r.branch.clone(),
                    can_upload: r.can_upload(),
                })
                .collect()
        }

        /// Every game the repository has a pack for.
        pub fn repo_games(&self, repo: Option<&str>) -> Result<Vec<RepoGame>> {
            let tree = self.remote(repo)?.tree().map_err(failed)?;
            let mut games: Vec<RepoGame> = Vec::new();
            for e in &tree.files {
                let Some((game, rel)) = e
                    .path
                    .strip_prefix("games/")
                    .and_then(|p| p.split_once('/'))
                else {
                    continue;
                };
                if File::parse(rel).is_none() {
                    continue;
                }
                match games.last_mut() {
                    Some(g) if g.game == game => g.files += 1,
                    _ => games.push(RepoGame {
                        game: game.into(),
                        files: 1,
                    }),
                }
            }
            Ok(games)
        }

        /// The attached game's pack here and in the repository.
        pub fn repo_status(&self, repo: Option<&str>) -> Result<RepoStatus> {
            let r = self.remote(repo)?;
            let g = self.game()?;
            let tree = r.tree().map_err(failed)?;
            let remote = remote_files(&tree, &g.folder);
            let local = g.local_files()?;
            let mut files: Vec<RepoFile> = local
                .iter()
                .map(|(f, size, b)| {
                    let there = remote.iter().find(|(rf, ..)| rf == f);
                    RepoFile {
                        path: f.rel(),
                        local: Some(*size),
                        remote: there.map(|t| t.2),
                        state: match (there, b) {
                            (None, _) => "local",
                            (Some((_, sha, _)), Some(b)) if *sha == blob_sha(b) => "same",
                            _ => "differs",
                        },
                    }
                })
                .collect();
            for (f, _, size) in &remote {
                if !local.iter().any(|(lf, ..)| lf == f) {
                    files.push(RepoFile {
                        path: f.rel(),
                        local: None,
                        remote: Some(*size),
                        state: "remote",
                    });
                }
            }
            files.sort_by(|a, b| a.path.cmp(&b.path));
            let written = tree
                .files
                .iter()
                .any(|e| e.path == format!("games/{}/{PACK}", g.folder))
                .then(|| r.fetch(&tree.commit, &format!("games/{}/{PACK}", g.folder)))
                .and_then(|b| b.ok())
                .and_then(|b| serde_json::from_slice::<Pack>(&b).ok())
                .and_then(|p| p.fingerprint);
            let fingerprint = g.fingerprint();
            Ok(RepoStatus {
                repo: r.repo.clone(),
                url: r.url(),
                branch: r.branch.clone(),
                can_upload: r.can_upload(),
                game: g.folder,
                commit: tree.commit,
                files,
                stale: matches!((&fingerprint, &written), (Some(a), Some(b)) if a != b),
                written,
                fingerprint,
            })
        }

        /// Downloads the repository's files of the attached game (`paths`, or all), each
        /// checked as a load would before it is written. A file that differs here is kept
        /// unless `overwrite`.
        pub fn repo_download(
            &self,
            repo: Option<&str>,
            paths: Option<&[String]>,
            overwrite: bool,
        ) -> Result<Downloaded> {
            let r = self.remote(repo)?;
            let g = self.game()?;
            let tree = r.tree().map_err(failed)?;
            let remote = remote_files(&tree, &g.folder);
            if let Some(p) = paths
                && let Some(miss) = p
                    .iter()
                    .find(|p| !remote.iter().any(|(f, ..)| f.rel() == **p))
            {
                return Err(Error::NotFound(format!(
                    "the repository has no {miss:?} for this game"
                )));
            }
            let mut items = Vec::new();
            let mut notes = false;
            for (f, sha, _) in remote
                .iter()
                .filter(|(f, ..)| paths.is_none_or(|p| p.contains(&f.rel())))
                .take(FILES_MAX)
            {
                let path = g.path(f);
                let here = std::fs::read(&path).ok();
                let item = |result, error| Transfer {
                    path: f.rel(),
                    result,
                    error,
                };
                if here.as_deref().is_some_and(|b| blob_sha(b) == *sha) {
                    items.push(item("same", None));
                    continue;
                }
                if here.is_some() && !overwrite {
                    items.push(item("kept", None));
                    continue;
                }
                let got = r
                    .fetch(&tree.commit, &format!("games/{}/{}", g.folder, f.rel()))
                    .map_err(failed)
                    .and_then(|b| check(f, &b).map(|()| b))
                    .and_then(|b| {
                        files::write_private(&path, |w: &mut dyn Write| w.write_all(&b))
                            .map_err(|e| Error::Failed(format!("writing {}: {e}", f.rel())))
                    });
                match got {
                    Ok(()) => {
                        notes |= *f == File::Notes;
                        items.push(item("downloaded", None));
                    }
                    Err(e) => items.push(item("failed", Some(e.message()))),
                }
            }
            if notes {
                // The notes are for the version the repository's pack names.
                let written = r
                    .fetch(&tree.commit, &format!("games/{}/{PACK}", g.folder))
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Pack>(&b).ok());
                let (written, on) = written.map_or((None, None), |p| (p.fingerprint, p.platform));
                g.write_pack(written, on)?;
            }
            Ok(Downloaded { items })
        }

        /// Uploads the attached game's files (`paths`, or every one that differs from the
        /// repository's) as a pull request.
        pub fn repo_upload(
            &self,
            repo: Option<&str>,
            paths: Option<&[String]>,
            message: Option<&str>,
        ) -> Result<Uploaded> {
            let r = self.remote(repo)?;
            if !r.can_upload() {
                return Err(Error::BadRequest(
                    "uploading needs a repository token (set it in dowser's settings)".into(),
                ));
            }
            let g = self.game()?;
            let tree = r.tree().map_err(failed)?;
            let remote = remote_files(&tree, &g.folder);
            let local = g.local_files()?;
            if let Some(p) = paths
                && let Some(miss) = p
                    .iter()
                    .find(|p| !local.iter().any(|(f, ..)| f.rel() == **p))
            {
                return Err(Error::NotFound(format!("no {miss:?} here for this game")));
            }
            let mut skipped = Vec::new();
            let mut send = Vec::new();
            for (f, _, b) in &local {
                let rel = f.rel();
                if paths.is_some_and(|p| !p.contains(&rel)) {
                    continue;
                }
                let skip = |reason: String| Skipped {
                    path: rel.clone(),
                    reason,
                };
                let Some(b) = b else {
                    skipped.push(skip(format!("larger than {} KB", FILE_MAX >> 10)));
                    continue;
                };
                if remote
                    .iter()
                    .any(|(rf, sha, _)| rf == f && *sha == blob_sha(b))
                {
                    continue;
                }
                let Ok(text) = String::from_utf8(b.clone()) else {
                    skipped.push(skip("not text".into()));
                    continue;
                };
                if let Err(e) = check(f, b) {
                    skipped.push(skip(e.message()));
                    continue;
                }
                send.push((rel, text));
            }
            if send.is_empty() {
                return Err(Error::BadRequest(if skipped.is_empty() {
                    "nothing to upload: the repository has the same files".into()
                } else {
                    format!("nothing to upload: {}", skipped[0].reason)
                }));
            }
            send.truncate(FILES_MAX);
            let fingerprint = g.fingerprint();
            let names: Vec<String> = send.iter().map(|(p, _)| p.clone()).collect();
            let mut out: Vec<(String, String)> = send
                .into_iter()
                .map(|(p, t)| (format!("games/{}/{p}", g.folder), t))
                .collect();
            // `pack.json` says which version the notes are for, so it goes with them only,
            // as written here: not the running game's version.
            if names.iter().any(|n| n == NOTES) {
                let pack = g.pack().unwrap_or_else(|| Pack {
                    game: g.process.clone(),
                    ..Pack::default()
                });
                out.push((
                    format!("games/{}/{PACK}", g.folder),
                    serde_json::to_string_pretty(&pack).expect("a pack serializes") + "\n",
                ));
            }
            let title = message
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map_or_else(
                    || format!("{}: notes and saved lists", g.folder),
                    |m| m.chars().take(200).collect(),
                );
            let body = format!(
                "Game: {}\nVersion: {}\n\nFiles:\n{}\n\nUploaded from dowser.",
                g.process,
                fingerprint.as_deref().unwrap_or("unknown"),
                names
                    .iter()
                    .map(|n| format!("- {n}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            let up = r.upload(&g.folder, &out, &title, &body).map_err(failed)?;
            Ok(Uploaded {
                url: up.url,
                branch: up.branch,
                files: names,
                skipped,
            })
        }
    }

    /// A downloaded or uploaded file checked as loading it would.
    fn check(f: &File, bytes: &[u8]) -> Result<()> {
        match f {
            File::Notes => {
                let ok = bytes.len() <= NOTES_MAX && std::str::from_utf8(bytes).is_ok();
                ok.then_some(()).ok_or_else(|| {
                    Error::BadRequest(format!(
                        "notes must be text of at most {} KB",
                        NOTES_MAX >> 10
                    ))
                })
            }
            File::List(kind, name) => kind.check(&mut &bytes[..], name),
        }
    }
}
