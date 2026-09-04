use super::*;
use crate::memory::FakeMemory;

const BASE: u64 = 0x10000;

fn bytes_of<T: Num>(vals: &[T]) -> Vec<u8> {
    let mut out = vec![0u8; vals.len() * T::SIZE];
    for (i, v) in vals.iter().enumerate() {
        v.store(&mut out[i * T::SIZE..]);
    }
    out
}

fn mem_of<T: Num>(vals: &[T]) -> FakeMemory {
    FakeMemory::new().with_region(BASE, bytes_of(vals))
}

fn put<T: Num>(mem: &FakeMemory, addr: u64, v: T) {
    let mut b = vec![0u8; T::SIZE];
    v.store(&mut b);
    mem.write_at(addr, &b).unwrap();
}

fn req(ty: ValueType, op: Op, value: &str, value2: &str, aligned: bool) -> Request {
    Request {
        ty,
        op,
        value: value.into(),
        value2: value2.into(),
        aligned,
        not: false,
        start: None,
        end: None,
    }
}

struct Env {
    pool: rayon::ThreadPool,
    progress: Progress,
    budget: u64,
}

impl Env {
    fn new() -> Self {
        Self {
            pool: rayon::ThreadPoolBuilder::new()
                .num_threads(4)
                .build()
                .unwrap(),
            progress: Progress::default(),
            budget: u64::MAX,
        }
    }

    fn ctx<'a>(&'a self, mem: &'a FakeMemory) -> Ctx<'a> {
        Ctx {
            mem,
            pool: &self.pool,
            progress: &self.progress,
            budget: self.budget,
        }
    }

    fn first(&self, mem: &FakeMemory, r: Request) -> Results {
        first_scan(&self.ctx(mem), &r).unwrap()
    }

    fn next(&self, mem: &FakeMemory, res: &mut Results, r: Request) {
        rescan(&self.ctx(mem), &r, res).unwrap();
    }
}

fn addrs(r: &Results) -> Vec<u64> {
    r.page(0, usize::MAX).into_iter().map(|(a, _)| a).collect()
}

fn at(indexes: &[u64], size: u64) -> Vec<u64> {
    indexes.iter().map(|i| BASE + i * size).collect()
}

#[test]
fn value_ops_on_ints() {
    let env = Env::new();
    let mem = mem_of::<i32>(&[5, -3, 100, 5, 7, 0x10]);
    let t = ValueType::Int32;
    let find = |op, v: &str, v2: &str| addrs(&env.first(&mem, req(t, op, v, v2, true)));
    assert_eq!(find(Op::Eq, "5", ""), at(&[0, 3], 4));
    assert_eq!(find(Op::Eq, "0x10", ""), at(&[5], 4));
    assert_eq!(find(Op::Gt, "6", ""), at(&[2, 4, 5], 4));
    assert_eq!(find(Op::Lt, "0", ""), at(&[1], 4));
    assert_eq!(find(Op::Range, "16", "5"), at(&[0, 3, 4, 5], 4));
    assert_eq!(find(Op::Ne, "5", ""), at(&[1, 2, 4, 5], 4));
}

#[test]
fn value_ops_on_other_widths() {
    let env = Env::new();
    let mem = mem_of::<u8>(&[1, 200, 255, 200]);
    let r = env.first(&mem, req(ValueType::Uint8, Op::Eq, "200", "", true));
    assert_eq!(addrs(&r), at(&[1, 3], 1));

    let mem = mem_of::<i64>(&[i64::MIN, -1, i64::MAX]);
    let r = env.first(&mem, req(ValueType::Int64, Op::Lt, "0", "", true));
    assert_eq!(addrs(&r), at(&[0, 1], 8));

    let mem = mem_of::<u16>(&[1, 0xffff, 2]);
    let r = env.first(&mem, req(ValueType::Uint16, Op::Gt, "0x100", "", true));
    assert_eq!(addrs(&r), at(&[1], 2));
}

#[test]
fn float_tolerance() {
    let env = Env::new();
    let mem = mem_of::<f32>(&[1.47, 1.56, 100.3, 99.4, f32::NAN]);
    let t = ValueType::Float32;
    let find = |op, v: &str, v2: &str| addrs(&env.first(&mem, req(t, op, v, v2, true)));
    assert_eq!(find(Op::Eq, "1.5", ""), at(&[0], 4));
    assert_eq!(find(Op::Eq, "100", ""), at(&[2], 4));
    assert_eq!(find(Op::Range, "1", "2"), at(&[0, 1], 4));
    assert_eq!(find(Op::Gt, "99", ""), at(&[2], 4)); // 99.4 is within 99 ± 0.5

    let mem = mem_of::<f64>(&[2.5, 2.25]);
    let r = env.first(&mem, req(ValueType::Float64, Op::Eq, "2.25", "", true));
    assert_eq!(addrs(&r), at(&[1], 8));
}

#[test]
fn relative_ops_from_snapshot_and_from_list() {
    for from_list in [false, true] {
        let env = Env::new();
        let mem = mem_of::<i32>(&[10, 10, 10, 10, 10, 10]);
        let t = ValueType::Int32;
        let mut r = if from_list {
            env.first(&mem, req(t, Op::Eq, "10", "", true))
        } else {
            env.first(&mem, req(t, Op::Any, "", "", true))
        };
        assert_eq!(r.count(), 6);

        put(&mem, BASE + 4, 15i32); // +5
        put(&mem, BASE + 8, 7i32); // -3
        put(&mem, BASE + 12, 11i32); // +1
        let check = |op, v: &str, want: &[u64]| {
            let mut copy = Results::new(r.ty, r.aligned, r.scans, clone_segments(&r));
            env.next(&mem, &mut copy, req(t, op, v, "", true));
            assert_eq!(addrs(&copy), at(want, 4), "{op:?} from_list={from_list}");
        };
        check(Op::Changed, "", &[1, 2, 3]);
        check(Op::Unchanged, "", &[0, 4, 5]);
        check(Op::Increased, "", &[1, 3]);
        check(Op::Decreased, "", &[2]);
        check(Op::IncreasedBy, "5", &[1]);
        check(Op::DecreasedBy, "3", &[2]);
        check(Op::Eq, "11", &[3]);

        // Chained: the new values become "previous".
        env.next(&mem, &mut r, req(t, Op::Increased, "", "", true));
        put(&mem, BASE + 4, 16i32);
        env.next(&mem, &mut r, req(t, Op::IncreasedBy, "1", "", true));
        assert_eq!(addrs(&r), at(&[1], 4));
        assert_eq!(r.scans, 3);
        assert_eq!(r.page(0, 1)[0].1, 16i32.to_le_bytes());
    }
}

fn clone_segments(r: &Results) -> Vec<Segment> {
    r.segments
        .iter()
        .map(|s| match s {
            Segment::Dense {
                base,
                owned,
                bytes,
                bits,
                count,
            } => Segment::Dense {
                base: *base,
                owned: *owned,
                bytes: bytes.clone(),
                bits: bits.clone(),
                count: *count,
            },
            Segment::Sparse { addrs, vals } => Segment::Sparse {
                addrs: addrs.clone(),
                vals: vals.clone(),
            },
        })
        .collect()
}

#[test]
fn wrapping_by_on_unsigned() {
    let env = Env::new();
    let mem = mem_of::<u8>(&[250, 3]);
    let mut r = env.first(&mem, req(ValueType::Uint8, Op::Any, "", "", true));
    put(&mem, BASE, 2u8); // 250 + 8 wraps to 2
    put(&mem, BASE + 1, 255u8); // 3 - 4 wraps to 255
    let mut up = Results::new(r.ty, r.aligned, r.scans, clone_segments(&r));
    env.next(
        &mem,
        &mut up,
        req(ValueType::Uint8, Op::IncreasedBy, "8", "", true),
    );
    assert_eq!(addrs(&up), at(&[0], 1));
    env.next(
        &mem,
        &mut r,
        req(ValueType::Uint8, Op::DecreasedBy, "4", "", true),
    );
    assert_eq!(addrs(&r), at(&[1], 1));
}

#[test]
fn unaligned_finds_odd_offsets() {
    let env = Env::new();
    let mut bytes = vec![0u8; 64];
    bytes[5..9].copy_from_slice(&1234i32.to_le_bytes());
    let mem = FakeMemory::new().with_region(BASE, bytes);
    let aligned = env.first(&mem, req(ValueType::Int32, Op::Eq, "1234", "", true));
    assert_eq!(aligned.count(), 0);
    let unaligned = env.first(&mem, req(ValueType::Int32, Op::Eq, "1234", "", false));
    assert_eq!(addrs(&unaligned), vec![BASE + 5]);
}

#[test]
fn values_across_chunk_boundaries() {
    let env = Env::new();
    let mut bytes = vec![0u8; CHUNK * 2 + 4096];
    // Straddles the first boundary: only visible through the overlap bytes.
    bytes[CHUNK - 2..CHUNK + 2].copy_from_slice(&777i32.to_le_bytes());
    // Last aligned value of the region.
    let end = bytes.len();
    bytes[end - 4..].copy_from_slice(&777i32.to_le_bytes());
    let mem = FakeMemory::new().with_region(BASE, bytes);

    let mut r = env.first(&mem, req(ValueType::Int32, Op::Eq, "777", "", false));
    let want = vec![BASE + CHUNK as u64 - 2, BASE + end as u64 - 4];
    assert_eq!(addrs(&r), want);
    env.next(
        &mem,
        &mut r,
        req(ValueType::Int32, Op::Unchanged, "", "", false),
    );
    assert_eq!(addrs(&r), want);

    // Same through a snapshot (dense) in unaligned mode.
    let mut r = env.first(&mem, req(ValueType::Int32, Op::Any, "", "", false));
    put(&mem, BASE + CHUNK as u64 - 2, 778i32);
    env.next(
        &mem,
        &mut r,
        req(ValueType::Int32, Op::IncreasedBy, "1", "", false),
    );
    assert_eq!(addrs(&r), vec![BASE + CHUNK as u64 - 2]);
}

#[test]
fn short_reads_are_not_errors() {
    let env = Env::new();
    let mut bytes = vec![0u8; CHUNK * 2];
    for off in [0x100, 0x2000, CHUNK + 0x10] {
        bytes[off..off + 4].copy_from_slice(&42i32.to_le_bytes());
    }
    let mem = FakeMemory::new().with_region(BASE, bytes);
    // The read of chunk 0 stops at the hole, so 0x2000 is lost; chunk 1 is unaffected.
    mem.add_hole(BASE + 0x1000, BASE + 0x3000);
    let mut r = env.first(&mem, req(ValueType::Int32, Op::Eq, "42", "", true));
    assert_eq!(addrs(&r), vec![BASE + 0x100, BASE + CHUNK as u64 + 0x10]);

    // Memory gone at rescan time drops the matches in it.
    mem.add_hole(BASE + CHUNK as u64, BASE + 2 * CHUNK as u64);
    env.next(
        &mem,
        &mut r,
        req(ValueType::Int32, Op::Unchanged, "", "", true),
    );
    assert_eq!(addrs(&r), vec![BASE + 0x100]);
}

#[test]
fn dense_and_sparse_segments() {
    let env = Env::new();
    let n = CHUNK / 4 * 2; // two chunks of i32
    let mem = mem_of::<i32>(&vec![1; n]);
    let mut r = env.first(&mem, req(ValueType::Int32, Op::Any, "", "", true));
    assert_eq!(r.count(), n as u64);
    assert!(
        r.segments
            .iter()
            .all(|s| matches!(s, Segment::Dense { .. }))
    );

    // Almost everything unchanged: stays dense.
    put(&mem, BASE + 8, 2i32);
    env.next(
        &mem,
        &mut r,
        req(ValueType::Int32, Op::Unchanged, "", "", true),
    );
    assert_eq!(r.count(), n as u64 - 1);
    assert!(
        r.segments
            .iter()
            .all(|s| matches!(s, Segment::Dense { .. }))
    );
    let page = r.page(1, 3);
    assert_eq!(
        page.iter().map(|p| p.0).collect::<Vec<_>>(),
        at(&[1, 3, 4], 4)
    );
    // Paging continues across the segment boundary.
    let tail = r.page(r.count() - 2, 10);
    assert_eq!(
        tail.iter().map(|p| p.0).collect::<Vec<_>>(),
        at(&[n as u64 - 2, n as u64 - 1], 4)
    );

    // Few changes: converts to sparse.
    put(&mem, BASE + 12, 5i32);
    put(&mem, BASE + CHUNK as u64 + 4, 5i32);
    env.next(
        &mem,
        &mut r,
        req(ValueType::Int32, Op::Changed, "", "", true),
    );
    assert_eq!(addrs(&r), vec![BASE + 12, BASE + CHUNK as u64 + 4]);
    assert!(
        r.segments
            .iter()
            .all(|s| matches!(s, Segment::Sparse { .. }))
    );
    assert_eq!(r.page(0, 1)[0].1, 5i32.to_le_bytes());
}

#[test]
fn budget_and_cancel() {
    let mut env = Env::new();
    let mem = mem_of::<i32>(&vec![1; 1 << 20]);
    env.budget = 1024;
    let err = first_scan(
        &env.ctx(&mem),
        &req(ValueType::Int32, Op::Eq, "1", "", true),
    );
    assert_eq!(err.err(), Some(ScanError::TooMany));

    env.budget = u64::MAX;
    let r = env.first(&mem, req(ValueType::Int32, Op::Eq, "1", "", true));
    // A stop during a rescan leaves the segments not yet visited as they were.
    // (rescan() clears the flag when it starts, so drive the visitor directly.)
    let ctx = env.ctx(&mem);
    ctx.progress.cancel.store(true, Relaxed);
    let mut segs = clone_segments(&r);
    let q = prepare::<i32>(&req(ValueType::Int32, Op::Changed, "", "", true)).unwrap();
    with_pred(
        &q,
        Again {
            ctx: &ctx,
            segs: &mut segs,
            step: 4,
            block: Some(false),
        },
    );
    assert_eq!(
        Results::new(r.ty, r.aligned, r.scans, segs).count(),
        r.count()
    );
}

#[test]
fn snapshot_cost_counts_bytes_and_bits() {
    let mem = mem_of::<i32>(&vec![0; 1024]);
    let regions = mem.regions().unwrap();
    assert_eq!(
        snapshot_cost(&regions, &req(ValueType::Int32, Op::Any, "", "", true)),
        4096 + 16 * 8
    );
}

#[test]
fn checks_requests() {
    let env = Env::new();
    let mem = mem_of::<i32>(&[1]);
    let r = env.first(&mem, req(ValueType::Int32, Op::Eq, "1", "", true));
    let t = ValueType::Int32;
    assert!(check(&req(t, Op::Changed, "", "", true), None).is_err());
    assert!(check(&req(t, Op::Eq, "", "", true), None).is_err());
    assert!(check(&req(t, Op::Range, "1", "", true), None).is_err());
    assert!(check(&req(t, Op::Eq, "1.5", "", true), None).is_err());
    assert!(check(&req(t, Op::Any, "", "", true), Some(&r)).is_err());
    assert!(check(&req(ValueType::Int16, Op::Eq, "1", "", true), Some(&r)).is_err());
    assert!(check(&req(t, Op::Eq, "1", "", false), Some(&r)).is_err());
    assert!(check(&req(t, Op::Changed, "", "", true), Some(&r)).is_ok());
    assert!(check(&req(t, Op::Any, "", "", true), None).is_ok());
}

#[test]
fn not_inverts_value_and_relative_searches() {
    let env = Env::new();
    let mem = mem_of::<i32>(&[1, 2, 3, 2]);
    let t = ValueType::Int32;
    let r = env.first(
        &mem,
        Request {
            not: true,
            ..req(t, Op::Range, "2", "3", true)
        },
    );
    assert_eq!(addrs(&r), at(&[0], 4));

    let mut r = env.first(&mem, req(t, Op::Any, "", "", true));
    put(&mem, BASE + 4, 9i32);
    env.next(
        &mem,
        &mut r,
        Request {
            not: true,
            ..req(t, Op::Unchanged, "", "", true)
        },
    );
    assert_eq!(addrs(&r), at(&[1], 4));
    assert!(
        check(
            &Request {
                not: true,
                ..req(t, Op::Any, "", "", true)
            },
            None
        )
        .is_err()
    );
}

#[test]
fn start_and_stop_limit_the_first_scan() {
    let env = Env::new();
    let mem = mem_of::<i32>(&[7; 8]);
    let t = ValueType::Int32;
    let r = env.first(
        &mem,
        Request {
            start: Some(format!("{:x}", BASE + 6)), // rounded up to BASE + 8
            end: Some(format!("0x{:x}", BASE + 20)),
            ..req(t, Op::Eq, "7", "", true)
        },
    );
    assert_eq!(addrs(&r), at(&[2, 3, 4], 4));
    let bad = Request {
        start: Some("0x20".into()),
        end: Some("0x10".into()),
        ..req(t, Op::Eq, "7", "", true)
    };
    assert!(check(&bad, None).is_err());
}
