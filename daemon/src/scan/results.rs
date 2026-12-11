//! Scan results: per-chunk dense or sparse segments, per type, per scan.

use crate::value::ValueType;

use super::{ADDR_WEIGHT, Layout, Request};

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
    /// The lowest address it covers; segments are kept in this order.
    pub(super) fn start(&self) -> u64 {
        match self {
            Self::Dense { base, .. } => *base,
            Self::Sparse { addrs, .. } => addrs[0],
        }
    }

    pub(super) fn count(&self) -> u64 {
        match self {
            Self::Dense { count, .. } => *count,
            Self::Sparse { addrs, .. } => addrs.len() as u64,
        }
    }

    pub(super) fn cost(&self) -> u64 {
        match self {
            Self::Dense { bytes, bits, .. } => (bytes.len() + bits.len() * 8) as u64,
            Self::Sparse { addrs, vals } => (addrs.len() * 8 + vals.len()) as u64,
        }
    }

    pub(super) fn work(&self) -> u64 {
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
    /// Bytes between candidate positions: the type size when aligned, else 1.
    step: usize,
    pub(super) segments: Vec<Segment>,
    /// Cumulative match count at the end of each segment.
    pub(super) prefix: Vec<u64>,
}

impl Results {
    pub(super) fn new(
        ty: ValueType,
        Layout { size, step }: Layout,
        segments: Vec<Segment>,
    ) -> Self {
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
            step,
            segments,
            prefix,
        }
    }

    pub fn count(&self) -> u64 {
        self.prefix.last().copied().unwrap_or(0)
    }

    pub(super) fn clear(&mut self) {
        *self = Self::new(self.ty, self.layout(), Vec::new());
    }

    /// Bytes held by the results.
    pub fn cost(&self) -> u64 {
        self.segments.iter().map(Segment::cost).sum()
    }

    /// Value bytes stored for `addr`, if it is a candidate position of these results.
    pub(super) fn lookup(&self, addr: u64) -> Option<&[u8]> {
        let Layout { size, step } = self.layout();
        let i = self
            .segments
            .partition_point(|s| s.start() <= addr)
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

    pub(super) fn dense_bytes(&self, at: u64) -> Option<&[u8]> {
        let i = self.segments.partition_point(|s| s.start() < at);
        match self.segments.get(i)? {
            Segment::Dense { base, bytes, .. } if *base == at => Some(bytes.as_slice()),
            _ => None,
        }
    }

    pub(super) fn layout(&self) -> Layout {
        Layout {
            size: self.size,
            step: self.step,
        }
    }

    /// Up to `limit` matches from `offset`: address and value bytes from the last scan.
    pub fn page(&self, offset: u64, limit: usize) -> Vec<(u64, Vec<u8>)> {
        let Layout { size, step } = self.layout();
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
                    // Whole words before the offset are skipped by their counts.
                    let mut w = 0;
                    while w < bits.len() && skip >= bits[w].count_ones() as u64 {
                        skip -= bits[w].count_ones() as u64;
                        w += 1;
                    }
                    let want = limit - out.len();
                    for p in set_positions(&bits[w..]).skip(skip as usize).take(want) {
                        let off = (w * 64 + p) * step;
                        out.push((base + off as u64, bytes[off..off + size].to_vec()));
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
    /// Set by a stopped next scan.
    pub(super) stopped: Option<Box<Stopped>>,
}

/// What a stopped next scan left to do: the search it was stopped on and, per part, the
/// start of each segment it did not reach. The same search run again visits only those,
/// so the finished segments are not filtered twice.
#[derive(Clone)]
pub(super) struct Stopped {
    pub(super) req: Request,
    pub(super) pending: Vec<Vec<u64>>,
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

pub(super) fn to_sparse(
    base: u64,
    Layout { size, step }: Layout,
    bytes: &[u8],
    bits: &[u64],
    count: u64,
) -> Segment {
    let mut addrs = Vec::with_capacity(count as usize);
    let mut vals = Vec::with_capacity(count as usize * size);
    for off in set_positions(bits).map(|p| p * step) {
        addrs.push(base + off as u64);
        vals.extend_from_slice(&bytes[off..off + size]);
    }
    Segment::Sparse { addrs, vals }
}

/// Positions of the set bits, ascending. The scan loops in `kernel` walk bits inline.
pub(super) fn set_positions(bits: &[u64]) -> impl Iterator<Item = usize> + '_ {
    bits.iter().enumerate().flat_map(|(w, &word)| {
        let mut m = word;
        std::iter::from_fn(move || {
            (m != 0).then(|| {
                let p = w * 64 + m.trailing_zeros() as usize;
                m &= m - 1;
                p
            })
        })
    })
}

/// Drops the matches whose address is not `r` modulo `m`. Later scans only narrow the
/// results, so applying it once after the first scan is enough.
pub(super) fn keep_addresses(seg: &mut Segment, lay: Layout, m: u64, r: u64) {
    let Layout { size, step } = lay;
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
                *seg = to_sparse(*base, lay, bytes, bits, c);
            }
        }
    }
}

pub(super) fn sparse_cheaper(count: u64, size: usize, dense_cost: usize) -> bool {
    count * (8 + size as u64) < dense_cost as u64
}
