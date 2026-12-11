//! The watch list (the UI's address list): saved locations, read live, optionally frozen.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{Engine, Error, Resolver, Result, State, fmt_addr, read_value, short_name};
use crate::location::Location;
use crate::value::{MAX_PATTERN, ValueType, parse_bytes};

const FREEZE_EVERY: Duration = Duration::from_millis(100);

pub(super) struct Watch {
    pub(super) id: u64,
    pub(super) loc: Location,
    pub(super) ty: ValueType,
    /// Bytes shown and frozen: the type's size, or a byte array's or string's length.
    pub(super) size: usize,
    pub(super) label: String,
    /// The group (folder) the entry is shown in; empty for none.
    pub(super) group: String,
    /// Bytes the freezer writes every tick.
    pub(super) frozen: Option<Vec<u8>>,
}

/// Most entries an address list holds.
pub const MAX_ENTRIES: usize = 10_000;

/// The entries in the user's order. Ids are never reused, also across attaches.
#[derive(Default)]
pub(super) struct WatchList {
    items: Vec<Watch>,
    next_id: u64,
    /// Changes with every edit (also across lists), so work done outside the lock can
    /// tell that nothing changed meanwhile.
    version: u64,
}

impl WatchList {
    /// An empty list that goes on numbering after this one.
    pub(super) fn cleared(&self) -> Self {
        Self {
            items: Vec::new(),
            next_id: self.next_id,
            version: self.version + 1,
        }
    }

    /// Adds an entry (its `id` is assigned here) and returns its id.
    pub(super) fn push(&mut self, mut w: Watch) -> Result<u64> {
        if self.items.len() >= MAX_ENTRIES {
            return Err(Error::BadRequest(format!(
                "an address list holds at most {MAX_ENTRIES} entries"
            )));
        }
        self.version += 1;
        self.next_id += 1;
        w.id = self.next_id;
        self.items.push(w);
        Ok(self.next_id)
    }

    pub(super) fn iter(&self) -> std::slice::Iter<'_, Watch> {
        self.items.iter()
    }

    pub(super) fn len(&self) -> usize {
        self.items.len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    fn find(&self, id: u64) -> Result<&Watch> {
        self.items
            .iter()
            .find(|w| w.id == id)
            .ok_or_else(|| Error::NotFound(format!("no watch entry {id}")))
    }

    fn find_mut(&mut self, id: u64) -> Result<&mut Watch> {
        self.version += 1;
        self.items
            .iter_mut()
            .find(|w| w.id == id)
            .ok_or_else(|| Error::NotFound(format!("no watch entry {id}")))
    }

    fn remove(&mut self, id: u64) -> Result<()> {
        let before = self.items.len();
        self.items.retain(|w| w.id != id);
        if self.items.len() == before {
            return Err(Error::NotFound(format!("no watch entry {id}")));
        }
        self.version += 1;
        Ok(())
    }

    /// Puts the entries in the order of `ids`, which must name every entry once.
    fn reorder(&mut self, ids: &[u64]) -> Result<()> {
        let mut sorted = ids.to_vec();
        sorted.sort_unstable();
        let mut have: Vec<u64> = self.items.iter().map(|w| w.id).collect();
        have.sort_unstable();
        if sorted != have {
            return Err(Error::Conflict(
                "the address list changed meanwhile; reload it".into(),
            ));
        }
        self.items
            .sort_by_key(|w| ids.iter().position(|&id| id == w.id));
        self.version += 1;
        Ok(())
    }
}

impl State {
    /// A resolver for the watch list's locations (one module lookup for all of them);
    /// None when nothing is attached.
    pub(super) fn watch_resolver(&mut self) -> Option<Resolver> {
        let State { target, list, .. } = self;
        Resolver::take(target, &list.vars, list.entries.iter().map(|w| &w.loc)).ok()
    }

    /// A watch location may only name a variable that exists.
    fn check_var(&self, loc: &Location) -> Result<()> {
        match loc.var() {
            Some(v) if !self.list.vars.contains_key(v) => {
                Err(Error::BadRequest(format!("no variable ${v}")))
            }
            _ => Ok(()),
        }
    }
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct WatchItem {
    pub id: u64,
    /// The resolved address; null when a module or pointer on the way is missing.
    pub address: Option<String>,
    pub base: String,
    pub offsets: Vec<String>,
    #[serde(rename = "type")]
    pub ty: ValueType,
    /// Bytes shown and frozen.
    pub length: usize,
    pub label: String,
    pub group: String,
    pub frozen: bool,
    pub value: Option<String>,
}

#[derive(Deserialize, Default, utoipa::ToSchema)]
pub struct WatchPatch {
    pub value: Option<String>,
    /// A new location: `base`, with `offsets` (kept when only `base` is given).
    pub base: Option<String>,
    pub offsets: Option<Vec<String>>,
    pub frozen: Option<bool>,
    /// The description, at most 256 characters.
    pub label: Option<String>,
    pub group: Option<String>,
}

/// Longest description: room for a Cheat Engine table's longer ones, well past the 64
/// characters the UI's editor takes.
const MAX_LABEL: usize = 256;

fn check_label(label: &str) -> Result<()> {
    if label.chars().count() > MAX_LABEL {
        return Err(Error::BadRequest(format!(
            "descriptions are at most {MAX_LABEL} characters"
        )));
    }
    Ok(())
}

impl Engine {
    pub fn watch_list(&self) -> Vec<WatchItem> {
        let (r, entries) = {
            let mut st = self.lock();
            let Some(r) = st.watch_resolver() else {
                return Vec::new();
            };
            let entries: Vec<(WatchItem, Location)> = st
                .list
                .entries
                .iter()
                .map(|w| {
                    let item = WatchItem {
                        id: w.id,
                        address: None,
                        base: w.loc.base_string(),
                        offsets: w.loc.offset_strings(),
                        ty: w.ty,
                        length: w.size,
                        label: w.label.clone(),
                        group: w.group.clone(),
                        frozen: w.frozen.is_some(),
                        value: None,
                    };
                    (item, w.loc.clone())
                })
                .collect();
            (r, entries)
        };
        if entries
            .iter()
            .any(|(_, l)| super::unity::uses_asset(l, &r.vars))
        {
            self.ready_assets();
        }
        entries
            .into_iter()
            .map(|(mut item, loc)| {
                let addr = r.resolve(&loc);
                item.address = addr.map(fmt_addr);
                item.value = addr.and_then(|a| read_value(&*r.mem, a, item.ty, item.length));
                item
            })
            .collect()
    }

    /// `size`: needed for byte arrays and strings unless the current results have their type.
    pub fn watch_add(
        &self,
        base: &str,
        offsets: &[String],
        ty: ValueType,
        size: Option<usize>,
        label: String,
        group: &str,
    ) -> Result<u64> {
        let loc = Location::parse(base, offsets).map_err(Error::BadRequest)?;
        let group = short_name(group, "group")?;
        check_label(&label)?;
        let mut st = self.lock();
        st.target()?;
        st.check_var(&loc)?;
        let size = match (ty.variable(), size) {
            (false, _) => ty.size(),
            (true, Some(n)) if (1..=MAX_PATTERN).contains(&n) => n,
            (true, Some(_)) => {
                return Err(Error::BadRequest(format!(
                    "the length must be 1 to {MAX_PATTERN} bytes"
                )));
            }
            // The length from whichever search found a value of this type.
            (true, None) => st
                .tabs
                .iter()
                .find_map(|t| t.results.as_ref()?.size_of(ty))
                .ok_or_else(|| Error::BadRequest("give the length in bytes".into()))?,
        };
        st.list.entries.push(Watch {
            id: 0,
            loc,
            ty,
            size,
            label,
            group,
            frozen: None,
        })
    }

    pub fn watch_patch(&self, id: u64, patch: WatchPatch) -> Result<()> {
        let group = patch
            .group
            .as_deref()
            .map(|g| short_name(g, "group"))
            .transpose()?;
        patch.label.as_deref().map(check_label).transpose()?;
        // The entry's (new) location and a resolver for it, under the lock.
        let (loc, r, value) = {
            let mut st = self.lock();
            let w = st.list.entries.find(id)?;
            let value = patch
                .value
                .as_deref()
                .map(|v| parse_bytes(w.ty, v).map_err(Error::BadRequest))
                .transpose()?;
            let loc = if patch.base.is_some() || patch.offsets.is_some() {
                let base = patch.base.clone().unwrap_or_else(|| w.loc.base_string());
                let offsets = patch
                    .offsets
                    .clone()
                    .unwrap_or_else(|| w.loc.offset_strings());
                let loc = Location::parse(&base, &offsets).map_err(Error::BadRequest)?;
                st.check_var(&loc)?;
                loc
            } else {
                w.loc.clone()
            };
            let r = st.resolver_for([&loc])?;
            (loc, r, value)
        };
        // Pointers are followed without the lock; reads and writes happen under it, in the
        // process the location was resolved in.
        let addr = r.resolve(&loc);
        let mut st = self.lock();
        st.same_session(r.session)?;
        let w = st.list.entries.find_mut(id)?;
        let mem = &r.mem;
        let unresolved = || {
            Error::BadRequest(format!(
                "{} does not resolve to an address now",
                loc.base_string()
            ))
        };
        if let Some(bytes) = &value {
            let a = addr.ok_or_else(unresolved)?;
            mem.write_at(a, bytes)
                .map_err(|e| Error::BadRequest(format!("writing {}: {e}", fmt_addr(a))))?;
        }
        let freeze = patch.frozen.unwrap_or(w.frozen.is_some());
        let frozen = match (freeze, value) {
            (false, _) => None,
            (true, Some(bytes)) => Some(bytes),
            (true, None) if w.frozen.is_some() => w.frozen.clone(),
            // Freezing without a value keeps the current one.
            (true, None) => {
                let a = addr.ok_or_else(unresolved)?;
                let mut b = vec![0u8; w.size];
                if mem.read_at(a, &mut b) != b.len() {
                    return Err(Error::BadRequest(format!(
                        "cannot read {} to freeze it",
                        fmt_addr(a)
                    )));
                }
                Some(b)
            }
        };
        w.frozen = frozen;
        w.loc = loc;
        if let Some(label) = patch.label {
            w.label = label;
        }
        if let Some(g) = group {
            w.group = g;
        }
        Ok(())
    }

    /// Puts the watch list in the order of `ids`, which must name every entry once.
    pub fn watch_order(&self, ids: &[u64]) -> Result<()> {
        self.lock().list.entries.reorder(ids)
    }

    pub fn watch_delete(&self, id: u64) -> Result<()> {
        self.lock().list.entries.remove(id)
    }

    /// Writes frozen values every 100 ms, for the life of the process.
    pub fn start_freezer(self: &Arc<Self>) {
        let me = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("freeze".into())
            .spawn(move || {
                while let Some(engine) = me.upgrade() {
                    engine.freeze_tick();
                    drop(engine);
                    std::thread::sleep(FREEZE_EVERY);
                }
            })
            .expect("starting the freeze thread");
    }

    fn freeze_tick(&self) {
        let (r, version, frozen) = {
            let mut st = self.lock();
            let frozen: Vec<(Location, Vec<u8>)> = st
                .list
                .entries
                .iter()
                .filter_map(|w| Some((w.loc.clone(), w.frozen.clone()?)))
                .collect();
            if frozen.is_empty() {
                return;
            }
            let Some(r) = st.watch_resolver() else {
                return;
            };
            (r, st.list.entries.version, frozen)
        };
        // Resolved every tick, outside the lock (pointer reads), so a freeze follows the
        // pointer when the game moves it.
        let resolved: Vec<_> = frozen
            .into_iter()
            .filter_map(|(loc, bytes)| Some((r.resolve(&loc)?, bytes)))
            .collect();
        // Written under the lock, and only if nothing changed meanwhile: an entry unfrozen,
        // edited or removed, a variable moved, or the process released must not get one
        // more write.
        let mut st = self.lock();
        if st.list.entries.version != version || !st.list.vars.same(&r.vars) {
            return;
        }
        if st.same_session(r.session).is_err() {
            return;
        }
        for (a, bytes) in resolved {
            let _ = r.mem.write_at(a, &bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_stops_at_the_limit() {
        let mut list = WatchList::default();
        let w = || Watch {
            id: 0,
            loc: Location::parse("0x1000", &[]).unwrap(),
            ty: ValueType::Int32,
            size: 4,
            label: String::new(),
            group: String::new(),
            frozen: None,
        };
        for _ in 0..MAX_ENTRIES {
            list.push(w()).unwrap();
        }
        let v = list.version;
        assert!(list.push(w()).is_err());
        assert_eq!(list.version, v, "a refused push changes nothing");
    }
}
