//! The scan engine: parallel first scans and in-place rescans over dense or sparse results.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use rayon::prelude::*;

use crate::maps::{Region, RegionFilter};
use crate::memory::Memory;
use crate::value::{Pattern, ValueType};
use crate::with_type;

mod kernel;
mod request;
mod results;

use kernel::*;
pub use request::*;
pub use results::*;

/// Chunk size for first scans. Chunk starts are region start + k × CHUNK, so they stay
/// aligned to every type size (regions are page-aligned).
pub const CHUNK: usize = 4 << 20;
/// Largest single read when rescanning a sparse list.
const MAX_SPAN: u64 = 64 << 10;
/// Progress weight of one sparse address, relative to one byte of a dense chunk.
const ADDR_WEIGHT: u64 = 64;

#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub cancel: AtomicBool,
}

impl Progress {
    pub(crate) fn start(&self, total: u64) {
        self.done.store(0, Relaxed);
        self.total.store(total, Relaxed);
        self.cancel.store(false, Relaxed);
    }

    pub fn fraction(&self) -> f64 {
        let total = self.total.load(Relaxed);
        if total == 0 {
            return 0.0;
        }
        (self.done.load(Relaxed) as f64 / total as f64).min(1.0)
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ScanError {
    /// Stopped by the user. After a rescan, the segments done so far are filtered.
    Cancelled,
    /// The results would not fit the memory budget.
    TooMany,
    Failed(String),
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("stopped"),
            Self::TooMany => f.write_str(
                "too many matches for the free memory; use a more specific value or an unknown-value scan",
            ),
            Self::Failed(m) => f.write_str(m),
        }
    }
}

fn step(ty: ValueType, aligned: bool) -> usize {
    if aligned { ty.size() } else { 1 }
}

/// Where values sit in memory: `size` bytes each, one at every `step` bytes from a chunk
/// start.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Layout {
    size: usize,
    step: usize,
}

impl Layout {
    fn new(ty: ValueType, size: usize, aligned: bool) -> Self {
        Self {
            size,
            step: step(ty, aligned),
        }
    }

    /// Positions in a chunk that owns `owned` bytes and has `len` readable bytes.
    fn positions(self, owned: usize, len: usize) -> usize {
        if len < self.size {
            return 0;
        }
        owned
            .div_ceil(self.step)
            .min((len - self.size) / self.step + 1)
    }
}

pub struct Ctx<'a> {
    pub mem: &'a dyn Memory,
    /// Scan threads; sized by `--workers`.
    pub pool: &'a rayon::ThreadPool,
    pub progress: &'a Progress,
    /// Bytes the results may use.
    pub budget: u64,
}

pub(crate) struct Chunk {
    pub(crate) base: u64,
    pub(crate) owned: usize,
    /// Owned bytes plus `size - 1` overlap, clamped to the region end, so values that
    /// straddle the chunk boundary in unaligned mode are still seen.
    len: usize,
}

pub(crate) fn chunks(
    regions: &[Region],
    filter: &RegionFilter,
    size: usize,
    (lo, hi): (u64, u64),
) -> Vec<Chunk> {
    let mut out = Vec::new();
    for r in regions.iter().filter(|r| r.matches(filter)) {
        // `lo` is step-aligned, so a clipped start keeps positions aligned.
        let (start, end) = (r.start.max(lo), r.end.min(hi));
        let mut base = start;
        while base < end {
            let owned = (end - base).min(CHUNK as u64) as usize;
            // Overlap may read past `hi` but not past the region.
            let len = (r.end - base).min((owned + size - 1) as u64) as usize;
            out.push(Chunk { base, owned, len });
            base += owned as u64;
        }
    }
    out
}

/// Bytes an unknown-value scan of `regions` would hold.
pub fn snapshot_cost(regions: &[Region], req: &Request) -> u64 {
    let lay = Layout::new(req.ty, req.size().unwrap_or(1), req.aligned);
    let range = req.range().unwrap_or((0, u64::MAX));
    chunks(regions, &req.regions, lay.size, range)
        .iter()
        .map(|c| (c.len + lay.positions(c.owned, c.len).div_ceil(64) * 8) as u64)
        .sum()
}

/// One type's test of a chunk in a first scan.
trait ChunkTest: Sync {
    /// `data`: the chunk as read, owned bytes plus the overlap of the largest type.
    fn run(&self, base: u64, owned: usize, data: &[u8], bits: &mut Vec<u64>) -> Option<Segment>;
}

struct Tester<'a, P> {
    lay: Layout,
    any: bool,
    /// memmem on the pattern's longest literal run, which starts this far into it.
    finder: Option<(memchr::memmem::Finder<'a>, usize)>,
    p: P,
}

impl<P: Fn(&[u8], &[u8]) -> bool + Sync + Copy> ChunkTest for Tester<'_, P> {
    fn run(&self, base: u64, owned: usize, data: &[u8], bits: &mut Vec<u64>) -> Option<Segment> {
        let (lay, any) = (self.lay, self.any);
        let data = &data[..data.len().min(owned + lay.size - 1)];
        let n = data.len();
        let npos = lay.positions(owned, n);
        bits.clear();
        bits.resize(npos.div_ceil(64), 0u64);
        let count = if let Some((f, lit)) = &self.finder {
            find_all(f, *lit, data, lay, npos, bits, self.p)
        } else {
            // Every position is a candidate; `filter` (and `any`) clear the tail.
            bits.fill(u64::MAX);
            if any {
                if !npos.is_multiple_of(64) {
                    *bits.last_mut().unwrap() = (1u64 << (npos % 64)) - 1;
                }
                npos as u64
            } else {
                filter(data, None, lay, npos, bits, None, self.p)
            }
        };
        if count == 0 {
            return None;
        }
        Some(
            if !any && sparse_cheaper(count, lay.size, n + bits.len() * 8) {
                to_sparse(base, lay, data, bits, count)
            } else {
                Segment::Dense {
                    base,
                    owned,
                    bytes: data.to_vec(),
                    bits: bits.clone(),
                    count,
                }
            },
        )
    }
}

/// Turns a predicate into a boxed `ChunkTest`: one indirect call per chunk, none per value.
struct Boxed<'a> {
    lay: Layout,
    any: bool,
    find: Option<&'a Pattern>,
}

impl<'a> Visit<'a> for Boxed<'a> {
    type Out = Box<dyn ChunkTest + 'a>;

    fn visit<P: Fn(&[u8], &[u8]) -> bool + Sync + Copy + 'a>(self, p: P) -> Self::Out {
        let finder = self.find.map(|pat| {
            let (a, b) = pat.longest_literal();
            (memchr::memmem::Finder::new(&pat.bytes[a..b]), a)
        });
        Box::new(Tester {
            lay: self.lay,
            any: self.any,
            finder,
            p,
        })
    }
}

/// Reads every chunk once and runs each test on it. Returns one segment list per test.
fn first_pass(
    ctx: &Ctx,
    chunks: &[Chunk],
    tests: &[Box<dyn ChunkTest + '_>],
) -> Result<Vec<Vec<Segment>>, ScanError> {
    let used = AtomicU64::new(0);
    let over = AtomicBool::new(false);
    let max_len = chunks.iter().map(|c| c.len).max().unwrap_or(0);

    let rows: Vec<Vec<Option<Segment>>> = ctx.pool.install(|| {
        chunks
            .par_iter()
            .map_init(
                || (vec![0u8; max_len], Vec::new()),
                |(buf, bits), c| {
                    if ctx.progress.cancelled() || over.load(Relaxed) {
                        return Vec::new();
                    }
                    let n = ctx.mem.read_at(c.base, &mut buf[..c.len]);
                    let row = tests
                        .iter()
                        .map(|t| {
                            let seg = t.run(c.base, c.owned, &buf[..n], bits)?;
                            let cost = seg.cost();
                            if used.fetch_add(cost, Relaxed) + cost > ctx.budget {
                                over.store(true, Relaxed);
                                return None;
                            }
                            Some(seg)
                        })
                        .collect();
                    ctx.progress.done.fetch_add(c.owned as u64, Relaxed);
                    row
                },
            )
            .collect()
    });

    if over.load(Relaxed) {
        return Err(ScanError::TooMany);
    }
    if ctx.progress.cancelled() {
        return Err(ScanError::Cancelled);
    }
    let mut out: Vec<Vec<Segment>> = (0..tests.len()).map(|_| Vec::new()).collect();
    for row in rows {
        for (i, seg) in row.into_iter().enumerate() {
            out[i].extend(seg);
        }
    }
    Ok(out)
}

struct Again<'a> {
    ctx: &'a Ctx<'a>,
    segs: &'a mut [Segment],
    lay: Layout,
    block: Option<bool>,
    /// Compare with these (first-scan) values instead of each segment's own.
    first: Option<&'a Results>,
}

impl<'a> Visit<'a> for Again<'_> {
    type Out = ();

    fn visit<P: Fn(&[u8], &[u8]) -> bool + Sync + Copy + 'a>(self, p: P) {
        let Self {
            ctx,
            segs,
            lay,
            block,
            first,
        } = self;
        let Layout { size, step } = lay;

        ctx.pool.install(|| {
            segs.par_iter_mut().for_each_init(
                || (vec![0u8; CHUNK + size.max(8)], Vec::new()),
                |(buf, scratch), seg| {
                    if ctx.progress.cancelled() {
                        return;
                    }
                    let work = seg.work();
                    match seg {
                        Segment::Dense {
                            base,
                            owned,
                            bytes,
                            bits,
                            count,
                        } => {
                            let mut n = ctx.mem.read_at(*base, &mut buf[..bytes.len()]);
                            let old: &[u8] = match first {
                                None => bytes,
                                // Dense segments keep their chunk base from the first scan.
                                Some(f) => match f.dense_bytes(*base) {
                                    Some(b) => b,
                                    None => {
                                        scratch.clear();
                                        scratch.extend_from_slice(bytes);
                                        for (w, &word) in bits.iter().enumerate() {
                                            let mut m = word;
                                            while m != 0 {
                                                let off =
                                                    (w * 64 + m.trailing_zeros() as usize) * step;
                                                if let Some(v) = f.lookup(*base + off as u64) {
                                                    scratch[off..off + size].copy_from_slice(v);
                                                }
                                                m &= m - 1;
                                            }
                                        }
                                        scratch
                                    }
                                },
                            };
                            n = n.min(old.len());
                            let npos = lay.positions(*owned, n);
                            *count = filter(&buf[..n], Some(&old[..n]), lay, npos, bits, block, p);
                            bytes.truncate(n);
                            bytes.copy_from_slice(&buf[..n]);
                            if sparse_cheaper(*count, size, bytes.len() + bits.len() * 8) {
                                *seg = to_sparse(*base, lay, bytes, bits, *count);
                            }
                        }
                        Segment::Sparse { addrs, vals } => {
                            let old = first.map(|f| {
                                scratch.clear();
                                for (k, &a) in addrs.iter().enumerate() {
                                    let v = f.lookup(a).unwrap_or(&vals[k * size..(k + 1) * size]);
                                    scratch.extend_from_slice(v);
                                }
                                scratch.as_slice()
                            });
                            rescan_sparse(ctx.mem, size, addrs, vals, old, buf, p);
                        }
                    }
                    ctx.progress.done.fetch_add(work, Relaxed);
                },
            );
        });
    }
}

/// Scans every scannable region of the target, for each of the request's types.
pub fn first_scan_set(ctx: &Ctx, req: &Request) -> Result<ScanSet, ScanError> {
    let fail = ScanError::Failed;
    let regions = ctx
        .mem
        .regions()
        .map_err(|e| fail(format!("reading the memory map: {e}")))?;
    let types = scan_types(req);
    if types.is_empty() {
        return Err(fail("the value fits none of the types".into()));
    }
    let size = if req.ty.variable() {
        req.size().map_err(fail)?
    } else {
        0
    };
    let layouts: Vec<_> = types
        .iter()
        .map(|&t| Layout::new(t, if t.variable() { size } else { t.size() }, req.aligned))
        .collect();
    let range = req.range().map_err(fail)?;
    let max_size = layouts.iter().map(|l| l.size).max().unwrap_or(1);
    let chunks = chunks(&regions, &req.regions, max_size, range);
    ctx.progress
        .start(chunks.iter().map(|c| c.owned as u64).sum());
    let rule = req.address_rule().map_err(fail)?;
    let pat = if req.ty.variable() {
        Some(req.pattern().map_err(fail)?)
    } else {
        None
    };
    let tests = types
        .iter()
        .zip(&layouts)
        .map(|(&t, &lay)| {
            let boxed = |find| Boxed {
                lay,
                any: req.op == Op::Any,
                find,
            };
            match &pat {
                Some(pat) => {
                    // memmem compares exact bytes, so case-insensitive text tests every
                    // position.
                    let fast = req.op == Op::Eq && !req.not && pat.fold == 0;
                    Ok(with_bytes(req.op, req.not, pat, boxed(fast.then_some(pat))))
                }
                None => with_type!(t, T => prepare::<T>(req).map(|q| with_pred(&q, boxed(None)))),
            }
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(fail)?;
    let segments = first_pass(ctx, &chunks, &tests)?;
    let parts = types
        .iter()
        .zip(&layouts)
        .zip(segments)
        .map(|((&t, &lay), mut segs)| {
            if let Some((m, r)) = rule {
                for seg in &mut segs {
                    keep_addresses(seg, lay, m, r);
                }
            }
            Results::new(t, lay.size, req.aligned, 1, segs)
        })
        .collect();
    Ok(ScanSet {
        ty: req.ty,
        aligned: req.aligned,
        scans: 1,
        parts,
    })
}

/// Filters every part of `set` in place. When cancelled, the segments done so far are
/// filtered and the rest are unchanged; the results stay consistent either way.
/// `base`: the scan to compare relative searches with (the first scan or a saved one)
/// instead of each part's previous values.
pub fn rescan_set(
    ctx: &Ctx,
    req: &Request,
    set: &mut ScanSet,
    base: Option<&ScanSet>,
) -> Result<(), ScanError> {
    let base = base.filter(|_| req.op.relative());
    ctx.progress.start(
        set.parts
            .iter()
            .flat_map(|p| &p.segments)
            .map(Segment::work)
            .sum(),
    );
    let mut err = None;
    for part in &mut set.parts {
        if ctx.progress.cancelled() {
            break;
        }
        let r = Request {
            ty: part.ty,
            ..req.clone()
        };
        let b = base.and_then(|b| b.parts.iter().find(|p| p.ty == part.ty));
        if let Err(e) = rescan_part(ctx, &r, part, b) {
            if set.ty == ValueType::All {
                // The value does not fit this type (e.g. 1.5 for integers): drop it.
                part.clear();
            } else {
                err = Some(e);
            }
        }
    }
    set.scans += 1;
    if let Some(e) = err {
        return Err(ScanError::Failed(e));
    }
    if ctx.progress.cancelled() {
        return Err(ScanError::Cancelled);
    }
    Ok(())
}

fn rescan_part(
    ctx: &Ctx,
    req: &Request,
    results: &mut Results,
    first: Option<&Results>,
) -> Result<(), String> {
    let mut segs = std::mem::take(&mut results.segments);
    let block = match req.op {
        Op::Unchanged => Some(!req.not),
        Op::Changed => Some(req.not),
        _ => None,
    };
    let again = Again {
        ctx,
        segs: &mut segs,
        lay: results.layout(),
        block,
        first,
    };
    let prepared = if req.ty.variable() {
        // Relative ops compare raw bytes and take no value.
        let pat = if req.op.relative() {
            Ok(Pattern::default())
        } else {
            req.pattern()
        };
        pat.map(|pat| with_bytes(req.op, req.not, &pat, again))
    } else {
        with_type!(req.ty, T => prepare::<T>(req).map(|q| with_pred(&q, again)))
    };
    *results = Results::new(
        results.ty,
        results.size,
        results.aligned,
        results.scans + 1,
        segs,
    );
    prepared
}

#[cfg(test)]
mod tests;
