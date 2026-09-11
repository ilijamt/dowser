//! The scan engine: parallel first scans and in-place rescans over dense or sparse results.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::maps::{Region, RegionFilter};
use crate::memory::Memory;
use crate::value::{Num, Pattern, Rounding, ValueType, parse_pattern};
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
    /// Stop the target (SIGSTOP) for the duration of the scan.
    #[serde(default)]
    pub pause: bool,
    /// How a typed float matches; ignored for integers.
    #[serde(default)]
    pub rounding: Rounding,
    /// Strings: false matches ASCII letters in either case.
    #[serde(default = "yes", rename = "caseSensitive")]
    pub case_sensitive: bool,
    /// Inverts a value search (Cheat Engine's "Not").
    #[serde(default)]
    pub not: bool,
    /// Relative searches compare with the first scan instead of the previous one.
    #[serde(default, rename = "compareFirst")]
    pub compare_first: bool,
    /// Relative searches compare with this saved scan instead of the previous one.
    #[serde(default, rename = "compareTo")]
    pub compare_to: Option<String>,
    /// First scan only: which regions to read.
    #[serde(default)]
    pub regions: RegionFilter,
    /// First scan only: keep addresses that are a multiple of this (hex).
    #[serde(default)]
    pub alignment: Option<String>,
    /// First scan only: keep addresses that end in these hex digits.
    #[serde(default, rename = "lastDigits")]
    pub last_digits: Option<String>,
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
    fn pattern(&self) -> Result<Pattern, String> {
        let p = parse_pattern(self.ty, &self.value)?;
        Ok(if self.case_sensitive {
            p
        } else {
            p.ignore_case(self.ty)
        })
    }

    /// Bytes per value; for byte arrays and strings, the length of the typed value.
    fn size(&self) -> Result<usize, String> {
        if self.ty.variable() {
            Ok(self.pattern()?.bytes.len())
        } else {
            Ok(self.ty.size())
        }
    }

    /// Cheat Engine's alignment / last-digits option as `addr % m == r`.
    fn address_rule(&self) -> Result<Option<(u64, u64)>, String> {
        fn opt(s: &Option<String>) -> Option<&str> {
            s.as_deref().map(str::trim).filter(|v| !v.is_empty())
        }
        let rule = match (opt(&self.alignment), opt(&self.last_digits)) {
            (Some(_), Some(_)) => return Err("use either alignment or last digits".into()),
            (Some(a), None) => match parse_addr(a)? {
                0 => return Err("the alignment must be at least 1".into()),
                m => (m, 0),
            },
            (None, Some(d)) => {
                let digits = d.trim_start_matches("0x").trim_start_matches("0X");
                if digits.is_empty() || digits.len() > 8 {
                    return Err("last digits: give 1 to 8 hex digits".into());
                }
                let r = parse_addr(digits)?;
                if !r.is_multiple_of(step(self.ty, self.aligned) as u64) {
                    return Err(
                        "with Aligned on, the last digits must be a multiple of the type size"
                            .into(),
                    );
                }
                (16u64.pow(digits.len() as u32), r)
            }
            (None, None) => return Ok(None),
        };
        Ok(Some(rule))
    }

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
    /// Inclusive bounds a value has to fall in to count as the typed value (or range).
    lo: T,
    hi: T,
}

fn prepare<T: Num>(req: &Request) -> Result<Query<T>, String> {
    let zero = T::load(&[0; 8]);
    if req.not && req.op == Op::Any {
        return Err("\"not\" cannot be combined with an unknown-value scan".into());
    }
    let mut q = Query {
        op: req.op,
        not: req.not,
        lo: zero,
        hi: zero,
    };
    if req.op.needs_value() {
        if req.value.trim().is_empty() {
            return Err("a value is required for this search".into());
        }
        let (v, t) = T::parse(&req.value)?;
        (q.lo, q.hi) = T::band(v, t, req.rounding);
    }
    if req.op == Op::Range {
        if req.value2.trim().is_empty() {
            return Err("a second value is required for a range".into());
        }
        let (v2, t2) = T::parse(&req.value2)?;
        let (lo2, hi2) = T::band(v2, t2, req.rounding);
        // Either order is accepted.
        if lo2 < q.lo {
            q.lo = lo2;
        }
        if hi2 > q.hi {
            q.hi = hi2;
        }
    }
    Ok(q)
}

/// Checks a request against the current results before a scan starts.
pub fn check(req: &Request, prev: Option<&ScanSet>) -> Result<(), String> {
    if req.ty.variable() {
        check_bytes(req, prev.and_then(|s| s.parts.first()))?;
    } else if req.ty == ValueType::All {
        if req.op == Op::Any {
            return Err("an unknown-value scan needs a single type".into());
        }
        if req.op.needs_value() && scan_types(req).is_empty() {
            // Report why, using the most permissive type.
            prepare::<f64>(req)?;
            return Err("the value fits none of the types".into());
        }
    } else {
        with_type!(req.ty, T => prepare::<T>(req).map(|_| ()))?;
    }
    req.range()?;
    req.address_rule()?;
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

fn check_bytes(req: &Request, prev: Option<&Results>) -> Result<(), String> {
    if !matches!(req.op, Op::Eq | Op::Ne | Op::Changed | Op::Unchanged) {
        return Err(
            "byte arrays and strings support exact value, not equal, changed and unchanged".into(),
        );
    }
    if matches!(req.op, Op::Eq | Op::Ne) {
        let size = req.size()?;
        if let Some(r) = prev.filter(|r| r.ty == req.ty && r.size != size) {
            return Err(format!(
                "the length is fixed after the first scan ({} bytes, this value has {size}); reset to change it",
                r.size
            ));
        }
    }
    Ok(())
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
#[derive(Clone)]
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

#[derive(Clone)]
pub struct Results {
    pub ty: ValueType,
    /// Bytes per value: the type's size, or the pattern length for byte arrays and strings.
    pub size: usize,
    pub aligned: bool,
    pub scans: u32,
    segments: Vec<Segment>,
    /// Cumulative match count at the end of each segment.
    prefix: Vec<u64>,
}

impl Results {
    fn new(ty: ValueType, size: usize, aligned: bool, scans: u32, segments: Vec<Segment>) -> Self {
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
            size,
            aligned,
            scans,
            segments,
            prefix,
        }
    }

    pub fn count(&self) -> u64 {
        self.prefix.last().copied().unwrap_or(0)
    }

    fn clear(&mut self) {
        *self = Self::new(self.ty, self.size, self.aligned, self.scans, Vec::new());
    }

    /// Bytes held by the results.
    pub fn cost(&self) -> u64 {
        self.segments.iter().map(Segment::cost).sum()
    }

    /// Value bytes stored for `addr`, if it is a candidate position of these results.
    fn lookup(&self, addr: u64) -> Option<&[u8]> {
        let (size, step) = (self.size, self.step());
        let start = |s: &Segment| match s {
            Segment::Dense { base, .. } => *base,
            Segment::Sparse { addrs, .. } => addrs[0],
        };
        let i = self
            .segments
            .partition_point(|s| start(s) <= addr)
            .checked_sub(1)?;
        match &self.segments[i] {
            Segment::Dense { base, bytes, .. } => {
                let off = (addr - base) as usize;
                (off.is_multiple_of(step) && off + size <= bytes.len())
                    .then(|| &bytes[off..off + size])
            }
            Segment::Sparse { addrs, vals } => {
                let k = addrs.binary_search(&addr).ok()?;
                Some(&vals[k * size..(k + 1) * size])
            }
        }
    }

    fn dense_bytes(&self, at: u64) -> Option<&[u8]> {
        self.segments.iter().find_map(|s| match s {
            Segment::Dense { base, bytes, .. } if *base == at => Some(bytes.as_slice()),
            _ => None,
        })
    }

    fn step(&self) -> usize {
        step(self.ty, self.aligned)
    }

    /// Up to `limit` matches from `offset`: address and value bytes from the last scan.
    pub fn page(&self, offset: u64, limit: usize) -> Vec<(u64, Vec<u8>)> {
        let (size, step) = (self.size, self.step());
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

/// The results of a scan: one `Results` per type (several for "All").
#[derive(Clone)]
pub struct ScanSet {
    /// The requested type, `All` included.
    pub ty: ValueType,
    pub aligned: bool,
    pub scans: u32,
    pub parts: Vec<Results>,
}

impl From<Results> for ScanSet {
    fn from(r: Results) -> Self {
        Self {
            ty: r.ty,
            aligned: r.aligned,
            scans: r.scans,
            parts: vec![r],
        }
    }
}

impl ScanSet {
    pub fn count(&self) -> u64 {
        self.parts.iter().map(Results::count).sum()
    }

    pub fn cost(&self) -> u64 {
        self.parts.iter().map(Results::cost).sum()
    }

    /// Value size of the part with type `ty`.
    pub fn size_of(&self, ty: ValueType) -> Option<usize> {
        self.parts.iter().find(|p| p.ty == ty).map(|p| p.size)
    }

    /// Up to `limit` matches from `offset`, part after part: type, size, address and the
    /// value bytes from the last scan.
    pub fn page(&self, mut offset: u64, limit: usize) -> Vec<(ValueType, usize, u64, Vec<u8>)> {
        let mut out = Vec::new();
        for p in &self.parts {
            let n = p.count();
            if offset >= n {
                offset -= n;
                continue;
            }
            let want = limit - out.len();
            out.extend(
                p.page(offset, want)
                    .into_iter()
                    .map(|(a, v)| (p.ty, p.size, a, v)),
            );
            offset = 0;
            if out.len() == limit {
                break;
            }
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

fn chunks(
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
    let (size, step) = (req.size().unwrap_or(1), step(req.ty, req.aligned));
    let range = req.range().unwrap_or((0, u64::MAX));
    chunks(regions, &req.regions, size, range)
        .iter()
        .map(|c| (c.len + positions(c.owned, c.len, step, size).div_ceil(64) * 8) as u64)
        .sum()
}

/// A predicate over (current, previous) for one op, instantiated per closure type so the
/// hot loops have no indirect call per value.
/// The predicate gets the current and the previous value's bytes, `size` long.
trait Visit<'a> {
    type Out;
    fn visit<P: Fn(&[u8], &[u8]) -> bool + Sync + Copy + 'a>(self, p: P) -> Self::Out;
}

struct Not<V>(V);

impl<'a, V: Visit<'a>> Visit<'a> for Not<V> {
    type Out = V::Out;
    fn visit<P: Fn(&[u8], &[u8]) -> bool + Sync + Copy + 'a>(self, p: P) -> Self::Out {
        self.0.visit(move |c: &[u8], o: &[u8]| !p(c, o))
    }
}

fn with_pred<'a, T: Num, V: Visit<'a>>(q: &Query<T>, v: V) -> V::Out {
    if q.not {
        with_op(q, Not(v))
    } else {
        with_op(q, v)
    }
}

fn with_op<'a, T: Num, V: Visit<'a>>(q: &Query<T>, v: V) -> V::Out {
    let (lo, hi) = (q.lo, q.hi);
    // Written so NaN fails every comparison, `ne` included.
    let inside = move |c: T| lo <= c && c <= hi;
    let l = T::load;
    match q.op {
        Op::Eq | Op::Range => v.visit(move |c: &[u8], _: &[u8]| inside(l(c))),
        Op::Ne => v.visit(move |c: &[u8], _: &[u8]| {
            let c = l(c);
            c < lo || c > hi
        }),
        Op::Gt => v.visit(move |c: &[u8], _: &[u8]| l(c) > hi),
        Op::Lt => v.visit(move |c: &[u8], _: &[u8]| l(c) < lo),
        Op::Any => v.visit(|_: &[u8], _: &[u8]| true),
        Op::Changed => v.visit(move |c: &[u8], o: &[u8]| !l(c).same(l(o))),
        Op::Unchanged => v.visit(move |c: &[u8], o: &[u8]| l(c).same(l(o))),
        Op::Increased => v.visit(move |c: &[u8], o: &[u8]| l(c) > l(o)),
        Op::Decreased => v.visit(move |c: &[u8], o: &[u8]| l(c) < l(o)),
        // Integers: wrapping subtraction, exact for every width and signedness.
        Op::IncreasedBy => v.visit(move |c: &[u8], o: &[u8]| inside(l(c).sub(l(o)))),
        Op::DecreasedBy => v.visit(move |c: &[u8], o: &[u8]| inside(l(o).sub(l(c)))),
    }
}

/// Byte arrays and strings: `eq`/`ne` against the pattern, `changed`/`unchanged` as raw
/// bytes. `check` has rejected the other ops.
fn with_bytes<'a, V: Visit<'a>>(op: Op, not: bool, pat: &'a Pattern, v: V) -> V::Out {
    if not {
        bytes_op(op, pat, Not(v))
    } else {
        bytes_op(op, pat, v)
    }
}

fn bytes_op<'a, V: Visit<'a>>(op: Op, pat: &'a Pattern, v: V) -> V::Out {
    match op {
        Op::Ne => v.visit(move |c: &[u8], _: &[u8]| !pat.matches(c)),
        Op::Changed => v.visit(|c: &[u8], o: &[u8]| c != o),
        Op::Unchanged => v.visit(move |c: &[u8], o: &[u8]| c == o),
        _ => v.visit(move |c: &[u8], _: &[u8]| pat.matches(c)),
    }
}

/// Evaluates the candidate positions (bits of `inb`, or all when None) of a chunk and
/// writes the survivors into `out`, which must be zeroed. Returns the survivor count.
///
/// `block`: for `unchanged` (Some(true)) and `changed` (Some(false)), a run of 64
/// positions whose bytes did not change is decided without looking at each value.
#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn filter<P: Fn(&[u8], &[u8]) -> bool>(
    cur: &[u8],
    old: Option<&[u8]>,
    size: usize,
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
            let hi = (first + 63 - m.leading_zeros() as usize) * step + size;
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
                let c = &cur[off..off + size];
                let o = old.map_or(c, |o| &o[off..off + size]);
                r |= (p(c, o) as u64) << b;
            }
        } else {
            while m != 0 {
                let b = m.trailing_zeros() as usize;
                let off = (first + b) * step;
                let c = &cur[off..off + size];
                let o = old.map_or(c, |o| &o[off..off + size]);
                r |= (p(c, o) as u64) << b;
                m &= m - 1;
            }
        }
        out[w] = r;
        count += r.count_ones() as u64;
    }
    count
}

/// First-scan positions of a byte pattern: memmem finds its longest literal run (`f`,
/// starting `lit` bytes into the pattern) and `p` checks the whole pattern at each hit.
#[allow(clippy::too_many_arguments)]
fn find_all<P: Fn(&[u8], &[u8]) -> bool>(
    f: &memchr::memmem::Finder,
    lit: usize,
    hay: &[u8],
    size: usize,
    step: usize,
    npos: usize,
    out: &mut [u64],
    p: P,
) -> u64 {
    let mut count = 0;
    let mut from = lit;
    // Overlapping hits count too, so search again one byte after each hit.
    while from < hay.len() {
        let Some(h) = f.find(&hay[from..]) else { break };
        let start = from + h - lit;
        from += h + 1;
        if !start.is_multiple_of(step) {
            continue;
        }
        let pos = start / step;
        if pos >= npos {
            break;
        }
        // Positions below npos have all `size` bytes in `hay`.
        let v = &hay[start..start + size];
        if p(v, v) {
            out[pos / 64] |= 1 << (pos % 64);
            count += 1;
        }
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

/// Drops the matches whose address is not `r` modulo `m`. Later scans only narrow the
/// results, so applying it once after the first scan is enough.
fn keep_addresses(seg: &mut Segment, step: usize, size: usize, m: u64, r: u64) {
    match seg {
        Segment::Sparse { addrs, vals } => {
            let mut n = 0;
            for i in 0..addrs.len() {
                if addrs[i] % m == r {
                    addrs[n] = addrs[i];
                    vals.copy_within(i * size..(i + 1) * size, n * size);
                    n += 1;
                }
            }
            addrs.truncate(n);
            vals.truncate(n * size);
        }
        Segment::Dense {
            base,
            bytes,
            bits,
            count,
            ..
        } => {
            // Walk only the addresses the rule allows: base + k*m + offset of the first.
            let mut kept = vec![0u64; bits.len()];
            let mut c = 0;
            let positions = bits.len() * 64;
            let (m128, b) = (m as u128, (*base % m) as u128);
            let mut off = (r as u128 + m128 - b) % m128;
            while off < (positions * step) as u128 {
                let o = off as usize;
                let pos = o / step;
                if o.is_multiple_of(step) && bits[pos / 64] >> (pos % 64) & 1 == 1 {
                    kept[pos / 64] |= 1 << (pos % 64);
                    c += 1;
                }
                off += m128;
            }
            *bits = kept;
            *count = c;
            if sparse_cheaper(c, size, bytes.len() + bits.len() * 8) {
                *seg = to_sparse(*base, step, size, bytes, bits, c);
            }
        }
    }
}

fn sparse_cheaper(count: u64, size: usize, dense_cost: usize) -> bool {
    count * (8 + size as u64) < dense_cost as u64
}

/// One type's test of a chunk in a first scan.
trait ChunkTest: Sync {
    /// `data`: the chunk as read, owned bytes plus the overlap of the largest type.
    fn run(&self, base: u64, owned: usize, data: &[u8], bits: &mut Vec<u64>) -> Option<Segment>;
}

struct Tester<'a, P> {
    size: usize,
    step: usize,
    any: bool,
    /// memmem on the pattern's longest literal run, which starts this far into it.
    finder: Option<(memchr::memmem::Finder<'a>, usize)>,
    p: P,
}

impl<P: Fn(&[u8], &[u8]) -> bool + Sync + Copy> ChunkTest for Tester<'_, P> {
    fn run(&self, base: u64, owned: usize, data: &[u8], bits: &mut Vec<u64>) -> Option<Segment> {
        let (size, step, any) = (self.size, self.step, self.any);
        let data = &data[..data.len().min(owned + size - 1)];
        let n = data.len();
        let npos = positions(owned, n, step, size);
        bits.clear();
        bits.resize(npos.div_ceil(64), 0u64);
        let count = if any {
            bits.fill(u64::MAX);
            if !npos.is_multiple_of(64) {
                *bits.last_mut().unwrap() = (1u64 << (npos % 64)) - 1;
            }
            npos as u64
        } else if let Some((f, lit)) = &self.finder {
            find_all(f, *lit, data, size, step, npos, bits, self.p)
        } else {
            filter(data, None, size, step, npos, None, bits, None, self.p)
        };
        if count == 0 {
            return None;
        }
        Some(if !any && sparse_cheaper(count, size, n + bits.len() * 8) {
            to_sparse(base, step, size, data, bits, count)
        } else {
            Segment::Dense {
                base,
                owned,
                bytes: data.to_vec(),
                bits: bits.clone(),
                count,
            }
        })
    }
}

/// Turns a predicate into a boxed `ChunkTest`: one indirect call per chunk, none per value.
struct Boxed<'a> {
    size: usize,
    step: usize,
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
            size: self.size,
            step: self.step,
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
    size: usize,
    step: usize,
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
            size,
            step,
            block,
            first,
        } = self;

        ctx.pool.install(|| {
            segs.par_iter_mut().for_each_init(
                || (vec![0u8; CHUNK + size.max(8)], Vec::new(), Vec::new()),
                |(buf, newbits, scratch), seg| {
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
                            let npos = positions(*owned, n, step, size);
                            newbits.clear();
                            newbits.resize(bits.len(), 0u64);
                            *count = filter(
                                &buf[..n],
                                Some(&old[..n]),
                                size,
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

/// Filters a sorted address list in place. Neighbouring addresses are read together while
/// the span stays within MAX_SPAN: one read per span, not per address.
fn rescan_sparse<P: Fn(&[u8], &[u8]) -> bool>(
    mem: &dyn Memory,
    size: usize,
    addrs: &mut Vec<u64>,
    vals: &mut Vec<u8>,
    // Values to compare with, aligned with `addrs`; `vals` when None.
    old: Option<&[u8]>,
    buf: &mut [u8],
    p: P,
) {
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
            let c = &buf[off..off + size];
            let o = &old.unwrap_or(vals)[k * size..(k + 1) * size];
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

/// What "All" scans: Cheat Engine's Byte, 2, 4 and 8 Bytes, Float and Double.
pub const ALL_TYPES: [ValueType; 6] = [
    ValueType::Uint8,
    ValueType::Int16,
    ValueType::Int32,
    ValueType::Int64,
    ValueType::Float32,
    ValueType::Float64,
];

/// The concrete types a request scans: for "All", those the value parses as.
fn scan_types(req: &Request) -> Vec<ValueType> {
    if req.ty != ValueType::All {
        return vec![req.ty];
    }
    ALL_TYPES
        .into_iter()
        .filter(|&t| with_type!(t, T => prepare::<T>(req).is_ok()))
        .collect()
}

/// Scans every scannable region of the target, for each of the request's types.
pub fn first_scan_set(ctx: &Ctx, req: &Request) -> Result<ScanSet, ScanError> {
    let regions = ctx
        .mem
        .regions()
        .map_err(|e| ScanError::Failed(format!("reading the memory map: {e}")))?;
    let types = scan_types(req);
    if types.is_empty() {
        return Err(ScanError::Failed("the value fits none of the types".into()));
    }
    let size_of = |t: ValueType| {
        if t.variable() {
            req.size()
        } else {
            Ok(t.size())
        }
    };
    let sizes = types
        .iter()
        .map(|&t| size_of(t))
        .collect::<Result<Vec<_>, _>>()
        .map_err(ScanError::Failed)?;
    let range = req.range().map_err(ScanError::Failed)?;
    let max_size = sizes.iter().copied().max().unwrap_or(1);
    let chunks = chunks(&regions, &req.regions, max_size, range);
    ctx.progress
        .start(chunks.iter().map(|c| c.owned as u64).sum());
    let rule = req.address_rule().map_err(ScanError::Failed)?;
    let pat = if req.ty.variable() {
        Some(req.pattern().map_err(ScanError::Failed)?)
    } else {
        None
    };
    let tests = types
        .iter()
        .zip(&sizes)
        .map(|(&t, &size)| {
            let boxed = |find| Boxed {
                size,
                step: step(t, req.aligned),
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
        .map_err(ScanError::Failed)?;
    let segments = first_pass(ctx, &chunks, &tests)?;
    let parts = types
        .iter()
        .zip(sizes)
        .zip(segments)
        .map(|((&t, size), mut segs)| {
            let step = step(t, req.aligned);
            if let Some((m, r)) = rule {
                for seg in &mut segs {
                    keep_addresses(seg, step, size, m, r);
                }
            }
            Results::new(t, size, req.aligned, 1, segs)
        })
        .collect();
    Ok(ScanSet {
        ty: req.ty,
        aligned: req.aligned,
        scans: 1,
        parts,
    })
}

/// A single-type first scan.
pub fn first_scan(ctx: &Ctx, req: &Request) -> Result<Results, ScanError> {
    let mut set = first_scan_set(ctx, req)?;
    Ok(set.parts.remove(0))
}

/// Filters every part of `set` in place. `base`: the scan to compare relative searches
/// with (the first scan or a saved one) instead of each part's previous values.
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

/// Filters single-type `results` in place. When cancelled, the segments done so far are
/// filtered and the rest are unchanged; the results stay consistent either way.
/// `first`: values to compare relative searches with instead of the previous ones.
pub fn rescan(
    ctx: &Ctx,
    req: &Request,
    results: &mut Results,
    first: Option<&Results>,
) -> Result<(), ScanError> {
    ctx.progress
        .start(results.segments.iter().map(Segment::work).sum());
    rescan_part(ctx, req, results, first.filter(|_| req.op.relative()))
        .map_err(ScanError::Failed)?;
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
    let (size, step) = (results.size, results.step());
    let again = Again {
        ctx,
        segs: &mut segs,
        size,
        step,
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
    *results = Results::new(results.ty, size, results.aligned, results.scans + 1, segs);
    prepared
}

#[cfg(test)]
mod tests;
