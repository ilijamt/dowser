//! Scanner benchmark on 1 GB of memory.
//!
//! `cargo run --release --example bench` scans an in-memory fake (compare cost only).
//! `... -- --real` (Linux) scans this process through /proc/self/mem (adds syscall cost).

use std::time::Instant;

use dowserd::memory::{FakeMemory, Memory};
use dowserd::scan::{Ctx, Op, Progress, Request, Results, first_scan, rescan};
use dowserd::value::ValueType;

const SIZE: usize = 1 << 30;
const PLANT: i32 = 12345;
/// One planted value every 512 bytes: 2 M matches.
const EVERY: usize = 512;

fn fill(buf: &mut [u8]) {
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    for c in buf.as_chunks_mut::<8>().0 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        c.copy_from_slice(&x.to_le_bytes());
    }
    for off in (0..buf.len()).step_by(EVERY) {
        buf[off..off + 4].copy_from_slice(&PLANT.to_le_bytes());
    }
}

fn req(op: Op, value: &str) -> Request {
    Request {
        ty: ValueType::Int32,
        op,
        value: value.into(),
        value2: String::new(),
        aligned: true,
        rounding: Default::default(),
        pause: false,
        case_sensitive: true,
        not: false,
        compare_first: false,
        compare_to: None,
        regions: Default::default(),
        start: None,
        end: None,
        alignment: None,
        last_digits: None,
    }
}

fn time<T>(label: &str, f: impl FnOnce() -> T) -> T {
    let t = Instant::now();
    let out = f();
    let s = t.elapsed().as_secs_f64();
    println!(
        "{label:<36} {:>8.1} ms  {:>6.2} GB/s",
        s * 1e3,
        SIZE as f64 / s / 1e9
    );
    out
}

fn run(mem: &dyn Memory, poke: &dyn Fn(usize, i32)) {
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get());
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(workers)
        .build()
        .unwrap();
    let progress = Progress::default();
    let ctx = Ctx {
        mem,
        pool: &pool,
        progress: &progress,
        budget: u64::MAX,
    };
    println!("workers: {workers}");

    let r = time("first scan eq (no matches)", || {
        first_scan(&ctx, &req(Op::Eq, "-7")).unwrap()
    });
    report(&r);
    let mut r = time("first scan eq (2 M matches)", || {
        first_scan(&ctx, &req(Op::Eq, &PLANT.to_string())).unwrap()
    });
    report(&r);
    time("rescan list unchanged (2 M)", || {
        rescan(&ctx, &req(Op::Unchanged, ""), &mut r, None).unwrap()
    });
    report(&r);

    let mut r = time("first scan any (snapshot)", || {
        first_scan(&ctx, &req(Op::Any, "")).unwrap()
    });
    report(&r);
    time("rescan snapshot unchanged", || {
        rescan(&ctx, &req(Op::Unchanged, ""), &mut r, None).unwrap()
    });
    report(&r);
    for i in 0..1000 {
        poke((i * 1_000_003) & !3, 1);
    }
    time("rescan snapshot changed (1000)", || {
        rescan(&ctx, &req(Op::Changed, ""), &mut r, None).unwrap()
    });
    report(&r);
}

fn report(r: &Results) {
    println!(
        "    {} matches, {:.1} MB held",
        r.count(),
        r.cost() as f64 / 1e6
    );
}

fn main() {
    let real = std::env::args().any(|a| a == "--real");
    let mut buf = vec![0u8; SIZE];
    fill(&mut buf);

    if real {
        #[cfg(target_os = "linux")]
        {
            let base = buf.as_ptr() as u64;
            let mem = dowserd::memory::ProcMemory::open(std::process::id() as i32).unwrap();
            println!("target: /proc/self/mem (all writable regions, incl. the 1 GB buffer)");
            run(&mem, &|off, v| {
                mem.write_at(base + off as u64, &v.to_le_bytes()).unwrap()
            });
            std::hint::black_box(&buf);
            return;
        }
        #[cfg(not(target_os = "linux"))]
        panic!("--real needs Linux");
    }

    let mem = FakeMemory::new().with_region(0x1000_0000, buf);
    println!("target: 1 GB in-memory fake");
    run(&mem, &|off, v| {
        mem.write_at(0x1000_0000 + off as u64, &v.to_le_bytes())
            .unwrap()
    });
}
