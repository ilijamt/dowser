# Find what writes and code injection

Everything that stops a game's threads or changes its code: find what writes / accesses, pointer
catchers, Auto Assembler scripts, the speedhack and the unrandomizer. All of it needs the cargo
feature `debugger`, x86-64 Linux, and a 64-bit game (pointer size 4 is refused).

Code: `platform/linux/ptrace.rs` (the ptrace session), `trace.rs` (`Tracee`, DR7, hit grouping),
`disasm.rs`, `inject.rs` (stolen bytes, stubs, `free_near`), `engine/hooks.rs` (what the
features share), `engine/catchers.rs`, `auto_assembler.rs`, `assembler.rs`, `resolve.rs`,
`cave.rs`, `engine/scripts.rs`, `speedhack.rs`, `engine/speedhack.rs`, `unrandom.rs`,
`engine/unrandom.rs`, `modules/exports.rs`.

## The Tracee interface

The engine reaches ptrace only through `Memory::tracee()`, which returns a `Tracee`:

- `watch`: run a hardware watchpoint and report hits.
- `alloc_near(addr, size)`: map pages within ±2 GB of `addr`.
- `patch_code(patches, avoid)`: stop every thread, step threads out of `avoid`, check every
  `expect`, then write every `new` or nothing, and resume.

The fake memory implements it, so the engine logic is tested on any OS. The snapshot example
simulates it.

## The ptrace session

- ptrace calls must come from the thread that attached, so each session runs on one dedicated
  thread. A failed session leaves no thread stopped.
- Attach: `PTRACE_SEIZE` with `PTRACE_O_TRACECLONE` on every thread in `/proc/<pid>/task`, then
  `PTRACE_INTERRUPT`. Wait for the stop that the interrupt asked for: a signal or a new thread
  can be reported first, with that stop still queued.
- Every wait decodes its status into one `Event` (exited, clone, interrupt or group stop, trap
  with `si_code`, signal). A step or watchpoint trap is swallowed only for a thread this session
  stepped, never for the game's own.
- Signals that arrive while stopped go to the game. One that arrives during a step is sent again
  with `tgkill` after detach (DETACH would drop it), except faults and SIGSYS, which the
  instruction raises again by itself.
- glibc and musl disagree on ptrace's request type (`c_uint` vs `c_int`); `ptrace.rs` aliases it.
- Only one tracer can attach to a process. Wine's own `NtSetContextThread` with debug registers
  goes through wineserver's ptrace and fails while dowser traces.

## Mapping a page under Proton

`alloc_near` injects `mmap(gap, size, RWX, MAP_PRIVATE|MAP_ANONYMOUS|MAP_FIXED_NOREPLACE)` on one
stopped thread. The gap comes from `free_near` over `/proc/<pid>/maps`.

- Proton's Wine has a seccomp filter that turns system calls from Windows code into SIGSYS. So
  the call runs from an existing `syscall` instruction in a Linux library of the process
  (`find_syscall`: a `.so` first, else other non-Windows file-backed code), with RIP set there.
  Nothing of the game is written.
- Syscall user dispatch, if a thread has it, is switched off for that one call
  (`PTRACE_GET/SET_SYSCALL_USER_DISPATCH_CONFIG`) and restored.
- Save the registers, set rax = 9 and orig_rax = −1 (no restart), single-step, read rax, restore.
  The call counts only if RIP ended right after the `syscall`.
- At detach, a stepped thread is checked for a queued SIGTRAP or SIGSYS (the kernel queues a step
  trap even after a refused syscall) and that signal is taken. Under Wine it would become an
  unhandled `EXCEPTION_SINGLE_STEP` and crash the game.
- A step that does not finish within 500 ms is interrupted and fails the operation, so the game is
  never left stopped behind a blocked step.
- Pages are never unmapped: a thread may still return into them. Each install costs 4 KB.

## Find what writes / accesses

- DR0 = the address; DR7 = local enable 0, RW 01 (write) or 11 (read/write), LEN 1, 2, 4 or 8.
  The address must be aligned to its size. Set with `PTRACE_POKEUSER` at
  `offset_of!(libc::user, u_debugreg)`. New threads get the registers at their first stop.
- A stop with SIGTRAP, `si_code == TRAP_HWBKPT` and DR6 bit 0 is a hit: record it, clear DR6,
  continue without the signal. Every other signal, the game's own `int3` traps included, passes
  through unchanged (Wine uses SIGSEGV, SIGUSR1 and others for exception handling).
- A data breakpoint traps after the instruction, so RIP is the next one. Decode the 15 bytes
  before RIP at every start, keep candidates that end exactly at RIP and touch memory, and prefer
  the one whose memory operand covers the watched address. Prefer a candidate with its REX
  prefix, but not an empty REX that is the end of the previous instruction. Read the bytes only
  for an instruction not seen yet: the game thread waits meanwhile.
- x86 has no read-only watch, so "access" marks each instruction read, write or read-write from
  its decoded operand. "Find what reads" is a filter on that.
- Call stacks: the 4 KB at rsp are searched for values in executable memory right after a call
  instruction. Up to 8 frames per hit and 8 distinct stacks per instruction. A heuristic: stale
  return addresses can follow the real ones.
- Hits are kept behind their own lock, not the engine's, so a request holding the engine never
  keeps a game thread stopped.
- Ends after `seconds` (at most 60), on Stop, or at 10 000 hits. Always: interrupt every thread,
  clear DR7 and DR0, detach, from a drop guard so a panic still detaches.

## Hooks: what every injection feature shares

`engine/hooks.rs`: each feature records the ranges it patched (`State::patched`, `Owner`).

- `inject::steal` decodes whole instructions at the hook address until 5 bytes are covered. It
  refuses a relative branch into the stolen range, a call or `ret`/jump that is not the last one
  (the bytes after it may be another function), `syscall`/`sysenter`/`int` (stepping a thread out
  of one could block with every thread stopped), and unreadable bytes. This runs before any page
  is mapped, so a refused hook maps nothing.
- `hooks::steal` also refuses bytes another feature already patched. A catcher, a script write,
  a speedhack hook and an unrandomizer hook never overlap.
- `hooks::install`: steal, map a page, build the stub with iced's `BlockEncoder` (it relocates
  RIP-relative operands and branches), then write `jmp stub` plus NOPs to the end of the stolen
  instructions, with threads stepped out of the stolen range.
- Removal (`hooks::unpatch`) steps threads off the patch past its first byte, checks the patched
  bytes are still there, and puts the originals back. A patch that is gone is left alone.
- `State::release_patches` takes out every feature's patches in one stop of the game. It runs on
  detach, on attaching to another process, and on SIGTERM/SIGINT (after a paused game is
  resumed). If dowserd is killed with SIGKILL, the hooks stay and keep working until the game
  exits: stubs need nothing from dowserd.
- Every install, uninstall and enable is refused while a job runs (`409 busy`: find what writes
  holds ptrace) or while the game is paused (`409 conflict`). Installing something already
  installed answers 204.

## Pointer catchers

A catcher is a variable defined as "register R at code address C". While installed, `$name`
reads like `[slot]`: unresolved until the hook first runs. Saved lists keep the definition;
loading never installs.

- Stub: `mov [rip+slot], R`, the stolen instructions, `jmp C+stolen`. Flags and registers are
  untouched.
- Conditions (`when: {what, value}`): `what` is a register (not rsp) or a stack slot as the hooked
  instruction sees it (`[rsp+0x28]`, a multiple of 8, at most 0x1000); `value` is a number or
  `module+offset`. The stub then does `lea rsp,[rsp-80h]` (past the System V red zone), `pushfq`,
  pushes a scratch register (rax, rcx, rdx or r11, neither caught nor compared), compares, skips
  the store when they differ, and restores everything. A stack slot is read 0x90 lower.
- The `register` suggested for an instruction is the memory operand's base, else the first
  register operand, never rsp or rip.
- At most 16 installed. A catcher is only as right as the address it hooks: take it from a fresh
  find what writes.

## Auto Assembler scripts

Scripts are kept with the address list (at most 64; a saved list or `.CT` import allows 256).
Whether one is enabled is never saved, and nothing runs on load or import.

- Dialect (`auto_assembler.rs`): `[ENABLE]` and optional `[DISABLE]`; `//` and `{ }` comments;
  `define`; `alloc(name, size[, near])`; `dealloc`; `label`; `registersymbol`;
  `unregistersymbol`; `aobscan`; `aobscanmodule`; `assert`; `db`/`dw`/`dd`/`dq`; `nop N`;
  `readmem(address, size)`; address lines; Intel-syntax x86-64 (`assembler.rs`, iced's
  encoder). Numbers are hex unless `#decimal`. Names are case-insensitive. Lua blocks and
  unsupported directives are refused by name.
- `[rip+N]` means the absolute address N; the resolver fails it when N is out of rel32 reach.
- Resolve (`resolve.rs`, pure): scans, allocations packed into pages within ±2 GB of their
  `near`, one layout pass, then encoding. Any error (`line N: ...`) gives no plan. An `alloc` up
  to a page shares a page; a larger one gets its own run of pages. At most `MAX_ALLOC` (64 KB) per
  alloc and per script. `readmem` reads 1 to `MAX_READ` bytes once and reuses them, so enable
  writes what check showed.
- Enable: resolve; map each page with `alloc_near`; link again at the real addresses; write the
  pages; then write every change to the game's code in one `patch_code`, all or nothing. Keep the
  original bytes of every write.
- Disable: run `[DISABLE]`. When it is missing, writes nothing or fails, put the kept original
  bytes back instead. A write the game changed since is left alone and named in the script's
  error.
- Symbols from `registersymbol` resolve as `$name` while the script is enabled. A name that is
  already a variable or another enabled script's symbol fails the enable.
- At most 16 enabled.
- New script here (`cave.rs`): a code-cave template at an instruction. The stolen instructions
  are written as text that is re-assembled and checked to decode to the same text at the same
  address, with rel32 branches. A position-independent instruction the assembler cannot write
  becomes `db` bytes with a comment; anything else is refused.

## Speedhack

Proton games only. The game's clocks run at a chosen speed, by wrapping the Windows time
functions.

- The table (`speedhack::TABLE`): ntdll `RtlQueryPerformanceCounter`; kernelbase and kernel32
  `QueryPerformanceCounter`, `GetTickCount64`, `GetTickCount`; winmm `timeGetTime`. Functions
  are found by their exports in memory (`modules/exports.rs`, following forwarders and
  `through_thunks`). Entries that land on the same code are hooked once.
- Only the bottom of each chain is hooked: `speedhack::walk` follows a function's code, and a
  function that calls another table function is listed as covered instead. A function that
  branches back into its stolen bytes is refused. The chain comes from the code found at
  install, so nothing is scaled twice whatever the Wine version.
- The stub wraps the original: `sub rsp,48h`, call the relocated original, scale the result, `ret`.
  Only volatile registers and flags are used, no SSE.
- Math: per hook, `fake = base_fake + (real − base_real) × speed`, speed as Q32.32 with a 128-bit
  `mul` and `shrd`. 32-bit counts use a signed 32-bit difference.
- A speed change is two aligned writes through `/proc/<pid>/mem` (`speed`, then `gen`), with no
  stop. The first call that sees a new `gen` claims the line with `lock cmpxchg` on `seq`, calls
  the original again for a fresh reading, rebases, and releases. Other threads read the line as
  a seqlock. A reading that predates a rebase returns `base_fake`, so a clock never goes back.
  The spin is unbounded.
- The state page starts with the magic `DOWSPEED` and describes each hook, so a later attach can
  take over hooks that were left in.
- "Off" is speed 1 with the hooks kept. Removing a hook while a clock is ahead of real time would
  turn the clock back, so removal is refused then and the hooks stay at speed 1.
- Speed 0.1 to 10.

## Unrandomizer

Replaces a random function with a stub that returns a chosen position in each call's range (a
fraction 0 to 1), or counts up one value per call. One setting for every hook.

- Targets (`unrandom::TARGETS`): Unity's `UnityEngine.Random` `Range(int,int)`,
  `RandomRangeInt`, `Range(float,float)` and `get_value()`; .NET's
  `System.Random::InternalSample()`; Photon Quantum's `RNGSession` methods; the C runtime's
  `rand` (Wine's msvcrt and ucrtbase in a Proton game; glibc's `rand` and `random` natively).
  IL2CPP methods are found by class, name and parameter types on every request, so hooks survive
  game updates. Cryptographic sources (`RtlGenRandom`, `BCryptGenRandom`, `getrandom`) are never
  hooked.
- In a process that maps any `.dll` or `.exe`, `libc.so.6` is never a target: hooking it would
  change Wine and the Steam runtime, not the game.
- The hook is `jmp stub` at the entry; the stub computes the result and returns to the caller.
  The original never runs. Arguments follow the calling convention of `GameAssembly`'s image
  format (rcx/rdx for PE, rdi/rsi for ELF; floats in xmm0/xmm1). Stubs write only volatile
  registers.
- A value change is one 12-byte write into each hook's page, with no stop.
- Two methods compiled to the same function are listed once, the second as covered by the first.
- Risk: code that rerolls until a value differs hangs with a fixed value. Count up avoids most of
  that, and uninstalling ends it.
