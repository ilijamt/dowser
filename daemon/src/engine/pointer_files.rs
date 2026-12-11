//! Saved pointer lists: a pointer tab's paths as text, one path per line
//! (`Module.dll+0x1a2b 0x18 0x20`), with `#` comments.

use std::collections::BTreeSet;
use std::io::BufRead;
use std::sync::Arc;

use super::pointer_tabs::PointerScan;
use super::saved::{Kind, open_saved};
use super::{Engine, Error, Result, fmt_addr, parse_addr};
use crate::files;
use crate::location::{Base, Location};
use crate::pointers;

const HEADER: &str = "# dowser pointer list";

/// Reads a saved pointer list: `#` comments (`# address 0x...`), one path per line.
fn parse_list(r: impl BufRead, name: &str) -> Result<PointerScan> {
    let mut ps = PointerScan::new(None);
    let mut paths = Vec::new();
    let mut modules: BTreeSet<Arc<str>> = BTreeSet::new();
    for (n, line) in r.lines().enumerate() {
        let line = line.map_err(|e| {
            let m = format!("reading {name:?}: {e}");
            // Text that is not UTF-8 is the file's fault; anything else the disk's.
            match e.kind() {
                std::io::ErrorKind::InvalidData => Error::BadRequest(m),
                _ => Error::Failed(m),
            }
        })?;
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("# address ") {
            ps.address = parse_addr(rest).ok();
            continue;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_ascii_whitespace();
        let base = parts.next().unwrap_or_default();
        let offsets: Vec<String> = parts.map(Into::into).collect();
        let mut loc = Location::parse(base, &offsets)
            .map_err(|e| Error::BadRequest(format!("{name:?} line {}: {e}", n + 1)))?;
        match &mut loc.base {
            // One copy of each module name, as a pointer scan keeps them.
            Base::Module { name, .. } => match modules.get(&**name) {
                Some(m) => *name = Arc::clone(m),
                None => {
                    modules.insert(name.clone());
                }
            },
            Base::Abs(_) => {}
            _ => {
                return Err(Error::BadRequest(format!(
                    "{name:?} line {}: a pointer path starts at an address or module+offset",
                    n + 1
                )));
            }
        }
        if paths.len() >= pointers::MAX_RESULTS {
            return Err(Error::BadRequest(format!(
                "{name:?} holds more than {} paths",
                pointers::MAX_RESULTS
            )));
        }
        paths.push(loc);
    }
    ps.paths = Arc::new(paths);
    Ok(ps)
}

/// Checks an uploaded pointer list.
pub(super) fn check_list(bytes: &[u8], name: &str) -> Result<()> {
    parse_list(bytes, name).map(|_| ())
}

impl Engine {
    /// Saves tab `tab`'s paths as `name` for the attached game, replacing a list of that
    /// name.
    pub fn save_pointers(&self, tab: Option<u32>, name: &str) -> Result<()> {
        let (path, name, paths, address) = {
            let mut st = self.lock();
            let (path, name) = self.saved_path(&st, Kind::Pointers, name)?;
            let p = st
                .idle_ptab(tab)?
                .scan
                .as_ref()
                .filter(|p| !p.paths.is_empty())
                .ok_or_else(|| Error::BadRequest("no pointer paths to save".into()))?;
            (path, name, p.paths.clone(), p.address)
        };
        // Written without the lock: a full list is a million lines.
        files::write_private(&path, |w| {
            writeln!(w, "{HEADER}")?;
            if let Some(a) = address {
                writeln!(w, "# address {}", fmt_addr(a))?;
            }
            for l in paths.iter() {
                write!(w, "{}", l.base_string())?;
                for o in l.offset_strings() {
                    write!(w, " {o}")?;
                }
                writeln!(w)?;
            }
            Ok(())
        })
        .map_err(|e| Error::Failed(format!("saving {name:?}: {e}")))?;
        // Named after the file only if the tab still holds the paths written.
        if let Ok(pt) = self.lock().pointers.tabs.get_mut(tab)
            && let Some(p) = pt.scan.as_mut()
            && Arc::ptr_eq(&p.paths, &paths)
        {
            p.file = Some(name.into());
        }
        Ok(())
    }

    /// Replaces tab `tab`'s paths with the saved list `name` of the attached game.
    pub fn load_pointers(&self, tab: Option<u32>, name: &str) -> Result<()> {
        let (path, name) = {
            let mut st = self.lock();
            let found = self.saved_path(&st, Kind::Pointers, name)?;
            st.idle_ptab(tab)?;
            found
        };
        let f = open_saved(&path, name)?;
        let mut ps = parse_list(std::io::BufReader::new(f), name)?;
        ps.file = Some(name.into());
        // The tab may have started a job while the file was read.
        self.lock().idle_ptab(tab)?.scan = Some(ps);
        Ok(())
    }

    /// The paths of saved pointer list `name` of the attached game, read and checked as
    /// a load would, without changing any tab.
    pub fn view_pointers(&self, name: &str) -> Result<Arc<Vec<Location>>> {
        let (path, name) = {
            let st = self.lock();
            let (path, name) = self.saved_path(&st, Kind::Pointers, name)?;
            (path, name.to_string())
        };
        let f = open_saved(&path, &name)?;
        Ok(parse_list(std::io::BufReader::new(f), &name)?.paths)
    }

    /// Keeps tab `tab`'s paths that are also in the saved list `name` (same base and
    /// offsets): paths found in two game sessions. Returns how many are kept.
    pub fn compare_pointers(&self, tab: Option<u32>, name: &str) -> Result<u64> {
        let (path, name) = {
            let mut st = self.lock();
            let found = self.saved_path(&st, Kind::Pointers, name)?;
            st.idle_ptab(tab)?;
            found
        };
        let f = open_saved(&path, name)?;
        // Module names match case-insensitively, as when resolving.
        let key = |l: &Location| {
            let mut l = l.clone();
            if let Base::Module { name, .. } = &mut l.base {
                *name = name.to_ascii_lowercase().into();
            }
            l
        };
        let other: BTreeSet<Location> = parse_list(std::io::BufReader::new(f), name)?
            .paths
            .iter()
            .map(key)
            .collect();
        let mut st = self.lock();
        let p = st
            .idle_ptab(tab)?
            .scan
            .as_mut()
            .filter(|p| !p.paths.is_empty())
            .ok_or_else(|| Error::BadRequest("no pointer paths to compare".into()))?;
        Arc::make_mut(&mut p.paths).retain(|l| other.contains(&key(l)));
        p.rescans += 1;
        Ok(p.paths.len() as u64)
    }
}
