use super::*;
use crate::memory::FakeMemory;
use crate::value::{Num, Rounding, format_bytes};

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
        ..Default::default()
    }
}

/// A single-type first scan.
fn first_scan(ctx: &Ctx, req: &Request) -> Result<Results, ScanError> {
    Ok(first_scan_set(ctx, req)?.parts.remove(0))
}

/// A single-type rescan, comparing with `first` when given.
fn rescan(
    ctx: &Ctx,
    req: &Request,
    results: &mut Results,
    first: Option<&Results>,
) -> Result<(), ScanError> {
    let mut set = set_of(results.clone());
    let base = first.map(|f| set_of(f.clone()));
    let out = rescan_set(ctx, req, &mut set, base.as_ref());
    *results = set.parts.remove(0);
    out
}

struct Env {
    job: TestJob,
    budget: u64,
}

impl Env {
    fn new() -> Self {
        Self {
            job: TestJob::new(),
            budget: u64::MAX,
        }
    }

    fn ctx<'a>(&'a self, mem: &'a FakeMemory) -> Ctx<'a> {
        self.job.ctx(mem, self.budget)
    }

    fn first(&self, mem: &FakeMemory, r: Request) -> Results {
        first_scan(&self.ctx(mem), &r).unwrap()
    }

    fn next(&self, mem: &FakeMemory, res: &mut Results, r: Request) {
        rescan(&self.ctx(mem), &r, res, None).unwrap();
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
    assert_eq!(find(Op::Ne, "1.5", ""), at(&[1, 2, 3], 4)); // NaN matches nothing

    let mode = |r: Rounding, v: &str| {
        let q = Request {
            rounding: r,
            ..req(t, Op::Eq, v, "", true)
        };
        addrs(&env.first(&mem, q))
    };
    assert_eq!(mode(Rounding::Extreme, "1.5"), at(&[0, 1], 4));
    assert_eq!(mode(Rounding::Truncated, "1.5"), at(&[1], 4));
    assert_eq!(mode(Rounding::Truncated, "99"), at(&[3], 4));

    let mem = mem_of::<f64>(&[2.5, 2.25]);
    let r = env.first(&mem, req(ValueType::Float64, Op::Eq, "2.25", "", true));
    assert_eq!(addrs(&r), at(&[1], 8));
}

#[test]
fn fixed_point_scans() {
    use crate::value::Fixed;
    let env = Env::new();
    let fx = |v: f64| Fixed((v * 65536.0).round() as i64);
    let mem = mem_of(&[fx(100.0), fx(97.5), fx(99.6), fx(-1.55), fx(97.56)]);
    let t = ValueType::Fixed;
    let find = |op, v: &str, v2: &str| addrs(&env.first(&mem, req(t, op, v, v2, true)));
    assert_eq!(find(Op::Eq, "100", ""), at(&[0, 2], 8)); // 99.6 is within 100 ± 0.5
    assert_eq!(find(Op::Eq, "97.5", ""), at(&[1], 8));
    assert_eq!(find(Op::Eq, "-1.5", ""), Vec::<u64>::new());
    assert_eq!(find(Op::Lt, "0", ""), at(&[3], 8));
    assert_eq!(find(Op::Gt, "99", ""), at(&[0, 2], 8));
    assert_eq!(find(Op::Range, "98", "97"), at(&[1, 4], 8));
    assert_eq!(find(Op::Ne, "97.5", ""), at(&[0, 2, 3, 4], 8));
    let trunc = Request {
        rounding: Rounding::Truncated,
        ..req(t, Op::Eq, "97.5", "", true)
    };
    assert_eq!(addrs(&env.first(&mem, trunc)), at(&[1, 4], 8));

    let mut r = env.first(&mem, req(t, Op::Any, "", "", true));
    put(&mem, BASE, fx(97.5)); // -2.5
    put(&mem, BASE + 8, fx(98.5)); // +1
    let mut by = r.clone();
    env.next(&mem, &mut by, req(t, Op::DecreasedBy, "2.5", "", true));
    assert_eq!(addrs(&by), at(&[0], 8));
    env.next(&mem, &mut r, req(t, Op::Changed, "", "", true));
    assert_eq!(addrs(&r), at(&[0, 1], 8));
    assert_eq!(format_bytes(t, &r.page(0, 1)[0].1), "97.5");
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
            let mut copy = r.clone();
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
        assert_eq!(r.page(0, 1)[0].1, 16i32.to_le_bytes());
    }
}

/// One type's results as a scan of it; the tests' scans are aligned.
fn set_of(r: Results) -> ScanSet {
    ScanSet {
        ty: r.ty,
        aligned: true,
        scans: 1,
        parts: vec![r],
        stopped: None,
    }
}

#[test]
fn wrapping_by_on_unsigned() {
    let env = Env::new();
    let mem = mem_of::<u8>(&[250, 3]);
    let mut r = env.first(&mem, req(ValueType::Uint8, Op::Any, "", "", true));
    put(&mem, BASE, 2u8); // 250 + 8 wraps to 2
    put(&mem, BASE + 1, 255u8); // 3 - 4 wraps to 255
    let mut up = r.clone();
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
    let all = addrs(&r);
    for off in [0, 63, 64, 65, 200, all.len() - 70] {
        let page: Vec<u64> = r.page(off as u64, 70).into_iter().map(|p| p.0).collect();
        assert_eq!(page, all[off..(off + 70).min(all.len())], "offset {off}");
    }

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
    let ctx = env.ctx(&mem);
    ctx.progress.cancel();
    let mut segs = r.segments.clone();
    let q = prepare::<i32>(&req(ValueType::Int32, Op::Changed, "", "", true)).unwrap();
    with_pred(
        &q,
        Again {
            ctx: &ctx,
            segs: &mut segs,
            todo: &mut vec![true; r.segments.len()],
            lay: Layout { size: 4, step: 4 },
            block: Some(false),
            first: None,
        },
    );
    assert_eq!(Results::new(r.ty, r.layout(), segs).count(), r.count());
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
    assert!(check(&req(t, Op::Any, "", "", true), Some(&set_of(r.clone()))).is_err());
    assert!(
        check(
            &req(ValueType::Int16, Op::Eq, "1", "", true),
            Some(&set_of(r.clone()))
        )
        .is_err()
    );
    assert!(check(&req(t, Op::Eq, "1", "", false), Some(&set_of(r.clone()))).is_err());
    assert!(check(&req(t, Op::Changed, "", "", true), Some(&set_of(r.clone()))).is_ok());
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

#[test]
fn compare_to_first_scan() {
    for first_op in [Op::Any, Op::Gt] {
        let env = Env::new();
        let mem = mem_of::<i32>(&[10, 10, 10, 10]);
        let t = ValueType::Int32;
        let mut r = env.first(&mem, req(t, first_op, "0", "", true));
        let first = r.clone();
        put(&mem, BASE, 11i32); // 10 -> 11 -> 10: changed twice, same as first
        env.next(&mem, &mut r, req(t, Op::Changed, "", "", true));
        assert_eq!(addrs(&r), at(&[0], 4));
        put(&mem, BASE, 10i32);

        let mut vs_prev = r.clone();
        env.next(&mem, &mut vs_prev, req(t, Op::Unchanged, "", "", true));
        assert_eq!(addrs(&vs_prev).len(), 0, "{first_op:?}");

        let cf = Request {
            compare_first: true,
            ..req(t, Op::Unchanged, "", "", true)
        };
        rescan(&env.ctx(&mem), &cf, &mut r, Some(&first)).unwrap();
        assert_eq!(addrs(&r), at(&[0], 4), "{first_op:?}");
        // Previous values become the current ones, as after any scan.
        assert_eq!(r.page(0, 1)[0].1, 10i32.to_le_bytes());
    }
}

#[test]
fn region_filter_selects_regions() {
    use crate::maps::Tri;
    let env = Env::new();
    // FakeMemory regions are anonymous rw: writable, not executable, not copy-on-write.
    let mem = mem_of::<i32>(&[5]);
    let only_exec = Request {
        regions: RegionFilter {
            writable: Tri::Any,
            executable: Tri::Yes,
            copy_on_write: Tri::Any,
        },
        ..req(ValueType::Int32, Op::Eq, "5", "", true)
    };
    assert_eq!(env.first(&mem, only_exec).count(), 0);
    let no_cow = Request {
        regions: RegionFilter {
            copy_on_write: Tri::No,
            ..RegionFilter::default()
        },
        ..req(ValueType::Int32, Op::Eq, "5", "", true)
    };
    assert_eq!(env.first(&mem, no_cow).count(), 1);
}

#[test]
fn alignment_and_last_digits() {
    let env = Env::new();
    let vals: Vec<u32> = vec![7; 64];
    let mem = mem_of::<u32>(&vals);
    let with = |aligned: bool, alignment: Option<&str>, digits: Option<&str>, op: Op| {
        let q = Request {
            alignment: alignment.map(Into::into),
            last_digits: digits.map(Into::into),
            ..req(ValueType::Uint32, op, "7", "", aligned)
        };
        addrs(&env.first(&mem, q))
    };
    let base = BASE;
    let every = |m: u64, r: u64, step: u64| -> Vec<u64> {
        (0..256u64)
            .step_by(step as usize)
            .map(|o| base + o)
            .filter(|a| a % m == r && a + 4 <= base + 256)
            .collect()
    };
    // Sparse (value) and dense (unknown value) segments.
    for op in [Op::Eq, Op::Any] {
        assert_eq!(with(true, Some("0x10"), None, op), every(0x10, 0, 4));
        assert_eq!(with(true, None, Some("8"), op), every(0x10, 8, 4));
        assert_eq!(with(true, None, Some("0x24"), op), every(0x100, 0x24, 4));
    }
    let r = Request {
        last_digits: Some("3".into()),
        ..req(ValueType::Uint32, Op::Any, "", "", false)
    };
    assert_eq!(addrs(&env.first(&mem, r)), every(0x10, 3, 1));
    let bad = |a: Option<&str>, d: Option<&str>| {
        let r = Request {
            alignment: a.map(Into::into),
            last_digits: d.map(Into::into),
            ..req(ValueType::Uint32, Op::Eq, "7", "", true)
        };
        check(&r, None).unwrap_err()
    };
    assert!(bad(None, Some("3")).contains("multiple of the type size"));
    assert!(bad(Some("4"), Some("8")).contains("either"));
    assert!(bad(Some("0"), None).contains("at least 1"));
    assert!(bad(None, Some("123456789")).contains("1 to 8"));
    assert!(bad(None, Some("0x0x10")).contains("1 to 8"));
}

#[test]
fn byte_arrays_with_wildcards() {
    let env = Env::new();
    // Overlapping hits ("aa aa" in "aa aa aa"), a wildcard, and a hit across the chunk
    // boundary.
    let mut b = vec![0u8; CHUNK + 64];
    b[10..13].copy_from_slice(&[0xaa, 0xaa, 0xaa]);
    b[100..104].copy_from_slice(&[0x12, 0x77, 0x34, 0x56]);
    b[200..204].copy_from_slice(&[0x12, 0x88, 0x34, 0x56]);
    b[CHUNK - 2..CHUNK + 2].copy_from_slice(&[0x12, 0x99, 0x34, 0x56]);
    let mem = FakeMemory::new().with_region(BASE, b);
    let t = ValueType::Bytes;
    let find = |op, v: &str| addrs(&env.first(&mem, req(t, op, v, "", true)));
    assert_eq!(find(Op::Eq, "aa aa"), vec![BASE + 10, BASE + 11]);
    let hits = vec![BASE + 100, BASE + 200, BASE + CHUNK as u64 - 2];
    assert_eq!(find(Op::Eq, "12 ?? 34 56"), hits);
    // Wildcard first: memmem runs on the longest literal run.
    assert_eq!(
        find(Op::Eq, "?? 34 56"),
        vec![BASE + 101, BASE + 201, BASE + CHUNK as u64 - 1]
    );

    let mut r = env.first(&mem, req(t, Op::Eq, "12 ?? 34 56", "", true));
    assert_eq!(r.size, 4);
    let page = r.page(0, 10);
    assert_eq!(format_bytes(t, &page[0].1), "12 77 34 56");
    mem.write_at(BASE + 201, &[0x00]).unwrap();
    env.next(&mem, &mut r, req(t, Op::Changed, "", "", true));
    assert_eq!(addrs(&r), vec![BASE + 200]);
    // A next scan with a new value of the same length.
    let mut r = env.first(&mem, req(t, Op::Eq, "12 ?? 34 56", "", true));
    env.next(&mem, &mut r, req(t, Op::Eq, "12 99 ?? ??", "", true));
    assert_eq!(addrs(&r), vec![BASE + CHUNK as u64 - 2]);
}

#[test]
fn strings_utf8_and_utf16() {
    let env = Env::new();
    let mut b = vec![0u8; 256];
    b[3..8].copy_from_slice(b"Hello");
    let wide: Vec<u8> = "Hello".encode_utf16().flat_map(u16::to_le_bytes).collect();
    b[64..74].copy_from_slice(&wide);
    b[129..139].copy_from_slice(&wide); // odd address: only unaligned finds it
    let mem = FakeMemory::new().with_region(BASE, b);
    let first = |t, v: &str, aligned| addrs(&env.first(&mem, req(t, Op::Eq, v, "", aligned)));
    assert_eq!(first(ValueType::Utf8, "Hello", true), vec![BASE + 3]);
    assert_eq!(first(ValueType::Utf16, "Hello", true), vec![BASE + 64]);
    assert_eq!(
        first(ValueType::Utf16, "Hello", false),
        vec![BASE + 64, BASE + 129]
    );
    let r = env.first(&mem, req(ValueType::Utf16, Op::Eq, "Hello", "", true));
    assert_eq!(format_bytes(ValueType::Utf16, &r.page(0, 1)[0].1), "Hello");
    let any_case = |t, v: &str| {
        let q = Request {
            case_sensitive: false,
            ..req(t, Op::Eq, v, "", false)
        };
        addrs(&env.first(&mem, q))
    };
    assert_eq!(any_case(ValueType::Utf8, "hELLO"), vec![BASE + 3]);
    assert_eq!(
        any_case(ValueType::Utf16, "HELLO"),
        vec![BASE + 64, BASE + 129]
    );

    let mut r = env.first(&mem, req(ValueType::Utf8, Op::Eq, "Hello", "", true));
    env.next(
        &mem,
        &mut r,
        req(ValueType::Utf8, Op::Unchanged, "", "", true),
    );
    assert_eq!(r.count(), 1);
    mem.write_at(BASE + 3, b"J").unwrap();
    let mut q = req(ValueType::Utf8, Op::Eq, "Hello", "", true);
    q.not = true;
    env.next(&mem, &mut r, q);
    assert_eq!(addrs(&r), vec![BASE + 3]);
}

#[test]
fn byte_checks() {
    let env = Env::new();
    let mem = FakeMemory::new().with_region(BASE, b"abcdef".to_vec());
    let r = env.first(&mem, req(ValueType::Utf8, Op::Eq, "abc", "", true));
    let bad = |op, v: &str, prev: Option<&Results>| {
        let prev = prev.map(|r| set_of(r.clone()));
        check(&req(ValueType::Utf8, op, v, "", true), prev.as_ref()).unwrap_err()
    };
    assert!(bad(Op::Gt, "a", None).contains("byte arrays and strings support"));
    assert!(bad(Op::Any, "", None).contains("byte arrays and strings support"));
    assert!(bad(Op::Eq, "", None).contains("empty"));
    assert!(bad(Op::Eq, "abcd", Some(&r)).contains("length is fixed"));
    assert!(
        check(
            &req(ValueType::Utf8, Op::Eq, "xyz", "", true),
            Some(&set_of(r.clone()))
        )
        .is_ok()
    );
    assert!(
        check(
            &req(ValueType::Utf8, Op::Changed, "", "", true),
            Some(&set_of(r.clone()))
        )
        .is_ok()
    );
}

#[test]
fn all_types_in_one_scan() {
    let env = Env::new();
    // 100 as int32 at 0 (so also as byte, 2 and 8 bytes), as float32 at 8, and as uint8 at
    // 16 followed by zeros.
    let mut b = vec![0u8; 64];
    b[0..4].copy_from_slice(&100i32.to_le_bytes());
    b[8..12].copy_from_slice(&100f32.to_le_bytes());
    b[16] = 100;
    let mem = FakeMemory::new().with_region(BASE, b);
    let ctx = env.ctx(&mem);
    let all = |op, v: &str| req(ValueType::All, op, v, "", true);
    let set = first_scan_set(&ctx, &all(Op::Eq, "100")).unwrap();
    let found: Vec<_> = set
        .page(0, 100)
        .into_iter()
        .map(|(t, size, a, _)| (t, size, a - BASE))
        .collect();
    assert_eq!(
        found,
        vec![
            (ValueType::Uint8, 1, 0),
            (ValueType::Uint8, 1, 16),
            (ValueType::Int16, 2, 0),
            (ValueType::Int16, 2, 16),
            (ValueType::Int32, 4, 0),
            (ValueType::Int32, 4, 16),
            (ValueType::Int64, 8, 0),
            (ValueType::Int64, 8, 16),
            (ValueType::Float32, 4, 8),
        ]
    );
    assert_eq!(set.count(), 9);
    assert_eq!(set.page(3, 2).len(), 2);
    assert_eq!(set.page(3, 2)[0].2, BASE + 16);

    // A decimal fits only the float types; the integer parts are dropped on a next scan.
    assert!(check(&all(Op::Eq, "1.5"), None).is_ok());
    assert!(check(&all(Op::Eq, "x"), None).is_err());
    assert!(check(&all(Op::Any, ""), None).is_err());
    let mut set = first_scan_set(&ctx, &all(Op::Eq, "100")).unwrap();
    rescan_set(&ctx, &all(Op::Eq, "100.0"), &mut set, None).unwrap();
    assert_eq!(set.count(), 1);
    assert_eq!(set.scans, 2);

    // A changed int32 drops out of an unchanged rescan; the others stay.
    let mut set = first_scan_set(&ctx, &all(Op::Eq, "100")).unwrap();
    put(&mem, BASE, 5i32);
    rescan_set(&ctx, &all(Op::Unchanged, ""), &mut set, None).unwrap();
    assert_eq!(set.count(), 5);
}

#[test]
fn rescan_against_a_saved_scan() {
    let env = Env::new();
    let mem = mem_of::<i32>(&[1, 2, 3]);
    let ctx = env.ctx(&mem);
    let t = ValueType::Int32;
    let mut set = first_scan_set(&ctx, &req(t, Op::Gt, "0", "", true)).unwrap();
    let saved = set.clone();
    put(&mem, BASE, 9i32);
    rescan_set(&ctx, &req(t, Op::Changed, "", "", true), &mut set, None).unwrap();
    put(&mem, BASE, 1i32);
    // Against the previous scan (9 -> 1) it changed, against the saved one it did not.
    let mut prev = set.clone();
    rescan_set(&ctx, &req(t, Op::Unchanged, "", "", true), &mut prev, None).unwrap();
    assert_eq!(prev.count(), 0);
    rescan_set(
        &ctx,
        &req(t, Op::Unchanged, "", "", true),
        &mut set,
        Some(&saved),
    )
    .unwrap();
    assert_eq!(set.count(), 1);
}

mod files {
    use super::*;
    use crate::maps::RangeSet;
    use crate::scan::file::{Loaded, Origin, read_set, write_set};

    const BASE2: u64 = 0x80000;

    fn saved(set: &ScanSet) -> Vec<u8> {
        let mut out = Vec::new();
        let origin = Origin {
            process: "game.exe",
            pid: 7,
        };
        write_set(&mut out, set, origin, &Progress::default()).unwrap();
        out
    }

    fn readable(mem: &FakeMemory) -> RangeSet {
        RangeSet::merge(mem.regions().unwrap().iter().map(|r| (r.start, r.end)))
    }

    fn load(file: &[u8], mem: &FakeMemory) -> Result<Loaded, String> {
        read_set(
            &mut &file[..],
            Some(&readable(mem)),
            u64::MAX,
            &Progress::default(),
        )
        .map_err(|e| e.to_string())
    }

    fn same(a: &ScanSet, b: &ScanSet) {
        assert_eq!((a.ty, a.aligned, a.scans), (b.ty, b.aligned, b.scans));
        assert_eq!(a.page(0, usize::MAX), b.page(0, usize::MAX));
    }

    /// Two regions of int32s: 0..n at BASE and 1000.. at BASE2.
    fn two_regions(n: usize) -> FakeMemory {
        let a: Vec<i32> = (0..n as i32).collect();
        let b: Vec<i32> = (1000..1000 + n as i32).collect();
        FakeMemory::new()
            .with_region(BASE, bytes_of(&a))
            .with_region(BASE2, bytes_of(&b))
    }

    #[test]
    fn dense_sparse_and_all_round_trip() {
        let env = Env::new();
        let mem = two_regions(1000);
        let ctx = env.ctx(&mem);
        let t = ValueType::Int32;
        let dense = first_scan_set(&ctx, &req(t, Op::Any, "", "", true)).unwrap();
        let mut sparse = first_scan_set(&ctx, &req(t, Op::Eq, "5", "", false)).unwrap();
        rescan_set(
            &ctx,
            &req(t, Op::Unchanged, "", "", false),
            &mut sparse,
            None,
        )
        .unwrap();
        let all = first_scan_set(&ctx, &req(ValueType::All, Op::Eq, "1001", "", true)).unwrap();
        let bytes = req(ValueType::Bytes, Op::Eq, "e9 03", "", false);
        let text = first_scan_set(&ctx, &bytes).unwrap();
        assert!(matches!(dense.parts[0].segments[0], Segment::Dense { .. }));
        assert!(matches!(
            sparse.parts[0].segments[0],
            Segment::Sparse { .. }
        ));
        assert!(all.parts.len() > 1 && all.count() > 0 && text.count() == 1);
        for set in [&dense, &sparse, &all, &text] {
            let l = load(&saved(set), &mem).unwrap();
            same(set, &l.set);
            assert_eq!((l.kept, l.dropped), (set.count(), 0));
        }
        // Without a process the file is only checked.
        let l = read_set(
            &mut &saved(&dense)[..],
            None,
            u64::MAX,
            &Progress::default(),
        )
        .unwrap();
        assert_eq!(l.set.count(), 0);
    }

    #[test]
    fn load_drops_what_is_no_longer_mapped() {
        let env = Env::new();
        let mem = two_regions(1000);
        let t = ValueType::Int32;
        let set = first_scan_set(&env.ctx(&mem), &req(t, Op::Any, "", "", true)).unwrap();
        let file = saved(&set);

        // The second region is gone.
        let one = FakeMemory::new().with_region(BASE, vec![0; 4000]);
        let l = load(&file, &one).unwrap();
        assert_eq!((l.kept, l.dropped), (1000, 1000));
        assert!(l.set.page(0, usize::MAX).iter().all(|p| p.2 < BASE2));

        // The first region shrank: the dense chunk keeps its readable half, dense since
        // that is cheaper here.
        let half = FakeMemory::new()
            .with_region(BASE, vec![0; 2000])
            .with_region(BASE2, vec![0; 4000]);
        let l = load(&file, &half).unwrap();
        assert_eq!((l.kept, l.dropped), (1500, 500));
        assert!(matches!(
            l.set.parts[0].segments[0],
            Segment::Dense { count: 500, .. }
        ));
        // Previous values come from the file.
        assert_eq!(l.set.page(1, 1)[0].3, 1i32.to_le_bytes());
        assert!(
            l.set
                .page(0, usize::MAX)
                .iter()
                .all(|p| p.2 < BASE + 2000 || p.2 >= BASE2)
        );

        // Only a few positions left readable: sparse is cheaper.
        let few = FakeMemory::new()
            .with_region(BASE, vec![0; 40])
            .with_region(BASE2, vec![0; 4000]);
        let l = load(&file, &few).unwrap();
        assert_eq!((l.kept, l.dropped), (1010, 990));
        assert!(matches!(l.set.parts[0].segments[0], Segment::Sparse { .. }));
    }

    #[test]
    fn a_next_scan_after_loading_compares_with_the_file() {
        let env = Env::new();
        let mem = two_regions(100);
        let t = ValueType::Int32;
        let set = first_scan_set(&env.ctx(&mem), &req(t, Op::Any, "", "", true)).unwrap();
        let file = saved(&set);
        put(&mem, BASE + 8, 77i32);
        put(&mem, BASE2 + 4, 5i32);
        let mut l = load(&file, &mem).unwrap().set;
        let ctx = env.ctx(&mem);
        rescan_set(&ctx, &req(t, Op::Changed, "", "", true), &mut l, None).unwrap();
        let found: Vec<u64> = l.page(0, 10).iter().map(|p| p.2).collect();
        assert_eq!(found, vec![BASE + 8, BASE2 + 4]);
        assert_eq!(l.scans, 2);
    }

    #[test]
    fn bad_files_are_refused() {
        let env = Env::new();
        let mem = two_regions(100);
        let t = ValueType::Int32;
        let set = first_scan_set(&env.ctx(&mem), &req(t, Op::Any, "", "", true)).unwrap();
        let file = saved(&set);
        let err = |f: &[u8]| load(f, &mem).err().unwrap();
        assert!(err(&file[..file.len() - 1]).contains("ends early"));
        assert!(err(b"hello world, not results").contains("not a dowser"));
        let mut more = file.clone();
        more.push(0);
        assert!(err(&more).contains("after the results"));
        // The first dense segment claims 8 bytes fewer than its bitmap covers.
        let header = 16 + u32::from_le_bytes(file[12..16].try_into().unwrap()) as usize;
        let at = header + 1 + 24;
        let nbytes = u64::from_le_bytes(file[at..at + 8].try_into().unwrap());
        let mut bad = file.clone();
        bad[at..at + 8].copy_from_slice(&(nbytes - 8).to_le_bytes());
        bad.drain(header + 41..header + 49);
        assert!(err(&bad).contains("bitmap"));
        // Too big for the budget.
        let r = read_set(
            &mut &file[..],
            Some(&readable(&mem)),
            10,
            &Progress::default(),
        );
        assert!(
            r.err()
                .unwrap()
                .to_string()
                .contains("not enough free memory")
        );
    }
}

/// A stopped relative rescan, run again, filters only the segments it did not reach.
#[test]
fn stopped_relative_rescan_run_again() {
    struct CancelAfterRead<'a> {
        inner: &'a FakeMemory,
        progress: &'a Progress,
    }
    impl Memory for CancelAfterRead<'_> {
        fn regions(&self) -> std::io::Result<Vec<crate::maps::Region>> {
            self.inner.regions()
        }
        fn read_at(&self, addr: u64, buf: &mut [u8]) -> usize {
            let n = self.inner.read_at(addr, buf);
            self.progress.cancel();
            n
        }
        fn write_at(&self, addr: u64, buf: &[u8]) -> std::io::Result<()> {
            self.inner.write_at(addr, buf)
        }
        fn alive(&self) -> bool {
            true
        }
    }
    let n = 2 * CHUNK / 4;
    let mem = mem_of::<i32>(&vec![0; n]);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    let progress = Progress::default();
    let ctx = Ctx {
        mem: &mem,
        pool: &pool,
        progress: &progress,
        budget: u64::MAX,
    };
    let mut set = first_scan_set(&ctx, &req(ValueType::Int32, Op::Any, "", "", true)).unwrap();
    assert_eq!(set.count(), n as u64);
    mem.write_at(BASE, &bytes_of::<i32>(&vec![1; n])).unwrap();
    let stopper = CancelAfterRead {
        inner: &mem,
        progress: &progress,
    };
    let ctx2 = Ctx {
        mem: &stopper,
        pool: &pool,
        progress: &progress,
        budget: u64::MAX,
    };
    let inc = req(ValueType::Int32, Op::Increased, "", "", true);
    assert_eq!(
        rescan_set(&ctx2, &inc, &mut set, None),
        Err(ScanError::Cancelled)
    );
    progress.start();
    // Every value did increase since the first scan.
    rescan_set(&ctx, &inc, &mut set, None).unwrap();
    assert_eq!(
        set.count(),
        n as u64,
        "finished segments were filtered twice"
    );
    assert_eq!(set.scans, 2);
    // Another search after it filters everything.
    rescan_set(&ctx, &inc, &mut set, None).unwrap();
    assert_eq!(set.count(), 0);
}
