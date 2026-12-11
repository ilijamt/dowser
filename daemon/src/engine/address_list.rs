//! The address list and the definitions kept with it: entries, variables (with catcher
//! definitions), edit presets, scripts from Cheat Engine tables and structures. Attach
//! and detach clear all of it; a saved address list holds all of it (`watch_files`).

use super::presets::Preset;
use super::structs::StructDef;
use super::vars::{Catches, SharedVars};
use super::watch::WatchList;
use super::{Error, Result};
use crate::ct::Script;

/// A definition kept by name in a `NamedList`.
pub(super) trait Named {
    /// Most of them in one list.
    const MAX: usize;
    /// What one is called in messages.
    const WHAT: &'static str;
    fn name(&self) -> &str;
}

/// Named definitions, one per name, at most `T::MAX`, in the order they were added.
#[derive(Clone)]
pub(super) struct NamedList<T>(Vec<T>);

impl<T> Default for NamedList<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T: Named> NamedList<T> {
    /// From a checked list (a saved address list's).
    pub(super) fn from_vec(items: Vec<T>) -> Self {
        Self(items)
    }

    pub(super) fn get(&self, name: &str) -> Option<&T> {
        self.0.iter().find(|t| t.name() == name)
    }

    /// The definition named `name`, or a 404.
    pub(super) fn find(&self, name: &str) -> Result<&T> {
        self.get(name)
            .ok_or_else(|| Error::NotFound(format!("no {} {name:?}", T::WHAT)))
    }

    pub(super) fn iter(&self) -> std::slice::Iter<'_, T> {
        self.0.iter()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    pub(super) fn to_vec(&self) -> Vec<T>
    where
        T: Clone,
    {
        self.0.clone()
    }

    /// Replaces the definition with `item`'s name, or adds it.
    pub(super) fn upsert(&mut self, item: T) -> Result<()> {
        let full = self.0.len() >= T::MAX;
        match self.0.iter_mut().find(|t| t.name() == item.name()) {
            Some(t) => *t = item,
            None if full => {
                return Err(Error::BadRequest(format!(
                    "at most {} {}s",
                    T::MAX,
                    T::WHAT
                )));
            }
            None => self.0.push(item),
        }
        Ok(())
    }

    pub(super) fn remove(&mut self, name: &str) -> Result<T> {
        let i = self
            .0
            .iter()
            .position(|t| t.name() == name)
            .ok_or_else(|| Error::NotFound(format!("no {} {name:?}", T::WHAT)))?;
        Ok(self.0.remove(i))
    }
}

#[derive(Default)]
pub(super) struct AddressList {
    pub(super) entries: WatchList,
    /// `$name` bases for entries.
    pub(super) vars: SharedVars,
    /// Variables that are pointer catchers: their definition (installing is `catchers`).
    pub(super) catches: Catches,
    pub(super) presets: NamedList<Preset>,
    /// Auto Assembler scripts (`scripts`), also those of imported Cheat Engine tables.
    pub(super) scripts: Vec<Script>,
    /// Variables that are the registered symbols of enabled scripts: never saved, listed
    /// or edited, and gone once the script is disabled.
    pub(super) symbols: std::collections::BTreeSet<String>,
    /// Each script's last failed check: the text it was for, and the error. Only shown
    /// while the text is unchanged.
    #[cfg(feature = "debugger")]
    pub(super) script_errors: std::collections::BTreeMap<String, (String, String)>,
    /// Structure dissector definitions.
    pub(super) structs: NamedList<StructDef>,
    /// The saved list this one was last loaded from or saved as.
    pub(super) source: Option<String>,
}

impl AddressList {
    /// An empty list whose entries go on numbering after this one's.
    pub(super) fn cleared(&self) -> Self {
        Self {
            entries: self.entries.cleared(),
            ..Self::default()
        }
    }

    /// Nothing to save.
    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.has_entries_only()
    }

    /// Only entries (or nothing): saved as a bare array, the older format.
    pub(super) fn has_entries_only(&self) -> bool {
        self.vars.keys().all(|v| self.symbols.contains(v))
            && self.presets.is_empty()
            && self.scripts.is_empty()
            && self.structs.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, PartialEq)]
    struct Item(&'static str, u32);

    impl Named for Item {
        const MAX: usize = 2;
        const WHAT: &'static str = "item";
        fn name(&self) -> &str {
            self.0
        }
    }

    #[test]
    fn named_list_upserts_caps_and_removes() {
        let mut l = NamedList::default();
        l.upsert(Item("a", 1)).unwrap();
        l.upsert(Item("b", 2)).unwrap();
        l.upsert(Item("a", 3)).unwrap();
        assert_eq!(l.to_vec(), [Item("a", 3), Item("b", 2)]);
        assert!(matches!(l.upsert(Item("c", 4)), Err(Error::BadRequest(_))));
        assert_eq!(l.remove("a").unwrap(), Item("a", 3));
        assert!(matches!(l.remove("a"), Err(Error::NotFound(_))));
        assert!(matches!(l.find("a"), Err(Error::NotFound(_))));
        assert_eq!(l.get("b"), Some(&Item("b", 2)));
    }
}
