//! The fake's debugger operations: scripted watch hits and spare pages for catchers.

use std::io;
use std::sync::RwLock;

use super::FakeMemory;
use crate::trace::{Patch, RawHit, Request, Tracee, apply};

#[derive(Default)]
pub(super) struct Scripted {
    /// Hits a watch reports, in order, before it waits for `stop`.
    hits: RwLock<Vec<RawHit>>,
    /// `(address, size)` runs `alloc_near` hands out, in order (added with
    /// `with_spare_page` or `with_spare_pages`).
    spare: RwLock<Vec<(u64, u64)>>,
}

impl FakeMemory {
    /// A zeroed page that `alloc_near` returns, as if it mapped it.
    pub fn with_spare_page(self, at: u64) -> Self {
        self.with_spare_pages(at, 1)
    }

    /// `n` zeroed pages in one run, which `alloc_near` returns for a request that fits.
    pub fn with_spare_pages(self, at: u64, n: u64) -> Self {
        let size = n * crate::inject::PAGE;
        let me = self.with_region(at, vec![0; size as usize]);
        me.scripted.spare.write().unwrap().push((at, size));
        me
    }

    pub fn set_watch_hits(&self, hits: Vec<RawHit>) {
        *self.scripted.hits.write().unwrap() = hits;
    }
}

impl Tracee for FakeMemory {
    fn watch(
        &self,
        _req: &Request,
        stop: &dyn Fn() -> bool,
        on_hit: &mut dyn FnMut(RawHit),
    ) -> io::Result<()> {
        let hits = std::mem::take(&mut *self.scripted.hits.write().unwrap());
        for h in hits {
            on_hit(h);
        }
        while !stop() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Ok(())
    }

    fn alloc_near(&self, _near: u64, size: u64) -> io::Result<u64> {
        let mut spare = self.scripted.spare.write().unwrap();
        let Some(i) = spare.iter().position(|&(_, n)| n >= size) else {
            return Err(io::Error::other("no spare page"));
        };
        Ok(spare.remove(i).0)
    }

    fn patch_code(&self, patches: &[Patch<'_>], _avoid: &[(u64, u64)]) -> io::Result<()> {
        apply(self, patches)
    }
}
