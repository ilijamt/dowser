//! Saved watch lists: the entries' locations, types and labels, per game.

use serde::{Deserialize, Serialize};

use super::{Engine, Error, Result, Watch};
use crate::files::{self, FileInfo};
use crate::location::Location;
use crate::value::{MAX_PATTERN, ValueType, format_bytes, parse_bytes};

const EXT: &str = ".json";
/// Most entries a saved list may hold.
const MAX_ENTRIES: usize = 10_000;

#[derive(Serialize, Deserialize)]
struct Saved {
    base: String,
    #[serde(default)]
    offsets: Vec<String>,
    #[serde(rename = "type")]
    ty: ValueType,
    length: usize,
    #[serde(default)]
    label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    group: String,
    /// The frozen value when saved; loading does not freeze again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    frozen: Option<String>,
}

struct Entry {
    loc: Location,
    ty: ValueType,
    size: usize,
    label: String,
    group: String,
}

/// Reads and checks a saved address list.
fn parse_list(text: &[u8], name: &str) -> Result<Vec<Entry>> {
    let list: Vec<Saved> = serde_json::from_slice(text)
        .map_err(|e| Error::BadRequest(format!("{name:?} is not an address list: {e}")))?;
    if list.len() > MAX_ENTRIES {
        return Err(Error::BadRequest(format!(
            "{name:?} holds more than {MAX_ENTRIES} entries"
        )));
    }
    let mut entries = Vec::with_capacity(list.len());
    for (i, s) in list.into_iter().enumerate() {
        let bad = |e: String| Error::BadRequest(format!("{name:?} entry {}: {e}", i + 1));
        let loc = Location::parse(&s.base, &s.offsets).map_err(bad)?;
        let size = if s.ty.variable() {
            if !(1..=MAX_PATTERN).contains(&s.length) {
                return Err(bad(format!("the length must be 1 to {MAX_PATTERN} bytes")));
            }
            s.length
        } else {
            s.ty.size()
        };
        if let Some(v) = &s.frozen {
            parse_bytes(s.ty, v).map_err(bad)?;
        }
        let group = super::short_name(&s.group, "group").map_err(|e| match e {
            Error::BadRequest(m) | Error::Conflict(m) | Error::NotFound(m) => bad(m),
        })?;
        entries.push(Entry {
            loc,
            ty: s.ty,
            size,
            label: s.label,
            group,
        });
    }
    Ok(entries)
}

/// Checks an uploaded address list.
pub(super) fn check_list(bytes: &[u8], name: &str) -> Result<()> {
    parse_list(bytes, name).map(|_| ())
}

impl Engine {
    pub fn watch_files(&self) -> Result<Vec<FileInfo>> {
        let dir = self.game_dir(&self.lock(), "watch")?;
        files::list(&dir, EXT).map_err(|e| Error::BadRequest(format!("listing saved lists: {e}")))
    }

    /// Saves the watch list as `name` for the attached game, replacing one of that name.
    pub fn save_watch(&self, name: &str) -> Result<()> {
        let name = files::check_name(name).map_err(Error::BadRequest)?;
        let st = self.lock();
        let dir = self.game_dir(&st, "watch")?;
        if st.watch.is_empty() {
            return Err(Error::BadRequest("the watch list is empty".into()));
        }
        let list: Vec<Saved> = st
            .watch
            .iter()
            .map(|w| Saved {
                base: w.loc.base_string(),
                offsets: w.loc.offset_strings(),
                ty: w.ty,
                length: w.size,
                label: w.label.clone(),
                group: w.group.clone(),
                frozen: w.frozen.as_ref().map(|b| format_bytes(w.ty, b)),
            })
            .collect();
        drop(st);
        files::write_private(&dir.join(format!("{name}{EXT}")), |w| {
            serde_json::to_writer_pretty(&mut *w, &list)?;
            writeln!(w)
        })
        .map_err(|e| Error::BadRequest(format!("saving {name:?}: {e}")))
    }

    /// Replaces the watch list with the saved list `name`. Freezes are not restored:
    /// writing on load could change a game that is not where it was when saved.
    pub fn load_watch(&self, name: &str) -> Result<usize> {
        let name = files::check_name(name).map_err(Error::BadRequest)?;
        let path = self
            .game_dir(&self.lock(), "watch")?
            .join(format!("{name}{EXT}"));
        let text = std::fs::read(&path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::NotFound(format!("no saved list {name:?}")),
            _ => Error::BadRequest(format!("opening {name:?}: {e}")),
        })?;
        let entries = parse_list(&text, name)?;
        let mut st = self.lock();
        let n = entries.len();
        let mut watch = Vec::with_capacity(n);
        for e in entries {
            st.next_id += 1;
            watch.push(Watch {
                id: st.next_id,
                loc: e.loc,
                ty: e.ty,
                size: e.size,
                label: e.label,
                group: e.group,
                frozen: None,
            });
        }
        st.watch = watch;
        Ok(n)
    }

    pub fn delete_watch_file(&self, name: &str) -> Result<()> {
        let name = files::check_name(name).map_err(Error::BadRequest)?;
        let path = self
            .game_dir(&self.lock(), "watch")?
            .join(format!("{name}{EXT}"));
        std::fs::remove_file(&path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::NotFound(format!("no saved list {name:?}")),
            _ => Error::BadRequest(format!("deleting {name:?}: {e}")),
        })
    }
}
