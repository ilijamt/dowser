//! Saved lists in the data folder, per game: where they live, listing, deleting, and
//! download / upload of the files themselves (a backup, another Deck). An upload is
//! checked like a load before it is written.

use std::path::PathBuf;

use super::{Engine, Error, Result, State};
use crate::files::{self, FileInfo};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Watch,
    Pointers,
    Scans,
}

impl Kind {
    fn ext(self) -> &'static str {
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
}

/// An I/O error on saved list `name`: a missing file is NotFound.
pub(super) fn file_error(name: &str, doing: &str, e: std::io::Error) -> Error {
    match e.kind() {
        std::io::ErrorKind::NotFound => Error::NotFound(format!("no saved list {name:?}")),
        _ => Error::BadRequest(format!("{doing} {name:?}: {e}")),
    }
}

pub(super) fn open_saved(path: &std::path::Path, name: &str) -> Result<std::fs::File> {
    std::fs::File::open(path).map_err(|e| file_error(name, "opening", e))
}

impl Engine {
    /// `<data>/<game>/<kind>` for the attached game.
    fn game_dir(&self, st: &State, kind: Kind) -> Result<PathBuf> {
        let data = self.data.get().ok_or_else(|| {
            Error::BadRequest("saving needs a data folder (--data) and the files feature".into())
        })?;
        let t = st.target()?;
        Ok(data.join(files::game_folder(&t.name)).join(kind.folder()))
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
            .map_err(|e| Error::BadRequest(format!("listing saved lists: {e}")))
    }

    pub fn delete_saved_file(&self, kind: Kind, name: &str) -> Result<()> {
        let (path, name) = self.saved_path(&self.lock(), kind, name)?;
        std::fs::remove_file(&path).map_err(|e| file_error(name, "deleting", e))
    }

    /// A saved file's bytes and the attached game's name.
    pub fn read_saved(&self, kind: Kind, name: &str) -> Result<(Vec<u8>, String)> {
        let st = self.lock();
        let (path, name) = self.saved_path(&st, kind, name)?;
        let game = st.target()?.name.clone();
        drop(st);
        let bytes = std::fs::read(&path).map_err(|e| file_error(name, "opening", e))?;
        Ok((bytes, game))
    }

    /// Stores `bytes` as saved list `name` of the attached game, replacing one of that
    /// name, once it reads as a valid list of its kind.
    pub fn upload_saved(&self, kind: Kind, name: &str, bytes: &[u8]) -> Result<()> {
        let name = files::check_name(name).map_err(Error::BadRequest)?;
        match kind {
            Kind::Watch => super::watch_files::check_list(bytes, name)?,
            Kind::Pointers => super::pointer_files::check_list(bytes, name)?,
            Kind::Scans => super::scan_files::check_file(&mut &bytes[..], name)?,
        }
        let (path, name) = self.saved_path(&self.lock(), kind, name)?;
        files::write_private(&path, |w| w.write_all(bytes))
            .map_err(|e| Error::BadRequest(format!("saving {name:?}: {e}")))
    }
}
