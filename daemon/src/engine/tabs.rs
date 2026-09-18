//! Tabs: search tabs and pointer tabs, each an independent piece of work.

use super::job::Job;
use super::{Error, Result, short_name};

/// Search tabs or pointer tabs: which jobs work on them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TabKind {
    Search,
    Pointer,
}

impl TabKind {
    fn what(self) -> &'static str {
        match self {
            TabKind::Search => "search",
            TabKind::Pointer => "pointer",
        }
    }
}

/// Most tabs of one kind at once.
pub const MAX_TABS: usize = 8;

pub(super) trait TabItem {
    fn new(id: u32) -> Self;
    fn id(&self) -> u32;
    /// The user's label; empty shows the default.
    fn name_mut(&mut self) -> &mut String;
}

/// Never empty.
pub(super) struct Tabs<T> {
    items: Vec<T>,
    next: u32,
    kind: TabKind,
}

impl<T: TabItem> Tabs<T> {
    pub(super) fn new(kind: TabKind) -> Self {
        Self {
            items: vec![T::new(1)],
            next: 1,
            kind,
        }
    }

    fn index(&self, id: Option<u32>) -> Result<usize> {
        match id {
            None => Ok(0),
            Some(id) => self
                .items
                .iter()
                .position(|t| t.id() == id)
                .ok_or_else(|| Error::NotFound(format!("no {} tab {id}", self.kind.what()))),
        }
    }

    pub(super) fn get_mut(&mut self, id: Option<u32>) -> Result<&mut T> {
        let i = self.index(id)?;
        Ok(&mut self.items[i])
    }

    /// Tab `id` (the first when None), unless `job` works on it.
    pub(super) fn idle_mut(&mut self, id: Option<u32>, job: Option<Job>) -> Result<&mut T> {
        let kind = self.kind;
        let t = self.get_mut(id)?;
        match job {
            Some(j) if j.tab(kind) == Some(t.id()) => Err(j.busy()),
            _ => Ok(t),
        }
    }

    pub(super) fn iter(&self) -> std::slice::Iter<'_, T> {
        self.items.iter()
    }

    pub(super) fn add(&mut self) -> Result<u32> {
        if self.items.len() >= MAX_TABS {
            return Err(Error::BadRequest(format!(
                "at most {MAX_TABS} {} tabs",
                self.kind.what()
            )));
        }
        self.next += 1;
        self.items.push(T::new(self.next));
        Ok(self.next)
    }

    pub(super) fn rename(&mut self, id: u32, name: &str) -> Result<()> {
        let name = short_name(name, "tab")?;
        *self.get_mut(Some(id))?.name_mut() = name;
        Ok(())
    }

    /// Closes a tab; the last one stays.
    pub(super) fn remove(&mut self, id: u32) -> Result<()> {
        self.index(Some(id))?;
        if self.items.len() == 1 {
            return Err(Error::BadRequest(format!(
                "the last {} tab cannot be closed",
                self.kind.what()
            )));
        }
        self.items.retain(|t| t.id() != id);
        Ok(())
    }
}
