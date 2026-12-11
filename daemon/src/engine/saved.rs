//! Saved lists in the data folder, per game: where they live, listing, deleting, and
//! download / upload of the files themselves (a backup, another Deck). An upload is
//! checked like a load before it is written.

use std::io::{self, Read};
use std::path::{Path, PathBuf};

use super::{Engine, Error, Result, State};
use crate::files::{self, FileInfo};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Watch,
    Pointers,
    Scans,
}

impl Kind {
    /// Its files' extension, with the dot.
    pub fn ext(self) -> &'static str {
        match self {
            Kind::Watch => ".json",
            Kind::Pointers => ".txt",
            Kind::Scans => ".scan",
        }
    }

    /// Its folder in the data folder, and its name in routes.
    pub fn folder(self) -> &'static str {
        match self {
            Kind::Watch => "watch",
            Kind::Pointers => "pointers",
            Kind::Scans => "scans",
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Kind::Watch => "application/json",
            Kind::Pointers => "text/plain; charset=utf-8",
            Kind::Scans => "application/octet-stream",
        }
    }

    /// The file name a download suggests: `<game> <name>.<ext>`.
    pub fn file_name(self, game: &str, name: &str) -> String {
        format!("{} {name}{}", files::game_folder(game), self.ext())
    }

    /// Largest upload: a full pointer list (1 M paths of about 50 bytes) for the lists;
    /// for results more than the Deck's memory, so any file it saved fits.
    pub fn upload_limit(self) -> u64 {
        match self {
            Kind::Watch | Kind::Pointers => 96 << 20,
            Kind::Scans => 16 << 30,
        }
    }

    /// Checks an uploaded file as a load of this kind would, without the process.
    pub(super) fn check(self, r: &mut dyn Read, name: &str) -> Result<()> {
        if self == Kind::Scans {
            return super::scan_files::check_file(r, name);
        }
        let mut bytes = Vec::new();
        r.read_to_end(&mut bytes)
            .map_err(|e| Error::BadRequest(format!("reading {name:?}: {e}")))?;
        match self {
            Kind::Watch => super::watch_files::check_list(&bytes, name),
            _ => super::pointer_files::check_list(&bytes, name),
        }
    }
}

/// An I/O error on saved list `name`: a missing file is NotFound.
pub(super) fn file_error(name: &str, doing: &str, e: std::io::Error) -> Error {
    match e.kind() {
        std::io::ErrorKind::NotFound => Error::NotFound(format!("no saved list {name:?}")),
        _ => Error::Failed(format!("{doing} {name:?}: {e}")),
    }
}

pub(super) fn open_saved(path: &std::path::Path, name: &str) -> Result<std::fs::File> {
    std::fs::File::open(path).map_err(|e| file_error(name, "opening", e))
}

impl Engine {
    /// `<data>/<game>` for the attached game, and the game's folder name.
    pub(super) fn game_root(&self, st: &State) -> Result<(PathBuf, String)> {
        let data = self.data.as_ref().ok_or_else(|| {
            Error::BadRequest(
                "saved lists and notes need a data folder (--data) and the files feature".into(),
            )
        })?;
        let folder = files::game_folder(&st.target()?.name);
        Ok((data.join(&folder), folder))
    }

    /// `<data>/<game>/<kind>` for the attached game.
    fn game_dir(&self, st: &State, kind: Kind) -> Result<PathBuf> {
        Ok(self.game_root(st)?.0.join(kind.folder()))
    }

    /// The file of saved list `name` (checked, and returned trimmed) of the attached game.
    pub(super) fn saved_path<'n>(
        &self,
        st: &State,
        kind: Kind,
        name: &'n str,
    ) -> Result<(PathBuf, &'n str)> {
        let name = files::check_name(name).map_err(Error::BadRequest)?;
        let path = self
            .game_dir(st, kind)?
            .join(format!("{name}{}", kind.ext()));
        Ok((path, name))
    }

    /// Saved lists of the attached game.
    pub fn list_saved(&self, kind: Kind) -> Result<Vec<FileInfo>> {
        let dir = self.game_dir(&self.lock(), kind)?;
        files::list(&dir, kind.ext())
            .map_err(|e| Error::Failed(format!("listing saved lists: {e}")))
    }

    pub fn delete_saved_file(&self, kind: Kind, name: &str) -> Result<()> {
        let (path, name) = self.saved_path(&self.lock(), kind, name)?;
        std::fs::remove_file(&path).map_err(|e| file_error(name, "deleting", e))
    }

    /// Where saved file `name` of the attached game is, with the game's name; the file
    /// must exist.
    pub fn saved_file(&self, kind: Kind, name: &str) -> Result<(PathBuf, String)> {
        let st = self.lock();
        let (path, name) = self.saved_path(&st, kind, name)?;
        let game = st.target()?.name.clone();
        drop(st);
        std::fs::metadata(&path).map_err(|e| file_error(name, "opening", e))?;
        Ok((path, game))
    }

    /// Saved results `name` of the attached game: their header, without loading them.
    pub fn view_scan(&self, name: &str) -> Result<crate::scan::file::Header> {
        let (path, name) = {
            let st = self.lock();
            let (path, name) = self.saved_path(&st, Kind::Scans, name)?;
            (path, name.to_string())
        };
        let f = open_saved(&path, &name)?;
        crate::scan::file::read_header(&mut std::io::BufReader::new(f))
            .map_err(|e| Error::BadRequest(format!("{name:?} is not a results file: {e}")))
    }

    /// Stores saved file `name` from `chunks` (an upload, received as it arrives),
    /// replacing one of that name, once the whole file reads as its kind.
    pub fn upload_saved(
        &self,
        kind: Kind,
        name: &str,
        chunks: impl IntoIterator<Item = io::Result<impl AsRef<[u8]>>>,
    ) -> Result<()> {
        let (path, name) = {
            let st = self.lock();
            let (p, n) = self.saved_path(&st, kind, name)?;
            (p, n.to_string())
        };
        let limit = kind.upload_limit();
        let mut msg = None;
        let res = files::write_checked(
            &path,
            |w| {
                let mut total = 0u64;
                for c in chunks {
                    let c = c?;
                    let c = c.as_ref();
                    total += c.len() as u64;
                    if total > limit {
                        return Err(io::Error::other(format!(
                            "uploads are at most {} MB",
                            limit >> 20
                        )));
                    }
                    w.write_all(c)?;
                }
                Ok(())
            },
            |tmp: &Path| {
                let f = std::fs::File::open(tmp)?;
                kind.check(&mut io::BufReader::with_capacity(1 << 20, f), &name)
                    .map_err(|e| {
                        let m = e.message();
                        msg = Some(m.clone());
                        io::Error::new(io::ErrorKind::InvalidData, m)
                    })
            },
        );
        res.map_err(|e| {
            Error::BadRequest(
                msg.take()
                    .unwrap_or_else(|| format!("saving {name:?}: {e}")),
            )
        })
    }
}
