use super::*;
use crate::maps::Module;
use crate::memory::{FakeMemory, Memory};
use crate::scan::Progress;

const GAME: u64 = 0x10000;
const HEAP: u64 = 0x100000;

/// A static module image at GAME and a heap of 16 pages at HEAP, all zero.
fn mem() -> FakeMemory {
    FakeMemory::new()
        .with_region(GAME, vec![0; 0x1000])
        .with_region(HEAP, vec![0; 0x10000])
}

fn mods(ptr_size: usize) -> Modules {
    Modules {
        list: vec![Module {
            name: "Game.exe".into(),
            path: "/g/Game.exe".into(),
            start: GAME,
            end: GAME + 0x1000,
        }],
        image: vec![true],
        ptr_size,
    }
}

fn ptr(mem: &FakeMemory, at: u64, to: u64) {
    mem.write_at(at, &to.to_le_bytes()).unwrap();
}

fn run(mem: &FakeMemory, mods: &Modules, target: u64, o: &Options) -> Result<Found, ScanError> {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .build()
        .unwrap();
    let progress = Progress::default();
    let ctx = Ctx {
        mem,
        pool: &pool,
        progress: &progress,
        budget: u64::MAX,
    };
    scan(&ctx, mods, target, o, &|_| {})
}

/// Paths as `base [offsets]` strings.
fn paths(f: &Found) -> Vec<String> {
    f.paths
        .iter()
        .map(|l| format!("{} {:?}", l.base_string(), l.offset_strings()))
        .collect()
}

#[test]
fn finds_chains_of_several_depths() {
    let m = mem();
    // Depth 1: [Game.exe+0x10]+0x20.
    ptr(&m, GAME + 0x10, HEAP);
    // Depth 3: [[[Game.exe+0x18]+0x8]+0xff8]+0x40 through objects at HEAP+0x2000/0x4000/0x8000.
    ptr(&m, GAME + 0x18, HEAP + 0x2000);
    ptr(&m, HEAP + 0x2008, HEAP + 0x4000);
    ptr(&m, HEAP + 0x4ff8, HEAP + 0x8000);
    let o = Options::default();
    let f = run(&m, &mods(8), HEAP + 0x20, &o).unwrap();
    assert_eq!(paths(&f), vec![r#"Game.exe+0x10 ["0x20"]"#]);
    assert!(!f.truncated && !f.stopped);

    let f = run(&m, &mods(8), HEAP + 0x8040, &o).unwrap();
    assert_eq!(paths(&f), vec![r#"Game.exe+0x18 ["0x8", "0xff8", "0x40"]"#]);
    assert_eq!(
        f.paths[0].resolve(&m, &mods(8)),
        Some(HEAP + 0x8040),
        "a found path resolves to the target"
    );
    // One offset too large, or one level too few: no path.
    let tight = Options {
        max_offset: 0xff4,
        ..Options::default()
    };
    assert!(
        run(&m, &mods(8), HEAP + 0x8040, &tight)
            .unwrap()
            .paths
            .is_empty()
    );
    let shallow = Options {
        max_depth: 2,
        ..Options::default()
    };
    assert!(
        run(&m, &mods(8), HEAP + 0x8040, &shallow)
            .unwrap()
            .paths
            .is_empty()
    );
}

#[test]
fn cycles_and_broken_chains() {
    let m = mem();
    // An object that points to itself, reached from a static base.
    ptr(&m, GAME + 0x20, HEAP + 0x1000);
    ptr(&m, HEAP + 0x1000, HEAP + 0x1000);
    let o = Options {
        max_depth: 3,
        ..Options::default()
    };
    let f = run(&m, &mods(8), HEAP + 0x1010, &o).unwrap();
    assert_eq!(
        paths(&f),
        vec![
            r#"Game.exe+0x20 ["0x10"]"#,
            r#"Game.exe+0x20 ["0x0", "0x10"]"#,
            r#"Game.exe+0x20 ["0x0", "0x0", "0x10"]"#,
        ]
    );

    // A heap object only other heap objects point to has no static path, and a static
    // pointer into unmapped memory is not a pointer.
    ptr(&m, HEAP + 0x3000, HEAP + 0x5000);
    ptr(&m, GAME + 0x28, 0x900000);
    assert!(
        run(&m, &mods(8), HEAP + 0x5000, &o)
            .unwrap()
            .paths
            .is_empty()
    );
    assert!(run(&m, &mods(8), 0x900000, &o).unwrap().paths.is_empty());
}

#[test]
fn offset_options() {
    let m = mem();
    // Points to the end of an object; the value is 0x10 below.
    ptr(&m, GAME + 0x30, HEAP + 0x6010);
    let neg = Options {
        negative: true,
        ..Options::default()
    };
    assert!(
        run(&m, &mods(8), HEAP + 0x6000, &Options::default())
            .unwrap()
            .paths
            .is_empty()
    );
    assert_eq!(
        paths(&run(&m, &mods(8), HEAP + 0x6000, &neg).unwrap()),
        vec![r#"Game.exe+0x30 ["-0x10"]"#]
    );

    // An odd offset needs aligned off.
    let odd = Options {
        aligned: false,
        ..Options::default()
    };
    assert!(
        run(&m, &mods(8), HEAP + 0x6012, &Options::default())
            .unwrap()
            .paths
            .is_empty()
    );
    assert_eq!(
        paths(&run(&m, &mods(8), HEAP + 0x6012, &odd).unwrap()),
        vec![r#"Game.exe+0x30 ["0x2"]"#]
    );
}

#[test]
fn limits_and_module_filter() {
    let m = mem();
    for i in 0..10 {
        ptr(&m, GAME + 0x100 + i * 8, HEAP + 0x7000);
    }
    let f = run(&m, &mods(8), HEAP + 0x7000, &Options::default()).unwrap();
    assert_eq!(f.paths.len(), 10);
    let few = Options {
        max_results: 3,
        ..Options::default()
    };
    let f = run(&m, &mods(8), HEAP + 0x7000, &few).unwrap();
    assert_eq!(f.paths.len(), 3);
    assert!(f.truncated);

    let other = Options {
        module: Some("Other.dll".into()),
        ..Options::default()
    };
    assert!(
        run(&m, &mods(8), HEAP + 0x7000, &other)
            .unwrap()
            .paths
            .is_empty()
    );
    let game = Options {
        module: Some("game.EXE".into()),
        ..Options::default()
    };
    assert_eq!(
        run(&m, &mods(8), HEAP + 0x7000, &game).unwrap().paths.len(),
        10
    );
}

#[test]
fn four_byte_pointers() {
    let m = mem();
    m.write_at(GAME + 0x44, &((HEAP + 0x100) as u32).to_le_bytes())
        .unwrap();
    m.write_at(HEAP + 0x104, &((HEAP + 0x200) as u32).to_le_bytes())
        .unwrap();
    let f = run(&m, &mods(4), HEAP + 0x20c, &Options::default()).unwrap();
    // The static pointer is also within 0x1000 of the target itself.
    assert_eq!(
        paths(&f),
        vec![
            r#"Game.exe+0x44 ["0x10c"]"#,
            r#"Game.exe+0x44 ["0x4", "0xc"]"#
        ]
    );
    assert_eq!(f.paths[1].resolve(&m, &mods(4)), Some(HEAP + 0x20c));
}

#[test]
fn map_budget() {
    let m = mem();
    for i in 0..100 {
        ptr(&m, HEAP + i * 8, HEAP);
    }
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap();
    let progress = Progress::default();
    let ctx = Ctx {
        mem: &m,
        pool: &pool,
        progress: &progress,
        budget: 50 * ENTRY_COST,
    };
    let e = build_map(&ctx, 8).err().unwrap();
    assert!(matches!(e, ScanError::Failed(m) if m.contains("does not fit")));
    let ctx = Ctx {
        budget: 200 * ENTRY_COST,
        ..ctx
    };
    assert_eq!(build_map(&ctx, 8).unwrap().len(), 100);
}

#[test]
fn limit_keeps_the_shortest_paths() {
    let m = mem();
    // Ten two-offset paths through an object at HEAP+0x9000, and one direct path.
    ptr(&m, HEAP + 0x9000, HEAP + 0xa000);
    for i in 0..10 {
        ptr(&m, GAME + 0x200 + i * 8, HEAP + 0x9000);
    }
    ptr(&m, GAME + 0x400, HEAP + 0xa000);
    let one = Options {
        max_results: 1,
        ..Options::default()
    };
    let f = run(&m, &mods(8), HEAP + 0xa010, &one).unwrap();
    assert_eq!(paths(&f), vec![r#"Game.exe+0x400 ["0x10"]"#]);
    assert!(f.truncated);
    assert_eq!(
        run(&m, &mods(8), HEAP + 0xa010, &Options::default())
            .unwrap()
            .paths
            .len(),
        11
    );
}
