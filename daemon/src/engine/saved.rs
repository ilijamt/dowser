//! Saved files as files: download them, or upload one made elsewhere (a backup, another
//! Deck). An upload is checked like a load before it is written.

use super::{Engine, Error, Result};
use crate::files;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Watch,
    Pointers,
}

impl Kind {
    fn ext(self) -> &'static str {
        match self {
            Kind::Watch => ".json",
            Kind::Pointers => ".txt",
        }
    }

    fn folder(self) -> &'static str {
        match self {
            Kind::Watch => "watch",
            Kind::Pointers => "pointers",
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Kind::Watch => "application/json",
            Kind::Pointers => "text/plain; charset=utf-8",
        }
    }

    /// The file name a download suggests: `<game> <name>.<ext>`.
    pub fn file_name(self, game: &str, name: &str) -> String {
        format!("{} {name}{}", files::game_folder(game), self.ext())
    }
}

impl Engine {
    /// A saved file's bytes and the attached game's name.
    pub fn read_saved(&self, kind: Kind, name: &str) -> Result<(Vec<u8>, String)> {
        let name = files::check_name(name).map_err(Error::BadRequest)?;
        let st = self.lock();
        let path = self
            .game_dir(&st, kind.folder())?
            .join(format!("{name}{}", kind.ext()));
        let game = st
            .target
            .as_ref()
            .map(|t| t.name.clone())
            .unwrap_or_default();
        drop(st);
        let bytes = std::fs::read(&path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::NotFound(format!("no saved list {name:?}")),
            _ => Error::BadRequest(format!("opening {name:?}: {e}")),
        })?;
        Ok((bytes, game))
    }

    /// Stores `bytes` as saved list `name` of the attached game, replacing one of that
    /// name, once it reads as a valid list of its kind.
    pub fn upload_saved(&self, kind: Kind, name: &str, bytes: &[u8]) -> Result<()> {
        let name = files::check_name(name).map_err(Error::BadRequest)?;
        match kind {
            Kind::Watch => super::watch_files::check_list(bytes, name)?,
            Kind::Pointers => super::pointer_tabs::check_list(bytes, name)?,
        }
        let path = self
            .game_dir(&self.lock(), kind.folder())?
            .join(format!("{name}{}", kind.ext()));
        files::write_private(&path, |w| w.write_all(bytes))
            .map_err(|e| Error::BadRequest(format!("saving {name:?}: {e}")))
    }
}
