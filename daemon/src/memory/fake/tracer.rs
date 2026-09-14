//! The fake's debugger operations: scripted watch hits and spare pages for catchers.

use std::io;
use std::sync::RwLock;

use super::FakeMemory;
use crate::memory::Memory;
use crate::trace::{RawHit, Request, Tracee};

#[derive(Default)]
pub(super) struct Scripted {
    /// Hits a watch reports, in order, before it waits for `stop`.
    hits: RwLock<Vec<RawHit>>,
    /// Pages `alloc_near` hands out, in order (added with `with_spare_page`).
    spare: RwLock<Vec<u64>>,
}

impl FakeMemory {
    /// A zeroed page that `alloc_near` returns, as if it mapped it.
    pub fn with_spare_page(self, at: u64) -> Self {
        let me = self.with_region(at, vec![0; crate::inject::PAGE as usize]);
        me.scripted.spare.write().unwrap().push(at);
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

    fn alloc_near(&self, _near: u64) -> io::Result<u64> {
        let mut spare = self.scripted.spare.write().unwrap();
        if spare.is_empty() {
            return Err(io::Error::other("no spare page"));
        }
        Ok(spare.remove(0))
    }

    fn patch_code(&self, writes: &[(u64, &[u8])], _avoid: &[(u64, u64)]) -> io::Result<()> {
        for &(at, bytes) in writes {
            self.write_at(at, bytes)?;
        }
        Ok(())
    }
}
