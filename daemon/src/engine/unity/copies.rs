//! The copies a game keeps of its objects (Photon Quantum keeps one per frame), found
//! through a scan of writable memory for their class pointer. A scan's hits are kept for
//! a few seconds per value, so a copies count and the edit after it, or a preset's
//! edits, scan once: IL2CPP's collector does not move objects, and every hit is checked
//! again when used.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::Unity;
use super::browse::{ListAt, Walked};
use crate::engine::{Engine, Error, Result};
use crate::il2cpp::{Dict, ListParts, MemExt, Slot, read_ptr};
use crate::location::Step;
use crate::maps::RegionFilter;
use crate::memory::Memory;
use crate::scan::{self, Ctx, Progress};

/// How long a scan's hits are used again.
const HITS_FOR: Duration = Duration::from_secs(10);
/// Larger objects are not compared for copies.
pub(super) const MAX_COPY_SIZE: u64 = 1 << 20;

/// Recent scans: the places holding each value looked for, and when they were found.
#[derive(Default)]
pub(super) struct Hits(Mutex<HashMap<u64, Found>>);

/// When a value was looked for, and the places holding it then.
type Found = (Instant, Arc<Vec<u64>>);

impl Engine {
    /// Every 8-byte-aligned place in writable memory holding one of `values` (sorted),
    /// with the value, in address order.
    fn scan_words(&self, mem: &dyn Memory, values: &[u64]) -> Result<Vec<(u64, u64)>> {
        let (Some(&lo), Some(&hi)) = (values.first(), values.last()) else {
            return Ok(Vec::new());
        };
        let regions = mem
            .regions()
            .map_err(|e| Error::BadRequest(format!("reading the memory map: {e}")))?;
        let chunks = scan::chunks(&regions, &RegionFilter::default(), 8, (0, u64::MAX));
        let progress = Progress::default();
        let ctx = Ctx {
            mem,
            pool: &self.pool,
            progress: &progress,
            budget: u64::MAX,
        };
        // Nothing cancels this walk and its budget has no end, so it always finishes.
        let found = scan::walk_chunks(
            &ctx,
            &chunks,
            || (),
            |_, c, data| {
                let hits: Vec<(u64, u64)> = data[..c.owned.min(data.len())]
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .enumerate()
                    .filter_map(|(i, w)| {
                        let v = u64::from_le_bytes(*w);
                        // Most words fall outside the range: no search for those.
                        ((lo..=hi).contains(&v) && values.binary_search(&v).is_ok())
                            .then(|| (c.base + 8 * i as u64, v))
                    })
                    .collect();
                (hits, 0)
            },
        )
        .unwrap_or_default();
        Ok(found.into_iter().flatten().collect())
    }

    /// `scan_words` through the recent hits: only values not looked for in the last few
    /// seconds are scanned for, all in one pass. Hits may be stale; check each one.
    pub(super) fn words(
        &self,
        mem: &dyn Memory,
        u: &Unity,
        values: &[u64],
    ) -> Result<Vec<(u64, u64)>> {
        let now = Instant::now();
        let fresh = |t: &Instant| now.duration_since(*t) <= HITS_FOR;
        let mut want: Vec<u64> = {
            let h = u.hits.0.lock().unwrap();
            values
                .iter()
                .copied()
                .filter(|v| h.get(v).is_none_or(|(t, _)| !fresh(t)))
                .collect()
        };
        want.sort_unstable();
        want.dedup();
        let mut found: HashMap<u64, Vec<u64>> = want.iter().map(|&v| (v, Vec::new())).collect();
        for (a, v) in self.scan_words(mem, &want)? {
            found.entry(v).or_default().push(a);
        }
        let mut h = u.hits.0.lock().unwrap();
        h.retain(|_, (t, _)| fresh(t));
        for (v, a) in found {
            h.insert(v, (now, Arc::new(a)));
        }
        let mut out: Vec<(u64, u64)> = values
            .iter()
            .filter_map(|&v| Some((v, h.get(&v)?.1.clone())))
            .flat_map(|(v, a)| a.iter().map(move |&a| (a, v)).collect::<Vec<_>>())
            .collect();
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }

    /// The objects of class `k` in writable memory: places holding `k` that read as an
    /// object of it now (`Il2cpp::is_instance`), in address order.
    pub(super) fn objects_of(&self, mem: &dyn Memory, u: &Unity, k: u64) -> Result<Vec<u64>> {
        Ok(self
            .words(mem, u, &[k])?
            .into_iter()
            .map(|(a, _)| a)
            .filter(|&a| u.il.is_instance(mem, a, k))
            .collect())
    }

    /// Where a value edit of `n` bytes at the walked slot writes with "Every copy": the same
    /// place in every copy of what holds it (the engine member in each object it was
    /// taken on, else the object holding the slot). The walked slot first.
    pub(super) fn value_copies(&self, w: &Walked, n: u64) -> Result<Vec<u64>> {
        let slot = w.slot.addr;
        if w.member.is_some() {
            return self.member_copies(w, n);
        }
        let Some(h) = w.holder else {
            return Ok(vec![slot]);
        };
        let off = slot.wrapping_sub(h);
        Ok(self
            .object_copies(&*w.mem, &w.u, h, None)?
            .into_iter()
            .map(|o| o.wrapping_add(off))
            .collect())
    }

    /// The copies of the list at `at` (`parts` its storage now): a `List<T>`'s or an
    /// engine's. `at` first.
    pub(super) fn list_copies_at(
        &self,
        w: &Walked,
        at: ListAt,
        parts: &ListParts,
    ) -> Result<Vec<ListAt>> {
        Ok(match at {
            ListAt::Object(obj) => self
                .list_copies(&*w.mem, &w.u, obj, parts)?
                .into_iter()
                .map(ListAt::Object)
                .collect(),
            ListAt::Engine(_) => self
                .engine_list_copies(w, parts)?
                .into_iter()
                .map(ListAt::Engine)
                .collect(),
        })
    }

    /// Other objects of `d`'s class holding the same keys: copies the game keeps of it.
    /// `d` first.
    pub(super) fn dict_copies(&self, mem: &dyn Memory, u: &Unity, d: &Dict) -> Result<Vec<u64>> {
        let keys = d.key_set(&d.entries(mem).map_err(Error::BadRequest)?);
        let mut out: Vec<u64> = self
            .objects_of(mem, u, d.klass)?
            .into_iter()
            .filter(|&a| a != d.address)
            .filter(|&a| {
                u.il.dict(mem, a)
                    .ok()
                    .and_then(|c| Some(c.key_set(&c.entries(mem).ok()?)))
                    .is_some_and(|k| k == keys)
            })
            .collect();
        out.insert(0, d.address);
        Ok(out)
    }

    /// The slots a path's engine member leads to in every object of the class it was
    /// taken on (the same entity's component in each frame) that hold the same `n` bytes
    /// as the walked slot; the walked slot first. In a struct a word that is a pointer in
    /// both counts as the same; a lone number must match exactly (a raw value can look
    /// like an address). The class pointer also turns up in words that are not objects,
    /// which the comparison leaves out.
    pub(super) fn member_copies(&self, w: &Walked, n: u64) -> Result<Vec<u64>> {
        let mem = &*w.mem;
        let me = mem
            .bytes(w.slot.addr, n as usize)
            .ok_or_else(|| Error::BadRequest("unreadable".into()))?;
        let is_ptr = pointer_test(mem)?;
        Ok(self
            .member_slots(w)?
            .into_iter()
            .map(|s| s.addr)
            .enumerate()
            .filter(|&(i, a)| {
                i == 0
                    || mem.bytes(a, n as usize).is_some_and(|b| {
                        if n > 8 {
                            same(&me, &b, &is_ptr)
                        } else {
                            b == me
                        }
                    })
            })
            .map(|(_, a)| a)
            .collect())
    }

    /// The slots a path's engine member leads to, re-walked from every object of the class
    /// it was taken on of the same size; the walked slot first, each address once.
    fn member_slots(&self, w: &Walked) -> Result<Vec<Slot>> {
        let (mem, il) = (&*w.mem, &w.u.il);
        let Some((obj, steps)) = &w.member else {
            return Ok(vec![w.slot]);
        };
        let (Some(k), Some(size)) = (read_ptr(mem, *obj), il.object_size(mem, *obj)) else {
            return Ok(vec![w.slot]);
        };
        let (Some(Step::Field(name)), Some(ext)) = (steps.first(), il.ext()) else {
            return Ok(vec![w.slot]);
        };
        let mut out = vec![w.slot];
        for c in self.objects_of(mem, &w.u, k)? {
            if il.object_size(mem, c) != Some(size) {
                continue;
            }
            let slot = ext.field(il, mem, 0, c, k, name).and_then(|first| {
                steps[1..]
                    .iter()
                    .try_fold(first, |at, s| il.step(mem, at, s))
            });
            if let Some(s) = slot.filter(|s| out.iter().all(|o| o.addr != s.addr)) {
                out.push(s);
            }
        }
        Ok(out)
    }

    /// The copies of a list an engine owns: the same member in the other objects it was
    /// taken on (the other frames), holding the same elements. The walked slot first.
    pub(super) fn engine_list_copies(&self, w: &Walked, parts: &ListParts) -> Result<Vec<Slot>> {
        let (mem, il) = (&*w.mem, &w.u.il);
        let Some(ext) = il.ext() else {
            return Ok(vec![w.slot]);
        };
        let items = parts.items(mem).unwrap_or_default();
        let is_ptr = pointer_test(mem)?;
        Ok(self
            .member_slots(w)?
            .into_iter()
            .enumerate()
            .filter(|&(i, s)| {
                i == 0
                    || ext
                        .list(il, mem, s)
                        .is_some_and(|p| same_elements(mem, &items, parts, &p, &is_ptr))
            })
            .map(|(_, s)| s)
            .collect())
    }

    /// Other objects of `obj`'s class with the same contents: copies the game keeps (one
    /// per frame, say). Pointers may differ between copies (each points at its own
    /// copies), so a word that is a pointer in both counts as the same. `ignore` is the
    /// offset of a 4-byte counter that may differ too (a list's `_version`). `obj` first.
    pub(super) fn object_copies(
        &self,
        mem: &dyn Memory,
        u: &Unity,
        obj: u64,
        ignore: Option<u64>,
    ) -> Result<Vec<u64>> {
        let il = &u.il;
        let k = read_ptr(mem, obj).ok_or_else(|| Error::BadRequest("unreadable object".into()))?;
        let size = il
            .object_size(mem, obj)
            .filter(|&s| s <= MAX_COPY_SIZE)
            .ok_or_else(|| {
                Error::BadRequest("the object is too large to look for copies".into())
            })?;
        let mask = |mut b: Vec<u8>| {
            if let Some(r) = ignore.map(|o| o as usize..o as usize + 4)
                && r.end <= b.len()
            {
                b[r].fill(0);
            }
            b
        };
        let me = mem
            .bytes(obj, size as usize)
            .map(mask)
            .ok_or_else(|| Error::BadRequest("unreadable object".into()))?;
        let is_ptr = pointer_test(mem)?;
        // An array's length is among the bytes compared, so sizes need no test of their own.
        let mut out = vec![obj];
        for c in self.objects_of(mem, u, k)? {
            if c != obj
                && mem
                    .bytes(c, size as usize)
                    .is_some_and(|b| same(&me, &mask(b), &is_ptr))
            {
                out.push(c);
            }
        }
        Ok(out)
    }

    /// The copies of a list: copies of the list object (its `_version` may differ) whose
    /// elements match too. `obj` first.
    pub(super) fn list_copies(
        &self,
        mem: &dyn Memory,
        u: &Unity,
        obj: u64,
        parts: &ListParts,
    ) -> Result<Vec<u64>> {
        let items = parts.items(mem).unwrap_or_default();
        let is_ptr = pointer_test(mem)?;
        let version = parts.version_at.map(|v| v - obj);
        Ok(self
            .object_copies(mem, u, obj, version)?
            .into_iter()
            .filter(|&c| {
                c == obj
                    || u.il
                        .list_parts(mem, c)
                        .is_some_and(|p| same_elements(mem, &items, parts, &p, &is_ptr))
            })
            .collect())
    }
}

/// The rule "Every copy" writes by: of `targets` (copies of what holds `first`), those that
/// still hold what `first` holds now, as `read` gives it, so a copy holding something else
/// (a sibling of the same class) is left alone. `first` is always kept; None when it reads
/// as nothing.
pub(super) fn still_holding<T: PartialEq>(
    targets: &[u64],
    first: u64,
    read: impl Fn(u64) -> Option<T>,
) -> Option<Vec<u64>> {
    let old = read(first)?;
    Some(
        targets
            .iter()
            .copied()
            .filter(|&a| a == first || read(a).as_ref() == Some(&old))
            .collect(),
    )
}

/// Whether a value points into mapped memory.
pub(super) fn pointer_test(mem: &dyn Memory) -> Result<impl Fn(u64) -> bool> {
    let regions = mem
        .regions()
        .map_err(|e| Error::BadRequest(format!("reading the memory map: {e}")))?;
    Ok(move |v: u64| {
        let i = regions.partition_point(|r| r.start <= v);
        v != 0 && i > 0 && v < regions[i - 1].end
    })
}

/// Two objects' bytes alike: equal words, or words that are pointers in both. The first
/// 16 bytes (the class and the monitor) are not compared.
pub(super) fn same(a: &[u8], b: &[u8], is_ptr: &dyn Fn(u64) -> bool) -> bool {
    same_from(a, b, is_ptr, 16)
}

/// Two lists with the same elements (`items`, read from `a`'s), as `same` compares bytes.
pub(super) fn same_elements(
    mem: &dyn Memory,
    items: &[u8],
    a: &ListParts,
    b: &ListParts,
    is_ptr: &dyn Fn(u64) -> bool,
) -> bool {
    b.count == a.count
        && b.element == a.element
        && b.items(mem)
            .is_some_and(|x| same_from(items, &x, is_ptr, 0))
}

pub(super) fn same_from(a: &[u8], b: &[u8], is_ptr: &dyn Fn(u64) -> bool, start: usize) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let start = start.min(a.len());
    let (wa, ra) = a[start..].as_chunks::<8>();
    let (wb, rb) = b[start..].as_chunks::<8>();
    ra == rb
        && wa.iter().zip(wb).all(|(x, y)| {
            x == y || {
                let (x, y) = (u64::from_le_bytes(*x), u64::from_le_bytes(*y));
                is_ptr(x) && is_ptr(y)
            }
        })
}
