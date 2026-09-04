# Scanner

Value scans: what gets scanned, how a search compares, and how results are stored so that an
unknown-value scan of several GB fits in the Deck's RAM.

Code: `daemon/src/scan.rs` (chunking, first scan, rescans), `scan/request.rs` (ops, requests,
validation), `scan/results.rs` (segments, `Results` per type, `ScanSet` per scan),
`scan/kernel.rs` (predicates and hot loops), `scan/file.rs` (saved results files),
`value.rs` (types, parsing, formatting).

## Memory regions

- Parse `/proc/<pid>/maps`. Scan regions that are readable and writable. Keep both private and
  shared mappings: Wine uses shared ones.
- Always skip paths under `/dev/` (GPU mappings can hang or fault when read) and `[vvar]`,
  `[vdso]`, `[vsyscall]`.
- Keep each region's permissions, offset and path. Region filters and module lists need them.
- Region filters on a first scan (`regions`) are Cheat Engine's Writable, Executable and
  CopyOnWrite, each yes, no or any. CopyOnWrite means a private file-backed mapping. Wine maps
  `.exe` and `.dll` images that way, so the default is any: Cheat Engine's default of no would
  drop a game's static data. "Modified" is not offered: Linux has no per-page equivalent.
- `start` and `end` limit a first scan to a range, for example one module. Wine maps only the
  header page of many PE images from the file, so a module's end comes from `SizeOfImage`.

## Types

int8 to int64 signed and unsigned, float32, float64, `fixed` (64-bit, 16 fraction bits, as
Photon Quantum's `FP`), `bytes` (hex with `??` or `*` wildcards), `utf8`, `utf16`
(little-endian), and `all`. All numbers are little-endian. Type and the aligned setting are
fixed after the first scan; changing either needs Reset.

- Aligned scanning (step = type size) is the default. Unaligned uses step 1. UTF-16 aligned uses
  step 2.
- Integers accept `0x` prefixes and are range-checked against the type. A decimal for an integer
  type is refused, never truncated.
- float32 is formatted with float32 precision (shortest round trip).
- `fixed` is parsed as a decimal and stored as round(v × 65536). It is formatted as the exact
  decimal of raw / 65536. Scans compare raw integers. Not part of `all`.
- `all` scans Byte, 2, 4 and 8 Bytes, Float and Double together (`ALL_TYPES`). Each chunk is read
  once and tested once per type through a boxed `ChunkTest`: one indirect call per chunk, none
  per value. Types the value does not parse as are left out. No unknown-value scan for `all`:
  six snapshots would not fit.
- Byte arrays and strings: ops eq, ne, changed, unchanged. The value's length is the result
  size. A first eq scan uses `memchr::memmem` on the pattern's longest literal run and checks
  the rest at each hit. `caseSensitive: false` folds ASCII per code unit and tests every
  position. At most 4096 bytes.

## Searches

| op | first scan | meaning |
| --- | --- | --- |
| `eq`, `ne`, `gt`, `lt` | yes | compare with v |
| `range` | yes | between v and v2, inclusive, either order |
| `any` | only first | unknown initial value: snapshot everything |
| `changed`, `unchanged`, `increased`, `decreased` | no | compare with the previous value |
| `increased_by`, `decreased_by` | no | cur − old == v (or old − cur) |

- `not` inverts any op except `any`.
- Integer `_by` uses wrapping subtraction, then compares. That is exact for every width and
  signedness.
- `changed` and `unchanged` compare raw bytes for every type, so NaN and −0 behave predictably.
- Float tolerance follows the digits typed: t = 0.5 × 10^-decimals (`1.5` gives 0.05, `100`
  gives 0.5; for `1e5` the decimals are the mantissa's minus the exponent, at least 0). `eq` is
  |x − v| ≤ t, `gt` is x > v + t, `lt` is x < v − t, `range` widens both ends by t. NaN matches
  only `changed` and `unchanged`.
- `rounding` changes the band for floats and `fixed`: rounded (the tolerance above), extreme
  (one unit either side, exclusive), truncated (towards zero).
- `alignment` (a multiple) or `lastDigits` (1–8 hex digits) filter a first scan's addresses.
  With Aligned on, last digits must be a multiple of the type size.
- Validate a request before starting the job: a relative op with no previous scan, or `any`
  when results exist, is refused by the start request itself.

## Results layout

Results are per-chunk segments in address order, never concatenated (concatenating doubles
peak memory). Each segment is the cheaper of:

- **dense**: the chunk's bytes plus a bitmap, one bit per step position;
- **sparse**: addresses (u64) plus value bytes, 8 + size bytes per match.

This keeps `any` followed by `unchanged`, which matches almost everything, at about 1× the
scanned memory.

## First scan

1. Split each region into 4 MB chunks at region start + k × 4 MB, so chunks stay aligned to
   every type size.
2. Workers take chunks from an atomic index. Each reads its chunk plus `size − 1` bytes, clamped
   to the region end, so a value straddling a chunk boundary is still seen in unaligned mode.
3. A short or failed read is not an error. The game can unmap memory mid-scan; use what came
   back.
4. `any` produces dense segments with every bit set, plus the overlap bytes for straddling
   values.

The hot loops are one tight loop per (op, type) through generics, with the op chosen outside the
loop. No indirect call per value. SIMD is not needed for numbers: syscalls and memory bandwidth
are the limit.

## Rescans

- Dense segment: re-read the chunk; `changed`/`unchanged` skip unchanged blocks quickly; update
  the bitmap and bytes.
- Sparse segment: one pool task per segment. Merge neighbouring addresses into one read while
  the span stays ≤ 64 KB. One read per span instead of per address is what makes rescans fast.
- A rescan filters in place. A stopped rescan keeps what it filtered and records which segments
  it did not reach and the search it was stopped on. The same search run again filters only
  those. Any other scan, Reset, a load or a first scan drops that record.

## Limits and safety

- Memory budget: before `any`, read `MemAvailable` and refuse if the snapshot would leave less
  than the reserve (`--reserve-mb`, default 1 GB) for the game. Sparse results are capped by
  bytes too: "too many matches".
- Progress: an atomic done/total (bytes for chunk scans, addresses for sparse rescans).
- Cancel: a flag checked between chunks and segments. A stopped first scan leaves no results.
- `pause` on a scan sends SIGSTOP before and SIGCONT after, from a drop guard so a panic still
  resumes. It checks that the PID still names the attached process. It never resumes a game the
  user paused.

## Undo, compare to first, saved scans

All three keep a copy of the results, and only when the copy fits in `MemAvailable` less the
reserve. A multi-GB snapshot usually does not fit, so these are off then.

- Undo: one level. Before each next scan the results are cloned; Undo swaps them back.
- Compare to first: relative ops compare with the first scan's values.
- Saved scans (`POST /api/saved`): `compareTo: name` compares with a named copy.
- Reset, attach and detach drop every copy.

## Search tabs

Several independent searches on one process; one scan runs at a time. Attach and detach reset to
one empty tab.

## Saved results files

`<data>/<game>/scans/<name>.scan`, written and read as a scan job, one segment at a time.

- Format (little-endian): magic `DOWSCAN\0`, a u32 version, a u32 length and a JSON header (the
  process, type, aligned, scan count, and per part its type, size, step, count, cost and segment
  count), then each segment: a tag byte, then dense (base, counts, bytes, bitmap) or sparse
  (count, addresses, values).
- Load checks every segment before allocating: sizes, a bitmap within its bytes, ascending
  addresses, cost against the budget. Against the attached process, a dense chunk keeps only
  its readable positions and sparse addresses outside readable memory are dropped.
- Uploads are checked the same way (without the process) before the rename.
