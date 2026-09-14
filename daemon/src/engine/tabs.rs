//! Tabs: search tabs and pointer tabs, each an independent piece of work.

use super::{Error, Result, short_name};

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
    /// `search` or `pointer`, for messages.
    what: &'static str,
}

impl<T: TabItem> Tabs<T> {
    pub(super) fn new(what: &'static str) -> Self {
        Self {
            items: vec![T::new(1)],
            next: 1,
            what,
        }
    }

    fn index(&self, id: Option<u32>) -> Result<usize> {
        match id {
            None => Ok(0),
            Some(id) => self
                .items
                .iter()
                .position(|t| t.id() == id)
                .ok_or_else(|| Error::NotFound(format!("no {} tab {id}", self.what))),
        }
    }

    /// Tab `id`, or the first when None.
    pub(super) fn get(&self, id: Option<u32>) -> Result<&T> {
        Ok(&self.items[self.index(id)?])
    }

    pub(super) fn get_mut(&mut self, id: Option<u32>) -> Result<&mut T> {
        let i = self.index(id)?;
        Ok(&mut self.items[i])
    }

    pub(super) fn iter(&self) -> std::slice::Iter<'_, T> {
        self.items.iter()
    }

    pub(super) fn add(&mut self) -> Result<u32> {
        if self.items.len() >= MAX_TABS {
            return Err(Error::BadRequest(format!(
                "at most {MAX_TABS} {} tabs",
                self.what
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
                self.what
            )));
        }
        self.items.retain(|t| t.id() != id);
        Ok(())
    }
}
