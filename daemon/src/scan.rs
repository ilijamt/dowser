//! The scan engine: parallel first scans and in-place rescans over dense or sparse results.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::maps::Region;
use crate::memory::Memory;
use crate::value::{Num, ValueType};
use crate::with_type;

/// Chunk size for first scans. Chunk starts are region start + k × CHUNK, so they stay
/// aligned to every type size (regions are page-aligned).
pub const CHUNK: usize = 4 << 20;
/// Largest single read when rescanning a sparse list.
const MAX_SPAN: u64 = 64 << 10;
/// Progress weight of one sparse address, relative to one byte of a dense chunk.
const ADDR_WEIGHT: u64 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Eq,
    Ne,
    Gt,
    Lt,
    Range,
    Any,
    Changed,
    Unchanged,
    Increased,
    Decreased,
    IncreasedBy,
    DecreasedBy,
}

impl Op {
    /// Compares with the previous scan, so it cannot be a first scan.
    pub fn relative(self) -> bool {
        matches!(
            self,
            Op::Changed
                | Op::Unchanged
                | Op::Increased
                | Op::Decreased
                | Op::IncreasedBy
                | Op::DecreasedBy
        )
    }

    fn needs_value(self) -> bool {
        matches!(
            self,
            Op::Eq | Op::Ne | Op::Gt | Op::Lt | Op::Range | Op::IncreasedBy | Op::DecreasedBy
        )
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Request {
    #[serde(rename = "type")]
    pub ty: ValueType,
    pub op: Op,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub value2: String,
    #[serde(default = "yes")]
    pub aligned: bool,
    /// Inverts a value search (Cheat Engine's "Not").
    #[serde(default)]
    pub not: bool,
    /// First scan only: limit to addresses in [start, end), hex.
    #[serde(default)]
    pub start: Option<String>,
    #[serde(default)]
    pub end: Option<String>,
}

fn yes() -> bool {
    true
}

fn parse_addr(s: &str) -> Result<u64, String> {
    let t = s.trim();
    let hex = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    u64::from_str_radix(hex, 16).map_err(|_| format!("{t:?} is not a hex address"))
}

impl Request {
    /// The address range of a first scan; the start is rounded up to the step.
    fn range(&self) -> Result<(u64, u64), String> {
        let opt = |s: &Option<String>| match s.as_deref().map(str::trim) {
            None | Some("") => Ok(None),
            Some(v) => parse_addr(v).map(Some),
        };
        let start = opt(&self.start)?.unwrap_or(0);
        let end = opt(&self.end)?.unwrap_or(u64::MAX);
        if start >= end {
            return Err("the start address must be below the stop address".into());
        }
        Ok((
            start.next_multiple_of(step(self.ty, self.aligned) as u64),
            end,
        ))
    }
}

struct Query<T> {
    op: Op,
    not: bool,
    v: T,
    v2: T,
    t: T,
}

fn prepare<T: Num>(req: &Request) -> Result<Query<T>, String> {
    let zero = T::load(&[0; 8]);
    if req.not && req.op == Op::Any {
        return Err("\"not\" cannot be combined with an unknown-value scan".into());
    }
    let mut q = Query {
        op: req.op,
        not: req.not,
        v: zero,
        v2: zero,
        t: zero,
    };
    if req.op.needs_value() {
        if req.value.trim().is_empty() {
            return Err("a value is required for this search".into());
        }
        (q.v, q.t) = T::parse(&req.value)?;
    }
    if req.op == Op::Range {
        if req.value2.trim().is_empty() {
            return Err("a second value is required for a range".into());
        }
        let (v2, t2) = T::parse(&req.value2)?;
        if t2 > q.t {
            q.t = t2;
        }
        // Either order is accepted.
        (q.v, q.v2) = if v2 < q.v { (v2, q.v) } else { (q.v, v2) };
    }
    Ok(q)
}

/// Checks a request against the current results before a scan starts.
pub fn check(req: &Request, prev: Option<&Results>) -> Result<(), String> {
    with_type!(req.ty, T => prepare::<T>(req).map(|_| ()))?;
    req.range()?;
    match prev {
        None if req.op.relative() => {
            Err("this search compares with a previous scan; run a first scan".into())
        }
        None => Ok(()),
        Some(_) if req.op == Op::Any => {
            Err("an unknown-value scan is only possible as a first scan; reset first".into())
        }
        Some(r) if r.ty != req.ty => {
            Err("the type is fixed after the first scan; reset to change it".into())
        }
        Some(r) if r.aligned != req.aligned => {
            Err("alignment is fixed after the first scan; reset to change it".into())
        }
        Some(_) => Ok(()),
    }
}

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

/// A chunk's worth of results.
pub enum Segment {
    /// The chunk's bytes plus a candidate bitmap, 1 bit per step position.
    Dense {
        base: u64,
        owned: usize,
        bytes: Vec<u8>,
        bits: Vec<u64>,
        count: u64,
    },
    /// Matching addresses and their value bytes.
    Sparse { addrs: Vec<u64>, vals: Vec<u8> },
}

impl Segment {
    fn count(&self) -> u64 {
        match self {
            Self::Dense { count, .. } => *count,
            Self::Sparse { addrs, .. } => addrs.len() as u64,
        }
    }

    fn cost(&self) -> u64 {
        match self {
            Self::Dense { bytes, bits, .. } => (bytes.len() + bits.len() * 8) as u64,
            Self::Sparse { addrs, vals } => (addrs.len() * 8 + vals.len()) as u64,
        }
    }

    fn work(&self) -> u64 {
        match self {
            Self::Dense { bytes, .. } => bytes.len() as u64,
            Self::Sparse { addrs, .. } => addrs.len() as u64 * ADDR_WEIGHT,
        }
    }
}

pub struct Results {
    pub ty: ValueType,
    pub aligned: bool,
    pub scans: u32,
    segments: Vec<Segment>,
    /// Cumulative match count at the end of each segment.
    prefix: Vec<u64>,
}

impl Results {
    fn new(ty: ValueType, aligned: bool, scans: u32, segments: Vec<Segment>) -> Self {
        let segments: Vec<_> = segments.into_iter().filter(|s| s.count() > 0).collect();
        let mut total = 0;
        let prefix = segments
            .iter()
            .map(|s| {
                total += s.count();
                total
            })
            .collect();
        Self {
            ty,
            aligned,
            scans,
            segments,
            prefix,
        }
    }

    pub fn count(&self) -> u64 {
        self.prefix.last().copied().unwrap_or(0)
    }

    /// Bytes held by the results.
    pub fn cost(&self) -> u64 {
        self.segments.iter().map(Segment::cost).sum()
    }

    fn step(&self) -> usize {
        step(self.ty, self.aligned)
    }

    /// Up to `limit` matches from `offset`: address and value bytes from the last scan.
    pub fn page(&self, offset: u64, limit: usize) -> Vec<(u64, Vec<u8>)> {
        let (size, step) = (self.ty.size(), self.step());
        let mut out = Vec::with_capacity(limit.min(1024));
        let mut si = self.prefix.partition_point(|&end| end <= offset);
        let mut skip = offset - if si == 0 { 0 } else { self.prefix[si - 1] };
        while out.len() < limit && si < self.segments.len() {
            match &self.segments[si] {
                Segment::Sparse { addrs, vals } => {
                    for k in skip as usize..addrs.len() {
                        if out.len() == limit {
                            break;
                        }
                        out.push((addrs[k], vals[k * size..(k + 1) * size].to_vec()));
                    }
                }
                Segment::Dense {
                    base, bytes, bits, ..
                } => {
                    for (w, &word) in bits.iter().enumerate() {
                        let ones = word.count_ones() as u64;
                        if skip >= ones {
                            skip -= ones;
                            continue;
                        }
                        let mut m = word;
                        for _ in 0..skip {
                            m &= m - 1;
                        }
                        skip = 0;
                        while m != 0 && out.len() < limit {
                            let off = (w * 64 + m.trailing_zeros() as usize) * step;
                            out.push((base + off as u64, bytes[off..off + size].to_vec()));
                            m &= m - 1;
                        }
                        if out.len() == limit {
                            break;
                        }
                    }
                }
            }
            si += 1;
            skip = 0;
        }
        out
    }
}

fn step(ty: ValueType, aligned: bool) -> usize {
    if aligned { ty.size() } else { 1 }
}

/// Number of step positions in a chunk that own `owned` bytes and have `len` readable bytes.
fn positions(owned: usize, len: usize, step: usize, size: usize) -> usize {
    if len < size {
        return 0;
    }
    owned.div_ceil(step).min((len - size) / step + 1)
}

pub struct Ctx<'a> {
    pub mem: &'a dyn Memory,
    /// Scan threads; sized by `--workers`.
    pub pool: &'a rayon::ThreadPool,
    pub progress: &'a Progress,
    /// Bytes the results may use.
    pub budget: u64,
}

struct Chunk {
    base: u64,
    owned: usize,
    /// Owned bytes plus `size - 1` overlap, clamped to the region end, so values that
    /// straddle the chunk boundary in unaligned mode are still seen.
    len: usize,
}

fn chunks(regions: &[Region], size: usize, (lo, hi): (u64, u64)) -> Vec<Chunk> {
    let mut out = Vec::new();
    for r in regions.iter().filter(|r| r.scannable()) {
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
    let (size, step) = (req.ty.size(), step(req.ty, req.aligned));
    let range = req.range().unwrap_or((0, u64::MAX));
    chunks(regions, size, range)
        .iter()
        .map(|c| (c.len + positions(c.owned, c.len, step, size).div_ceil(64) * 8) as u64)
        .sum()
}

/// A predicate over (current, previous) for one op, instantiated per closure type so the
/// hot loops have no indirect call per value.
trait Visit<T: Num> {
    type Out;
    fn visit<P: Fn(T, T) -> bool + Sync + Copy>(self, p: P) -> Self::Out;
}

struct Not<V>(V);

impl<T: Num, V: Visit<T>> Visit<T> for Not<V> {
    type Out = V::Out;
    fn visit<P: Fn(T, T) -> bool + Sync + Copy>(self, p: P) -> Self::Out {
        self.0.visit(move |c, o| !p(c, o))
    }
}

fn with_pred<T: Num, V: Visit<T>>(q: &Query<T>, v: V) -> V::Out {
    if q.not {
        with_op(q, Not(v))
    } else {
        with_op(q, v)
    }
}

fn with_op<T: Num, V: Visit<T>>(q: &Query<T>, v: V) -> V::Out {
    let (a, b, t) = (q.v, q.v2, q.t);
    match q.op {
        Op::Eq => v.visit(move |c: T, _| c.near(a, t)),
        Op::Ne => v.visit(move |c: T, _| !c.near(a, t)),
        Op::Gt => v.visit(move |c: T, _| c.above(a, t)),
        Op::Lt => v.visit(move |c: T, _| c.below(a, t)),
        Op::Range => v.visit(move |c: T, _| c.within(a, b, t)),
        Op::Any => v.visit(|_, _| true),
        Op::Changed => v.visit(|c: T, o| !c.same(o)),
        Op::Unchanged => v.visit(|c: T, o| c.same(o)),
        Op::Increased => v.visit(|c: T, o| c > o),
        Op::Decreased => v.visit(|c: T, o| c < o),
        // Integers: wrapping subtraction, exact for every width and signedness.
        Op::IncreasedBy => v.visit(move |c: T, o| c.sub(o).near(a, t)),
        Op::DecreasedBy => v.visit(move |c: T, o| o.sub(c).near(a, t)),
    }
}

/// Evaluates the candidate positions (bits of `inb`, or all when None) of a chunk and
/// writes the survivors into `out`, which must be zeroed. Returns the survivor count.
///
/// `block`: for `unchanged` (Some(true)) and `changed` (Some(false)), a run of 64
/// positions whose bytes did not change is decided without looking at each value.
#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn filter<T: Num, P: Fn(T, T) -> bool>(
    cur: &[u8],
    old: Option<&[u8]>,
    step: usize,
    npos: usize,
    inb: Option<&[u64]>,
    out: &mut [u64],
    block: Option<bool>,
    p: P,
) -> u64 {
    let mut count = 0u64;
    for w in 0..npos.div_ceil(64) {
        let first = w * 64;
        let valid = if first + 64 <= npos {
            u64::MAX
        } else {
            (1u64 << (npos - first)) - 1
        };
        let mut m = inb.map_or(u64::MAX, |b| b[w]) & valid;
        if m == 0 {
            continue;
        }
        if let (Some(old), Some(keep)) = (old, block) {
            let lo = (first + m.trailing_zeros() as usize) * step;
            let hi = (first + 63 - m.leading_zeros() as usize) * step + T::SIZE;
            if cur[lo..hi] == old[lo..hi] {
                let r = if keep { m } else { 0 };
                out[w] = r;
                count += r.count_ones() as u64;
                continue;
            }
        }
        let mut r = 0u64;
        if m == u64::MAX {
            for b in 0..64 {
                let off = (first + b) * step;
                let c = T::load(&cur[off..]);
                let o = old.map_or(c, |o| T::load(&o[off..]));
                r |= (p(c, o) as u64) << b;
            }
        } else {
            while m != 0 {
                let b = m.trailing_zeros() as usize;
                let off = (first + b) * step;
                let c = T::load(&cur[off..]);
                let o = old.map_or(c, |o| T::load(&o[off..]));
                r |= (p(c, o) as u64) << b;
                m &= m - 1;
            }
        }
        out[w] = r;
        count += r.count_ones() as u64;
    }
    count
}

fn to_sparse(
    base: u64,
    step: usize,
    size: usize,
    bytes: &[u8],
    bits: &[u64],
    count: u64,
) -> Segment {
    let mut addrs = Vec::with_capacity(count as usize);
    let mut vals = Vec::with_capacity(count as usize * size);
    for (w, &word) in bits.iter().enumerate() {
        let mut m = word;
        while m != 0 {
            let off = (w * 64 + m.trailing_zeros() as usize) * step;
            addrs.push(base + off as u64);
            vals.extend_from_slice(&bytes[off..off + size]);
            m &= m - 1;
        }
    }
    Segment::Sparse { addrs, vals }
}

fn sparse_cheaper(count: u64, size: usize, dense_cost: usize) -> bool {
    count * (8 + size as u64) < dense_cost as u64
}

struct First<'a> {
    ctx: &'a Ctx<'a>,
    chunks: &'a [Chunk],
    step: usize,
    any: bool,
}

impl<T: Num> Visit<T> for First<'_> {
    type Out = Result<Vec<Segment>, ScanError>;

    fn visit<P: Fn(T, T) -> bool + Sync + Copy>(self, p: P) -> Self::Out {
        let Self {
            ctx,
            chunks,
            step,
            any,
        } = self;
        let size = T::SIZE;
        let used = AtomicU64::new(0);
        let over = AtomicBool::new(false);
        let max_len = chunks.iter().map(|c| c.len).max().unwrap_or(0);

        let segments: Vec<Option<Segment>> = ctx.pool.install(|| {
            chunks
                .par_iter()
                .map_init(
                    || (vec![0u8; max_len], Vec::new()),
                    |(buf, bits), c| {
                        if ctx.progress.cancelled() || over.load(Relaxed) {
                            return None;
                        }
                        let n = ctx.mem.read_at(c.base, &mut buf[..c.len]);
                        let npos = positions(c.owned, n, step, size);
                        bits.clear();
                        bits.resize(npos.div_ceil(64), 0u64);
                        let count = if any {
                            bits.fill(u64::MAX);
                            if !npos.is_multiple_of(64) {
                                *bits.last_mut().unwrap() = (1u64 << (npos % 64)) - 1;
                            }
                            npos as u64
                        } else {
                            filter::<T, P>(&buf[..n], None, step, npos, None, bits, None, p)
                        };
                        ctx.progress.done.fetch_add(c.owned as u64, Relaxed);
                        if count == 0 {
                            return None;
                        }
                        let dense_cost = n + bits.len() * 8;
                        let seg = if !any && sparse_cheaper(count, size, dense_cost) {
                            to_sparse(c.base, step, size, &buf[..n], bits, count)
                        } else {
                            Segment::Dense {
                                base: c.base,
                                owned: c.owned,
                                bytes: buf[..n].to_vec(),
                                bits: bits.clone(),
                                count,
                            }
                        };
                        let cost = seg.cost();
                        if used.fetch_add(cost, Relaxed) + cost > ctx.budget {
                            over.store(true, Relaxed);
                            return None;
                        }
                        Some(seg)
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
        Ok(segments.into_iter().flatten().collect())
    }
}

struct Again<'a> {
    ctx: &'a Ctx<'a>,
    segs: &'a mut [Segment],
    step: usize,
    block: Option<bool>,
}

impl<T: Num> Visit<T> for Again<'_> {
    type Out = ();

    fn visit<P: Fn(T, T) -> bool + Sync + Copy>(self, p: P) {
        let Self {
            ctx,
            segs,
            step,
            block,
        } = self;
        let size = T::SIZE;

        ctx.pool.install(|| {
            segs.par_iter_mut().for_each_init(
                || (vec![0u8; CHUNK + 8], Vec::new()),
                |(buf, newbits), seg| {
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
                            let n = ctx.mem.read_at(*base, &mut buf[..bytes.len()]);
                            let npos = positions(*owned, n, step, size);
                            newbits.clear();
                            newbits.resize(bits.len(), 0u64);
                            *count = filter::<T, P>(
                                &buf[..n],
                                Some(&bytes[..n]),
                                step,
                                npos,
                                Some(bits),
                                newbits,
                                block,
                                p,
                            );
                            bits.copy_from_slice(newbits);
                            bytes.truncate(n);
                            bytes.copy_from_slice(&buf[..n]);
                            if sparse_cheaper(*count, size, bytes.len() + bits.len() * 8) {
                                *seg = to_sparse(*base, step, size, bytes, bits, *count);
                            }
                        }
                        Segment::Sparse { addrs, vals } => {
                            rescan_sparse::<T, P>(ctx.mem, addrs, vals, buf, p);
                        }
                    }
                    ctx.progress.done.fetch_add(work, Relaxed);
                },
            );
        });
    }
}

/// Filters a sorted address list in place. Neighbouring addresses are read together while
/// the span stays within MAX_SPAN: one read per span, not per address.
fn rescan_sparse<T: Num, P: Fn(T, T) -> bool>(
    mem: &dyn Memory,
    addrs: &mut Vec<u64>,
    vals: &mut Vec<u8>,
    buf: &mut [u8],
    p: P,
) {
    let size = T::SIZE;
    let (mut i, mut w) = (0, 0);
    while i < addrs.len() {
        let start = addrs[i];
        let mut j = i + 1;
        while j < addrs.len() && addrs[j] + size as u64 - start <= MAX_SPAN {
            j += 1;
        }
        let span = (addrs[j - 1] + size as u64 - start) as usize;
        let n = mem.read_at(start, &mut buf[..span]);
        for k in i..j {
            let off = (addrs[k] - start) as usize;
            if off + size > n {
                continue;
            }
            let c = T::load(&buf[off..]);
            let o = T::load(&vals[k * size..]);
            if p(c, o) {
                addrs[w] = addrs[k];
                vals[w * size..(w + 1) * size].copy_from_slice(&buf[off..off + size]);
                w += 1;
            }
        }
        i = j;
    }
    addrs.truncate(w);
    vals.truncate(w * size);
}

/// Scans every scannable region of the target.
pub fn first_scan(ctx: &Ctx, req: &Request) -> Result<Results, ScanError> {
    let regions = ctx
        .mem
        .regions()
        .map_err(|e| ScanError::Failed(format!("reading the memory map: {e}")))?;
    let size = req.ty.size();
    let range = req.range().map_err(ScanError::Failed)?;
    let chunks = chunks(&regions, size, range);
    ctx.progress
        .start(chunks.iter().map(|c| c.owned as u64).sum());
    let step = step(req.ty, req.aligned);
    let segments = with_type!(req.ty, T => {
        let q = prepare::<T>(req).map_err(ScanError::Failed)?;
        with_pred(&q, First { ctx, chunks: &chunks, step, any: req.op == Op::Any })
    })?;
    Ok(Results::new(req.ty, req.aligned, 1, segments))
}

/// Filters `results` in place. When cancelled, the segments done so far are filtered and
/// the rest are unchanged; the results stay consistent either way.
pub fn rescan(ctx: &Ctx, req: &Request, results: &mut Results) -> Result<(), ScanError> {
    let mut segs = std::mem::take(&mut results.segments);
    ctx.progress.start(segs.iter().map(Segment::work).sum());
    let block = match req.op {
        Op::Unchanged => Some(!req.not),
        Op::Changed => Some(req.not),
        _ => None,
    };
    let step = results.step();
    let prepared = with_type!(req.ty, T => {
        prepare::<T>(req).map(|q| with_pred(&q, Again { ctx, segs: &mut segs, step, block }))
    });
    *results = Results::new(results.ty, results.aligned, results.scans + 1, segs);
    prepared.map_err(ScanError::Failed)?;
    if ctx.progress.cancelled() {
        return Err(ScanError::Cancelled);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
