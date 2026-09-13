//! Pointer scans (Cheat Engine's "pointer scan for this address"): a map of every pointer
//! in writable memory, then a walk backwards from an address to static bases inside
//! module images.
//!
//! Before walking, every map entry gets its distance from a static base (the fewest
//! pointer hops from a module image to it). The walk only follows entries that can still
//! reach a static base within the depth left, so it never explores the dead ends that make
//! a plain backwards walk explode on a large heap: its work grows with the paths found.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use rayon::prelude::*;
use serde::Deserialize;

use crate::location::{Base, Location, Modules};
use crate::maps::{RegionFilter, Tri};
use crate::scan::{CHUNK, Ctx, ScanError, chunks};

pub const MAX_DEPTH: u32 = 10;
pub const MAX_RESULTS: usize = 1_000_000;
pub const MAX_OFFSET: u64 = 1 << 20;
/// Bytes per map entry at the peak, while sorting: address and value (8 each), a
/// (value, index) pair being sorted (16), and its place in value order (4).
pub const ENTRY_COST: u64 = 36;
const UNREACHED: u8 = u8::MAX;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Options {
    /// Most offsets in a path.
    pub max_depth: u32,
    /// Largest offset added after a pointer.
    pub max_offset: u64,
    pub max_results: usize,
    /// Only paths that start in this module.
    pub module: Option<String>,
    /// Also offsets down to -max_offset.
    pub negative: bool,
    /// Only offsets that are multiples of 4.
    pub aligned: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_depth: 5,
            max_offset: 0x1000,
            max_results: 100_000,
            module: None,
            negative: false,
            aligned: true,
        }
    }
}

impl Options {
    pub fn check(&self) -> Result<(), String> {
        if !(1..=MAX_DEPTH).contains(&self.max_depth) {
            return Err(format!("the depth must be 1 to {MAX_DEPTH}"));
        }
        if !(1..=MAX_OFFSET).contains(&self.max_offset) {
            return Err(format!("the largest offset must be 1 to 0x{MAX_OFFSET:x}"));
        }
        if !(1..=MAX_RESULTS).contains(&self.max_results) {
            return Err(format!("the result limit must be 1 to {MAX_RESULTS}"));
        }
        Ok(())
    }
}

/// Every pointer-sized, pointer-aligned value in writable memory that points into a
/// readable region.
pub struct PointerMap {
    /// Where each pointer is, ascending.
    addrs: Vec<u64>,
    /// The pointer stored there.
    values: Vec<u64>,
    /// Indices into `addrs`, by ascending value.
    by_value: Vec<u32>,
}

impl PointerMap {
    pub fn len(&self) -> usize {
        self.addrs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.addrs.is_empty()
    }

    /// Entries whose value is in `lo..=hi`, as indices into `addrs`.
    fn pointing_into(&self, lo: u64, hi: u64) -> impl Iterator<Item = usize> + '_ {
        let start = self
            .by_value
            .partition_point(|&i| self.values[i as usize] < lo);
        self.by_value[start..]
            .iter()
            .map(|&i| i as usize)
            .take_while(move |&i| self.values[i] <= hi)
    }
}

/// Which step a pointer scan is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Map,
    Paths,
    Rescan,
}

/// What a rescan keeps: paths that lead to this address, or to this value.
pub enum Want {
    Address(u64),
    /// The value's bytes, compared exactly.
    Value(usize, Vec<u8>),
}

/// Which of `paths` still lead to what is wanted, resolved now; None when stopped.
pub fn rescan(ctx: &Ctx, modules: &Modules, paths: &[Location], want: &Want) -> Option<Vec<bool>> {
    ctx.progress.done.store(0, Relaxed);
    ctx.progress.total.store(paths.len() as u64, Relaxed);
    let keep = ctx.pool.install(|| {
        paths
            .par_iter()
            .map_init(Vec::new, |buf, l| {
                if ctx.progress.cancel.load(Relaxed) {
                    return false;
                }
                ctx.progress.done.fetch_add(1, Relaxed);
                let Some(a) = l.resolve(ctx.mem, modules) else {
                    return false;
                };
                match want {
                    Want::Address(w) => a == *w,
                    Want::Value(size, bytes) => {
                        buf.resize(*size, 0);
                        ctx.mem.read_at(a, buf) == *size && buf == bytes
                    }
                }
            })
            .collect()
    });
    (!ctx.progress.cancel.load(Relaxed)).then_some(keep)
}

/// Which of `paths` lead to `address` every time they are resolved, about once a second
/// for `run`. Progress is the time passed; a stop keeps what was filtered until then.
pub fn check_stable(
    ctx: &Ctx,
    modules: &Modules,
    paths: &[Location],
    address: u64,
    run: Duration,
) -> Vec<bool> {
    let started = Instant::now();
    let total = run.as_millis() as u64;
    ctx.progress.done.store(0, Relaxed);
    ctx.progress.total.store(total, Relaxed);
    let mut keep = vec![true; paths.len()];
    let mut pass = 0;
    loop {
        ctx.pool.install(|| {
            keep.par_iter_mut().zip(paths).for_each(|(k, l)| {
                if *k
                    && !ctx.progress.cancel.load(Relaxed)
                    && l.resolve(ctx.mem, modules) != Some(address)
                {
                    *k = false;
                }
            })
        });
        if ctx.progress.cancel.load(Relaxed) || started.elapsed() >= run {
            break;
        }
        pass += 1;
        // Capped at `run`, so the last pass happens when the time is up.
        let next = Duration::from_secs(pass).min(run);
        while started.elapsed() < next && !ctx.progress.cancel.load(Relaxed) {
            let elapsed = started.elapsed();
            ctx.progress.done.store(elapsed.as_millis() as u64, Relaxed);
            std::thread::sleep((next - elapsed).min(Duration::from_millis(50)));
        }
    }
    ctx.progress.done.store(total, Relaxed);
    keep
}

pub struct Found {
    /// Sorted: fewest offsets first.
    pub paths: Vec<Location>,
    /// Stopped at `max_results`.
    pub truncated: bool,
    /// Stopped by the user; `paths` holds what was found until then.
    pub stopped: bool,
    /// Pointers in the map.
    pub entries: u64,
}

/// Builds the pointer map. `ctx.budget` caps its size.
pub fn build_map(ctx: &Ctx, ptr_size: usize) -> Result<PointerMap, ScanError> {
    let regions = ctx
        .mem
        .regions()
        .map_err(|e| ScanError::Failed(format!("reading the memory map: {e}")))?;
    // Where a pointer may point: any readable region (code and read-only data too).
    let anywhere = RegionFilter {
        writable: Tri::Any,
        executable: Tri::Any,
        copy_on_write: Tri::Any,
    };
    let mut targets: Vec<(u64, u64)> = Vec::new();
    for r in regions.iter().filter(|r| r.matches(&anywhere)) {
        match targets.last_mut() {
            Some(last) if last.1 >= r.start => last.1 = last.1.max(r.end),
            _ => targets.push((r.start, r.end)),
        }
    }
    let (Some(&(lo, _)), Some(&(_, hi))) = (targets.first(), targets.last()) else {
        return Err(ScanError::Failed(
            "the process has no readable memory".into(),
        ));
    };

    let list = chunks(&regions, &RegionFilter::default(), ptr_size, (0, u64::MAX));
    ctx.progress
        .total
        .store(list.iter().map(|c| c.owned as u64).sum(), Relaxed);
    let count = AtomicUsize::new(0);
    let over = AtomicBool::new(false);
    let cancelled = || ctx.progress.cancel.load(Relaxed);

    let rows: Vec<Vec<(u64, u64)>> = ctx.pool.install(|| {
        list.par_iter()
            .map_init(
                || vec![0u8; CHUNK],
                |buf, c| {
                    if cancelled() || over.load(Relaxed) {
                        return Vec::new();
                    }
                    let n = ctx.mem.read_at(c.base, &mut buf[..c.owned]);
                    let mut out = Vec::new();
                    // Chunk bases are region starts plus multiples of CHUNK: pointer-aligned.
                    for (i, w) in buf[..n].chunks_exact(ptr_size).enumerate() {
                        let v = match *w {
                            [a, b, c, d] => u32::from_le_bytes([a, b, c, d]) as u64,
                            _ => u64::from_le_bytes(w.try_into().expect("8 bytes")),
                        };
                        if v < lo || v >= hi {
                            continue;
                        }
                        let k = targets.partition_point(|t| t.1 <= v);
                        if k < targets.len() && targets[k].0 <= v {
                            out.push((c.base + (i * ptr_size) as u64, v));
                        }
                    }
                    let total = count.fetch_add(out.len(), Relaxed) + out.len();
                    if total as u64 * ENTRY_COST > ctx.budget {
                        over.store(true, Relaxed);
                    }
                    ctx.progress.done.fetch_add(c.owned as u64, Relaxed);
                    out
                },
            )
            .collect()
    });
    if cancelled() {
        return Err(ScanError::Cancelled);
    }
    let n = count.load(Relaxed);
    if over.load(Relaxed) || n > u32::MAX as usize {
        return Err(ScanError::Failed(format!(
            "the pointer map does not fit in free memory (over {} million pointers, {} MB)",
            n / 1_000_000,
            (n as u64 * ENTRY_COST) >> 20
        )));
    }
    let mut addrs = Vec::with_capacity(n);
    let mut values = Vec::with_capacity(n);
    // Each row is freed as it is copied, so the peak stays near one map.
    for row in rows {
        for (a, v) in row {
            addrs.push(a);
            values.push(v);
        }
    }
    // Sorting pairs keeps the sort's memory access sequential; sorting indices by a
    // looked-up key jumps around the whole map on every comparison.
    let mut order: Vec<(u64, u32)> = values
        .iter()
        .enumerate()
        .map(|(i, &v)| (v, i as u32))
        .collect();
    ctx.pool.install(|| order.par_sort_unstable());
    let by_value = order.into_iter().map(|(_, i)| i).collect();
    Ok(PointerMap {
        addrs,
        values,
        by_value,
    })
}

/// Module images a path may start in: (start, end, name), by start.
fn bases(modules: &Modules, only: Option<&str>) -> Vec<(u64, u64, String)> {
    modules
        .list
        .iter()
        .zip(&modules.image)
        .filter(|(m, img)| **img && only.is_none_or(|n| m.name.eq_ignore_ascii_case(n)))
        .map(|(m, _)| (m.start, m.end, m.name.clone()))
        .collect()
}

/// Each entry's fewest hops from a static base (0: it lies in a module image), or
/// UNREACHED when that is more than `max_depth - 1`.
fn distances(map: &PointerMap, bases: &[(u64, u64, String)], o: &Options) -> Vec<u8> {
    let n = map.len();
    let mut dist = vec![UNREACHED; n];
    let mut ranges: Vec<(u64, u64)> = Vec::new();
    for &(s, e, _) in bases {
        match ranges.last_mut() {
            Some(last) if last.1 >= s => last.1 = last.1.max(e),
            _ => ranges.push((s, e)),
        }
    }
    let mut r = 0;
    for (i, &a) in map.addrs.iter().enumerate() {
        while r < ranges.len() && ranges[r].1 <= a {
            r += 1;
        }
        if r < ranges.len() && ranges[r].0 <= a {
            dist[i] = 0;
        }
    }

    // A pointer at distance k with value v reaches every entry in [v - neg, v + max_offset]
    // in one more hop. Collect those windows (in address order, which reads the map
    // sequentially), sort and merge them, and mark each merged window in one sweep.
    let below = if o.negative { o.max_offset } else { 0 };
    for k in 0..o.max_depth.saturating_sub(1).min(UNREACHED as u32 - 1) as u8 {
        let mut windows: Vec<(u64, u64)> = (0..n)
            .into_par_iter()
            .filter_map(|i| {
                let v = map.values[i];
                // Pointers sit at 4-aligned addresses, so a multiple-of-4 offset needs a
                // multiple-of-4 value.
                (dist[i] == k && !(o.aligned && !v.is_multiple_of(4)))
                    .then(|| (v.saturating_sub(below), v.saturating_add(o.max_offset)))
            })
            .collect();
        windows.par_sort_unstable();
        let (mut j, mut changed) = (0, false);
        let mut it = windows.into_iter().peekable();
        while let Some((lo, mut hi)) = it.next() {
            while let Some(&(l, h)) = it.peek() {
                if l > hi.saturating_add(1) {
                    break;
                }
                hi = hi.max(h);
                it.next();
            }
            j += map.addrs[j..].partition_point(|&a| a < lo);
            while j < n && map.addrs[j] <= hi {
                if dist[j] == UNREACHED {
                    dist[j] = k + 1;
                    changed = true;
                }
                j += 1;
            }
        }
        if !changed {
            break;
        }
    }
    dist
}

struct Walk<'a> {
    map: &'a PointerMap,
    dist: &'a [u8],
    bases: &'a [(u64, u64, String)],
    o: &'a Options,
    found: AtomicUsize,
    cancel: &'a AtomicBool,
}

impl Walk<'_> {
    fn done(&self) -> bool {
        self.cancel.load(Relaxed) || self.found.load(Relaxed) >= self.o.max_results
    }

    /// Pointers to `a` or a little below it (above too with negative offsets) that can
    /// still reach a static base within `depth` offsets: (entry, offset). `level` counts
    /// the path's offsets once this one is added.
    fn parents(&self, a: u64, level: u32, depth: u32) -> impl Iterator<Item = (usize, i64)> + '_ {
        let lo = a.saturating_sub(self.o.max_offset);
        let hi = if self.o.negative {
            a.saturating_add(self.o.max_offset)
        } else {
            a
        };
        self.map.pointing_into(lo, hi).filter_map(move |i| {
            let off = a.wrapping_sub(self.map.values[i]) as i64;
            let d = self.dist[i];
            (d != UNREACHED && level + d as u32 <= depth && !(self.o.aligned && off % 4 != 0))
                .then_some((i, off))
        })
    }

    /// Paths of exactly `depth` offsets through `a`. `offs`: the offsets from the target
    /// back to `a`, nearest the target first.
    fn visit(&self, a: u64, offs: &mut Vec<i64>, depth: u32, out: &mut Vec<Location>) {
        let level = offs.len() as u32 + 1;
        for (i, off) in self.parents(a, level, depth) {
            if self.done() {
                return;
            }
            offs.push(off);
            self.step(i, offs, depth, out);
            offs.pop();
        }
    }

    /// Entry `i` was reached with `offs`: a path when it is a static base at the depth
    /// being searched; shorter paths through a base were found by an earlier depth.
    fn step(&self, i: usize, offs: &mut Vec<i64>, depth: u32, out: &mut Vec<Location>) {
        match (self.dist[i], offs.len() as u32 == depth) {
            (0, true) => self.emit(self.map.addrs[i], offs, out),
            (0, false) | (_, true) => {}
            _ => self.visit(self.map.addrs[i], offs, depth, out),
        }
    }

    fn emit(&self, at: u64, offs: &[i64], out: &mut Vec<Location>) {
        let k = self.bases.partition_point(|b| b.0 <= at);
        let Some((start, _, name)) = self.bases[..k].iter().rev().find(|b| at < b.1) else {
            return;
        };
        if self.found.fetch_add(1, Relaxed) >= self.o.max_results {
            return;
        }
        out.push(Location {
            base: Base::Module {
                name: name.clone(),
                offset: at - start,
            },
            offsets: offs.iter().rev().copied().collect(),
        });
    }
}

/// Finds paths from a static base to `target`. The map is freed before returning.
pub fn scan(
    ctx: &Ctx,
    modules: &Modules,
    target: u64,
    o: &Options,
    phase: &dyn Fn(Phase),
) -> Result<Found, ScanError> {
    phase(Phase::Map);
    let map = build_map(ctx, modules.ptr_size)?;
    let bases = bases(modules, o.module.as_deref());
    let dist = ctx.pool.install(|| distances(&map, &bases, o));

    phase(Phase::Paths);
    let walk = Walk {
        map: &map,
        dist: &dist,
        bases: &bases,
        o,
        found: AtomicUsize::new(0),
        cancel: &ctx.progress.cancel,
    };
    // Depth by depth, so a result limit keeps the shortest paths. Each depth repeats the
    // walk of the ones before, which is cheap: the walk only visits nodes on some path.
    ctx.progress.done.store(0, Relaxed);
    ctx.progress.total.store(o.max_depth as u64, Relaxed);
    let found = Mutex::new(Vec::new());
    for depth in 1..=o.max_depth {
        let first: Vec<(usize, i64)> = walk.parents(target, 1, depth).collect();
        ctx.pool.install(|| {
            first.par_iter().for_each(|&(i, off)| {
                if walk.done() {
                    return;
                }
                let mut out = Vec::new();
                walk.step(i, &mut vec![off], depth, &mut out);
                found.lock().unwrap_or_else(|e| e.into_inner()).extend(out);
            })
        });
        ctx.progress.done.store(depth as u64, Relaxed);
        if walk.done() {
            break;
        }
    }
    let mut paths = found.into_inner().unwrap_or_else(|e| e.into_inner());
    ctx.pool.install(|| {
        paths.par_sort_unstable_by(|a, b| (a.offsets.len(), a).cmp(&(b.offsets.len(), b)))
    });
    Ok(Found {
        truncated: walk.found.load(Relaxed) >= o.max_results,
        stopped: ctx.progress.cancel.load(Relaxed),
        entries: map.len() as u64,
        paths,
    })
}

#[cfg(test)]
mod tests;
