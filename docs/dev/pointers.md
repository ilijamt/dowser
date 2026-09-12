# Pointers and locations

How an address survives a game restart: locations (a base plus offsets), the pointer map, the
pointer scan, rescans and variables.

Code: `daemon/src/location.rs`, `pointers.rs`, `engine/pointer_tabs.rs`,
`engine/pointer_files.rs`, `engine/vars.rs`, `engine/watch.rs`, `modules.rs`.

## Locations

An address list entry's address is a location: a base and a list of offsets.

- A base is an absolute address, `module+offset`, a `$variable` (optionally `+0x10`), or a
  named path (see `unity-il2cpp.md`).
- Resolving follows Cheat Engine's order: start at the base, then for each offset read a pointer
  at the current address and add the offset: `[[base]+o1]+o2`. A pointer that reads 0 ends the
  chain with no address.
- Locations resolve again on every read and every freeze tick, so a freeze follows the object
  when the game moves it. An unresolved entry shows `?` and the freezer skips it.
- Modules match by name, case-insensitively; with two of the same name, the lowest start wins.
  The module list is cached per attach and refreshed at most once a second when a name is
  missing (a DLL loaded later).
- Pointer size is 8, or 4 when the main executable's PE header says i386 (a WoW64 game). An ELF
  of class 1 gives 4 too. Read once on attach.
- A module's range is extended to `SizeOfImage` for a PE and to the last `PT_LOAD` segment for an
  ELF, so `.bss` statics count as static.

## Pointer map

One pass over every readable, writable region, with the same chunking and worker pool as a first
scan. It collects each aligned pointer-sized value that points into a readable region, as
address-ordered `(address, value)` arrays plus an index sorted by value. The index is built by
sorting `(value, index)` pairs, which keeps memory access sequential. The map has its own budget
(36 bytes per pointer at the peak) and stops with an error past `MemAvailable` less the reserve.
It is freed when the scan ends.

## Pointer scan

From the target address, walk backwards. For an address `a`, every map entry whose value lies in
`[a − maxOffset, a]` is a parent at offset `a − value` (binary search). A parent inside a
module's image ends a path. Any other parent is walked again, up to `maxDepth`.

- Pruning: first, every map entry gets its distance from a static base (fewest hops from a
  module image), computed forwards level by level: each level's values give windows
  `[v, v + maxOffset]`, sorted, merged and swept over the address-ordered map. The walk follows
  only parents that can still reach a static base within the depth left. So every step leads to
  at least one path, and the work grows with the paths found, not with the heap.
- Depth by depth: all one-offset paths, then two, and so on. The result limit then keeps the
  shortest paths. Each depth repeats the earlier walk, which is cheap.
- Parallel over each depth's first-level parents. A stopped walk keeps the paths found so far.
- Limits: `maxDepth` default 5, at most 10; `maxOffset` default 0x1000; `maxResults` default
  100 000, at most 1 M; positive offsets unless `negative`; `aligned` (offsets that are
  multiples of 4) on by default; `module` limits where paths may start.

## Pointer tabs and rescans

- Each pointer tab holds its own paths. Attach and detach keep them: paths name modules, not
  addresses.
- Rescan after a restart: keep paths that resolve to a new address, or whose value equals a given
  value. The module list is reloaded first. Parallel over the paths. A stopped rescan changes
  nothing.
- Stability check (`seconds`): repeat the rescan about once a second and drop every path that
  misses once. A game sometimes clears a link in a chain for a moment.
- Compare with a saved list: keep paths also present in a saved pointer list of the same game
  (same base and offsets, module names case-insensitive), without reading memory.
- Where the paths lead: resolves every path now, in parallel and without the engine lock, and
  counts them per final address.

## Variables

`$name` stands for a location (never another variable). An entry's base can be `$name` or
`$name+0x10c`; the variable resolves first, then the entry's offsets follow. Changing the
variable moves every entry using it.

- Names: a letter or `_`, then letters, digits or `_`, at most 32. At most 64 variables.
- They live with the address list: attach and detach clear them, a saved list stores them,
  loading a list replaces them. Removing a variable that an entry or a preset uses is refused.
- A catcher is a variable whose value a code hook fills (`code-injection.md`). A script's
  `registersymbol` adds symbol variables that are not listed or saved and vanish on disable.

## Saved lists

`<data>/<game>/<kind>/<name>.<ext>`. The game folder comes from the process name with unsafe
characters replaced. Names match `[A-Za-z0-9 _.-]{1,64}` with no leading dot and are never used as
paths on their own. Folders 0700, files 0600, written through a temporary file and a rename.

- Address lists (`watch/*.json`): entries (base, offsets, type, length, label, group, frozen
  value), plus `vars`, `presets`, `structs` and `scripts` when there are any. A list with none of
  those is a bare array. Loading never freezes and never enables a script.
- Pointer lists (`pointers/*.txt`): one path per line (`Game.exe+0x1a2b3c 0x54 0x80`),
  `#` comments. A path base may not be a `$variable` or a named path.
