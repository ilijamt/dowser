//! Results files: a `ScanSet` written and read one segment at a time, so a multi-GB
//! snapshot never needs a second copy in memory.
//!
//! Little-endian: magic, version, a JSON header, then each part's segments in address
//! order. A dense segment is its base, owned length, count, byte and bitmap word counts,
//! the bytes and the bitmap; a sparse one its count, the addresses and the value bytes.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

use super::{
    ALL_TYPES, CHUNK, Layout, Progress, Results, ScanError, ScanSet, Segment, sparse_cheaper,
    to_sparse,
};
use crate::maps::RangeSet;
use crate::value::{MAX_PATTERN, ValueType};

const MAGIC: &[u8; 8] = b"DOWSCAN\0";
const VERSION: u32 = 1;
const MAX_HEADER: usize = 64 << 10;
const DENSE: u8 = 0;
const SPARSE: u8 = 1;

#[derive(Serialize, Deserialize)]
struct PartHeader {
    #[serde(rename = "type")]
    ty: ValueType,
    size: usize,
    step: usize,
    count: u64,
    /// Bytes the part's segments hold in memory.
    cost: u64,
    segments: u64,
}

/// A results file's header: where the results came from and what each part holds.
#[derive(Serialize, Deserialize)]
pub struct Header {
    process: String,
    pid: i32,
    /// Seconds since 1970.
    saved: u64,
    #[serde(rename = "type")]
    ty: ValueType,
    aligned: bool,
    scans: u32,
    parts: Vec<PartHeader>,
}

/// The process the results came from.
pub struct Origin<'a> {
    pub process: &'a str,
    pub pid: i32,
}

fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "stopped")
}

fn put_u64s(w: &mut dyn Write, v: &[u64]) -> io::Result<()> {
    // Through a small buffer: one write call per 8 KB, not per value.
    let mut buf = Vec::with_capacity(8 << 10);
    for c in v.chunks(1024) {
        buf.clear();
        for x in c {
            buf.extend_from_slice(&x.to_le_bytes());
        }
        w.write_all(&buf)?;
    }
    Ok(())
}

/// Writes `set`. Progress counts the segments' bytes; a stop ends it with `Interrupted`.
pub fn write_set(
    w: &mut dyn Write,
    set: &ScanSet,
    origin: Origin,
    progress: &Progress,
) -> io::Result<()> {
    let header = Header {
        process: origin.process.into(),
        pid: origin.pid,
        saved: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        ty: set.ty,
        aligned: set.aligned,
        scans: set.scans,
        parts: set
            .parts
            .iter()
            .map(|p| PartHeader {
                ty: p.ty,
                size: p.size,
                step: p.layout().step,
                count: p.count(),
                cost: p.cost(),
                segments: p.segments.len() as u64,
            })
            .collect(),
    };
    let json = serde_json::to_vec(&header)?;
    w.write_all(MAGIC)?;
    w.write_all(&VERSION.to_le_bytes())?;
    w.write_all(&(json.len() as u32).to_le_bytes())?;
    w.write_all(&json)?;
    progress.set_total(set.cost());
    for seg in set.parts.iter().flat_map(|p| &p.segments) {
        if progress.cancelled() {
            return Err(stopped());
        }
        match seg {
            Segment::Dense {
                base,
                owned,
                bytes,
                bits,
                count,
            } => {
                w.write_all(&[DENSE])?;
                put_u64s(
                    w,
                    &[
                        *base,
                        *owned as u64,
                        *count,
                        bytes.len() as u64,
                        bits.len() as u64,
                    ],
                )?;
                w.write_all(bytes)?;
                put_u64s(w, bits)?;
            }
            Segment::Sparse { addrs, vals } => {
                w.write_all(&[SPARSE])?;
                put_u64s(w, &[addrs.len() as u64])?;
                put_u64s(w, addrs)?;
                w.write_all(vals)?;
            }
        }
        progress.add(seg.cost());
    }
    Ok(())
}

/// What a load kept.
pub struct Loaded {
    pub set: ScanSet,
    pub kept: u64,
    pub dropped: u64,
}

fn io_msg(e: io::Error) -> String {
    match e.kind() {
        io::ErrorKind::UnexpectedEof => "the file ends early".to_string(),
        _ => e.to_string(),
    }
}

/// Reads and checks a results file's magic, version and header, leaving `r` at the
/// first segment.
pub fn read_header(r: &mut dyn Read) -> Result<Header, String> {
    let mut magic = [0u8; 8];
    r.read_exact(&mut magic).map_err(io_msg)?;
    if &magic != MAGIC {
        return Err("not a dowser results file".into());
    }
    let version = get_u32(r).map_err(io_msg)?;
    if version != VERSION {
        return Err(format!("results file version {version} is not supported"));
    }
    let len = get_u32(r).map_err(io_msg)? as usize;
    if len > MAX_HEADER {
        return Err("the header is too large".into());
    }
    let mut json = vec![0u8; len];
    r.read_exact(&mut json).map_err(io_msg)?;
    let h: Header = serde_json::from_slice(&json).map_err(|e| format!("bad header: {e}"))?;
    check_header(&h)?;
    Ok(h)
}

/// Reads a results file. `readable`: the attached process's readable memory, which each
/// result must still lie in; None only checks the file and keeps nothing. `budget`: bytes
/// the results may hold; no segment is allocated past it.
pub fn read_set(
    r: &mut dyn Read,
    readable: Option<&RangeSet>,
    budget: u64,
    progress: &Progress,
) -> Result<Loaded, ScanError> {
    let h = read_header(r)?;
    let need: u64 = h.parts.iter().map(|p| p.cost).sum();
    if need > budget {
        return Err(format!(
            "not enough free memory to load the results: they need {} MB, {} MB are free",
            need >> 20,
            budget >> 20
        )
        .into());
    }
    progress.set_total(need);
    let (mut kept, mut seen, mut used) = (0u64, 0u64, 0u64);
    let mut parts = Vec::with_capacity(h.parts.len());
    for p in &h.parts {
        let lay = Layout {
            size: p.size,
            step: p.step,
        };
        let mut segs = Vec::new();
        let mut last: Option<u64> = None;
        let mut count = 0u64;
        for _ in 0..p.segments {
            if progress.cancelled() {
                return Err(ScanError::Cancelled);
            }
            let room = budget.saturating_sub(used);
            let seg = read_segment(r, lay, p.count - count, room).map_err(|e| match e.kind() {
                io::ErrorKind::InvalidData => e.to_string(),
                _ => io_msg(e),
            })?;
            let (start, end) = span(&seg, lay);
            if last.is_some_and(|l| start <= l) {
                return Err("segments are out of order".into());
            }
            last = Some(end);
            count += seg.count();
            progress.add(seg.cost());
            let Some(readable) = readable else {
                // Checking only: what loading it all would hold.
                used += seg.cost();
                continue;
            };
            seen += seg.count();
            if let Some(seg) = keep_readable(seg, lay, readable) {
                kept += seg.count();
                used += seg.cost();
                if used > budget {
                    return Err("the results do not fit in free memory".into());
                }
                segs.push(seg);
            }
        }
        if count != p.count {
            return Err(format!(
                "the {} part holds {count} results, not {}",
                type_name(p.ty),
                p.count
            )
            .into());
        }
        parts.push(Results::new(p.ty, lay, segs));
    }
    // Anything after the last segment means the file is not what its header says.
    if r.read(&mut [0u8; 1]).map_err(io_msg)? != 0 {
        return Err("unexpected data after the results".into());
    }
    Ok(Loaded {
        set: ScanSet {
            ty: h.ty,
            aligned: h.aligned,
            scans: h.scans,
            parts,
            stopped: None,
        },
        kept,
        dropped: seen - kept,
    })
}

fn type_name(ty: ValueType) -> String {
    serde_json::to_value(ty)
        .ok()
        .and_then(|v| v.as_str().map(Into::into))
        .unwrap_or_default()
}

fn check_header(h: &Header) -> Result<(), String> {
    let single = h.ty != ValueType::All;
    if (single && h.parts.len() != 1) || h.parts.len() > ALL_TYPES.len() {
        return Err("bad header: wrong number of parts".into());
    }
    if h.scans == 0 {
        return Err("bad header: no scan".into());
    }
    for (i, p) in h.parts.iter().enumerate() {
        let ok_type = if single {
            p.ty == h.ty
        } else {
            ALL_TYPES.contains(&p.ty) && !h.parts[..i].iter().any(|q| q.ty == p.ty)
        };
        let ok_size = if p.ty.variable() {
            (1..=MAX_PATTERN).contains(&p.size)
        } else {
            p.size == p.ty.size()
        };
        let lay = Layout::new(p.ty, p.size, h.aligned);
        if !ok_type || !ok_size || p.step != lay.step {
            return Err(format!("bad header: part {} does not fit its type", i + 1));
        }
    }
    Ok(())
}

fn get_u32(r: &mut dyn Read) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn get_u64s(r: &mut dyn Read, n: usize) -> io::Result<Vec<u64>> {
    let mut b = vec![0u8; n * 8];
    r.read_exact(&mut b)?;
    Ok(b.as_chunks::<8>()
        .0
        .iter()
        .map(|c| u64::from_le_bytes(*c))
        .collect())
}

fn bad(m: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, m.to_string())
}

/// Reads and checks one segment: whatever page() and the rescans index stays in bounds.
/// `left`: results the part may still hold; `room`: bytes the segment may take. Sizes are
/// checked against both, and against a chunk, before anything is allocated.
fn read_segment(r: &mut dyn Read, lay: Layout, left: u64, room: u64) -> io::Result<Segment> {
    let Layout { size, step } = lay;
    let words = |owned: u64| (owned as usize).div_ceil(step).div_ceil(64) as u64;
    // A dense chunk's cost: a sparse segment is only kept when it costs less.
    let chunk_cost = CHUNK as u64 + size as u64 - 1 + words(CHUNK as u64) * 8;
    let mut tag = [0u8; 1];
    r.read_exact(&mut tag)?;
    match tag[0] {
        DENSE => {
            let h = get_u64s(r, 5)?;
            let (base, owned, count, nbytes, nwords) = (h[0], h[1], h[2], h[3], h[4]);
            let max_words = words(owned);
            if owned == 0
                || owned > CHUNK as u64
                || nbytes > owned + size as u64 - 1
                || nwords > max_words
                || count == 0
                || count > left
                || nbytes + nwords * 8 > room
                || base.checked_add(nbytes).is_none()
            {
                return Err(bad("a dense segment has bad sizes"));
            }
            let mut bytes = vec![0u8; nbytes as usize];
            r.read_exact(&mut bytes)?;
            let bits = get_u64s(r, nwords as usize)?;
            let ones: u64 = bits.iter().map(|w| w.count_ones() as u64).sum();
            let top = bits
                .iter()
                .rposition(|&w| w != 0)
                .map(|i| i * 64 + 63 - bits[i].leading_zeros() as usize);
            if ones != count || top.is_none_or(|p| p * step + size > bytes.len()) {
                return Err(bad("a dense segment's bitmap does not fit its bytes"));
            }
            Ok(Segment::Dense {
                base,
                owned: owned as usize,
                bytes,
                bits,
                count,
            })
        }
        SPARSE => {
            let n = get_u64s(r, 1)?[0];
            let cost = n.saturating_mul(8 + size as u64);
            if n == 0 || n > left || cost > chunk_cost || cost > room {
                return Err(bad("a sparse segment has a bad count"));
            }
            let addrs = get_u64s(r, n as usize)?;
            let mut vals = vec![0u8; n as usize * size];
            r.read_exact(&mut vals)?;
            let ascending = addrs.windows(2).all(|w| w[0] < w[1]);
            if !ascending || addrs[n as usize - 1].checked_add(size as u64).is_none() {
                return Err(bad("a sparse segment's addresses are out of order"));
            }
            Ok(Segment::Sparse { addrs, vals })
        }
        _ => Err(bad("unknown segment kind")),
    }
}

/// First and last address a segment covers.
fn span(seg: &Segment, lay: Layout) -> (u64, u64) {
    match seg {
        Segment::Dense { base, bytes, .. } => (*base, base + bytes.len() as u64),
        Segment::Sparse { addrs, .. } => (addrs[0], addrs[addrs.len() - 1] + lay.size as u64),
    }
}

/// Whether `[a, a + len)` lies in one range of `set`.
fn inside(set: &RangeSet, a: u64, len: u64) -> bool {
    let r = set.ranges();
    let k = r.partition_point(|x| x.1 <= a);
    k < r.len() && r[k].0 <= a && a.saturating_add(len) <= r[k].1
}

/// `seg` with only the results still in readable memory; None when none are. A dense
/// segment partly outside it keeps its unreadable positions cleared, or goes sparse when
/// that is cheaper.
fn keep_readable(seg: Segment, lay: Layout, readable: &RangeSet) -> Option<Segment> {
    let size = lay.size;
    match seg {
        Segment::Dense {
            base,
            owned,
            bytes,
            mut bits,
            count,
        } => {
            if inside(readable, base, owned as u64) {
                return Some(Segment::Dense {
                    base,
                    owned,
                    bytes,
                    bits,
                    count,
                });
            }
            let mut c = 0;
            for (w, word) in bits.iter_mut().enumerate() {
                let mut m = *word;
                while m != 0 {
                    let b = m.trailing_zeros();
                    m &= m - 1;
                    let a = base + ((w * 64 + b as usize) * lay.step) as u64;
                    if inside(readable, a, size as u64) {
                        c += 1;
                    } else {
                        *word &= !(1 << b);
                    }
                }
            }
            if c == 0 {
                None
            } else if sparse_cheaper(c, size, bytes.len() + bits.len() * 8) {
                Some(to_sparse(base, lay, &bytes, &bits, c))
            } else {
                Some(Segment::Dense {
                    base,
                    owned,
                    bytes,
                    bits,
                    count: c,
                })
            }
        }
        Segment::Sparse { addrs, vals } => {
            let mut out_a = Vec::new();
            let mut out_v = Vec::new();
            for (k, &a) in addrs.iter().enumerate() {
                if inside(readable, a, size as u64) {
                    out_a.push(a);
                    out_v.extend_from_slice(&vals[k * size..(k + 1) * size]);
                }
            }
            (!out_a.is_empty()).then_some(Segment::Sparse {
                addrs: out_a,
                vals: out_v,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sparse segment's sizes are checked before its value bytes are allocated.
    #[test]
    fn sparse_segment_allocation_is_bounded() {
        let n: u64 = 1 << 20;
        let h = serde_json::json!({"process": "g", "pid": 1, "saved": 0, "type": "bytes",
            "aligned": false, "scans": 1, "parts": [{"type": "bytes", "size": 4096, "step": 1,
            "count": n, "cost": 0, "segments": 1}]});
        let json = serde_json::to_vec(&h).unwrap();
        let mut f = Vec::new();
        f.extend_from_slice(MAGIC);
        f.extend_from_slice(&VERSION.to_le_bytes());
        f.extend_from_slice(&(json.len() as u32).to_le_bytes());
        f.extend_from_slice(&json);
        f.push(SPARSE);
        f.extend_from_slice(&n.to_le_bytes());
        for a in 0..n {
            f.extend_from_slice(&(0x1000 + a * 4096).to_le_bytes());
        }
        let err = read_set(&mut &f[..], None, u64::MAX, &Progress::default())
            .err()
            .unwrap();
        assert!(err.to_string().contains("bad count"), "{err}");
    }
}
