//! The hot loops: predicates per (op, type) and the loops that apply them to memory.

use super::{Layout, MAX_SPAN, Op, Query};
use crate::memory::Memory;
use crate::value::{Num, Pattern};

/// The predicate gets the current and the previous value's bytes, `size` long.
pub(super) trait Visit<'a> {
    type Out;
    fn visit<P: Fn(&[u8], &[u8]) -> bool + Sync + Copy + 'a>(self, p: P) -> Self::Out;
}

pub(super) struct Not<V>(V);

impl<'a, V: Visit<'a>> Visit<'a> for Not<V> {
    type Out = V::Out;
    fn visit<P: Fn(&[u8], &[u8]) -> bool + Sync + Copy + 'a>(self, p: P) -> Self::Out {
        self.0.visit(move |c: &[u8], o: &[u8]| !p(c, o))
    }
}

pub(super) fn with_pred<'a, T: Num, V: Visit<'a>>(q: &Query<T>, v: V) -> V::Out {
    if q.not {
        with_op(q, Not(v))
    } else {
        with_op(q, v)
    }
}

pub(super) fn with_op<'a, T: Num, V: Visit<'a>>(q: &Query<T>, v: V) -> V::Out {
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
pub(super) fn with_bytes<'a, V: Visit<'a>>(op: Op, not: bool, pat: &'a Pattern, v: V) -> V::Out {
    if not {
        bytes_op(op, pat, Not(v))
    } else {
        bytes_op(op, pat, v)
    }
}

pub(super) fn bytes_op<'a, V: Visit<'a>>(op: Op, pat: &'a Pattern, v: V) -> V::Out {
    match op {
        Op::Ne => v.visit(move |c: &[u8], _: &[u8]| !pat.matches(c)),
        Op::Changed => v.visit(|c: &[u8], o: &[u8]| c != o),
        Op::Unchanged => v.visit(move |c: &[u8], o: &[u8]| c == o),
        _ => v.visit(move |c: &[u8], _: &[u8]| pat.matches(c)),
    }
}

/// Evaluates the candidate positions of a chunk (the set bits of `bits`) and leaves only
/// the survivors set. Returns the survivor count.
///
/// `block`: for `unchanged` (Some(true)) and `changed` (Some(false)), a run of 64
/// positions whose bytes did not change is decided without looking at each value.
#[inline(always)]
pub(super) fn filter<P: Fn(&[u8], &[u8]) -> bool>(
    cur: &[u8],
    old: Option<&[u8]>,
    Layout { size, step }: Layout,
    npos: usize,
    bits: &mut [u64],
    block: Option<bool>,
    p: P,
) -> u64 {
    let mut count = 0u64;
    let (live, past) = bits.split_at_mut(npos.div_ceil(64).min(bits.len()));
    // Positions past a short read are gone.
    past.fill(0);
    for (w, word) in live.iter_mut().enumerate() {
        let first = w * 64;
        let valid = if first + 64 <= npos {
            u64::MAX
        } else {
            (1u64 << (npos - first)) - 1
        };
        let mut m = *word & valid;
        *word = m;
        if m == 0 {
            continue;
        }
        if let (Some(old), Some(keep)) = (old, block) {
            let lo = (first + m.trailing_zeros() as usize) * step;
            let hi = (first + 63 - m.leading_zeros() as usize) * step + size;
            if cur[lo..hi] == old[lo..hi] {
                let r = if keep { m } else { 0 };
                *word = r;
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
        *word = r;
        count += r.count_ones() as u64;
    }
    count
}

/// First-scan positions of a byte pattern: memmem finds its longest literal run (`f`,
/// starting `lit` bytes into the pattern) and `p` checks the whole pattern at each hit.
pub(super) fn find_all<P: Fn(&[u8], &[u8]) -> bool>(
    f: &memchr::memmem::Finder,
    lit: usize,
    hay: &[u8],
    Layout { size, step }: Layout,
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

/// Filters a sorted address list in place. Neighbouring addresses are read together while
/// the span stays within MAX_SPAN: one read per span, not per address.
pub(super) fn rescan_sparse<P: Fn(&[u8], &[u8]) -> bool>(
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
