# End-to-end test

Starts a small target program holding known values, runs `dowserd` as root next to it and drives the HTTP API with curl: attach, scan, rescan, write, freeze, pause, unknown-value scan, `module+offset` and pointer watch entries, pointer scan and rescan, saving and loading a pointer list, pointer tabs.

    docker build -f e2e/Dockerfile -t dowser-e2e . && docker run --rm --cap-add SYS_PTRACE dowser-e2e

The image builds for the host architecture on purpose. On Apple Silicon that is arm64, which runs natively. Under amd64 emulation (qemu/Rosetta), reading another process's `/proc/<pid>/mem` is unreliable and everything is much slower. The test checks the daemon's logic, not the x86-64 build, so native is enough.

## Scripts on the Deck (Auto Assembler, step 11)

Checks that enabling and disabling a code-cave script leaves a running process fine. Needs the Deck reachable over SSH as `DECK` (default `deck@steamdeck.local`); run from the repository root on the Mac.

1. Build the test programs for the Deck (static x86-64, in Docker) and copy them to `/tmp` there:

       make deck-targets

2. In the Decky panel, detach the plugin's dowserd from any game (only one tracer can attach), then start this build's daemon (no password, port 8788, until Ctrl+C):

       make deck-dev

3. In an SSH session on the Deck, as the `deck` user, start the Wine-like target. It prints `pid=` and `bump=`, then once a second its counters (`bumps`, `signals`, `threads`). They must keep growing; if they stop or the program dies (`Bad system call` means SIGSYS), dowser broke it.

       systemd-run --user --unit=winelike /tmp/winelike
       journalctl --user -fu winelike

   A plain `/tmp/winelike &` (also with `nohup` or `setsid`) dies when the SSH session ends; `systemctl --user stop winelike` ends the unit.

   It imitates what made early catcher installs crash a Proton game: four hot threads with syscall user dispatch on, a SIGUSR1 storm on them, and threads starting all the time. Without syscall user dispatch in the kernel it stops at start and says so.

4. On the Mac, with the PID and the `bump=` address:

       e2e/deck-scripts.sh <pid> <bump address>        # 20 cycles; a third argument sets the count

   It attaches, stores the "New script here" template at the address (printed) and checks it, keeps the original bytes, then for each cycle: enable, check the code starts with a jump (`e9`), disable, check the original bytes are back. Every 5th cycle (`REATTACH_EVERY`) it detaches while the script is enabled and checks that releasing the process restored the code. Every cycle also checks that the process is alive and that the script has no error. `PASS  cycle N/20` per cycle and a final `PASS` line mean the code was patched and restored every time and the target ran on; the first failure prints `FAIL` with dowserd's last answer and exits non-zero. On exit (also Ctrl+C) it disables the script and detaches, so nothing stays patched. `DECK`, `PORT` or `BASE` point it elsewhere. After the run, check that the target's counters are still growing.

5. The e2e target, by hand in the UI (`http://steamdeck.local:8788`), with a script that changes what the game does:
   - Start `/tmp/target` on the Deck as `deck` (it prints `pid=`; type commands into it). Attach to `target`, scan 4 Bytes for `123456`, type `inc` into the target, then Next scan for `123457`.
   - On the result, Find what writes; type `inc` again. The hit is `inc dword ptr [rax]`. New script here on it.
   - Under `newmem:` add `add dword ptr [rax],#100` (`#` is decimal, a bare number is hex as in Cheat Engine). Store, Check, Enable.
   - `inc` then `print` in the target: the counter went up by 101. Disable: `inc` + `print` goes up by 1 again, and View memory at the instruction shows `ff 00` again.
   - Enable again, then Detach: the code is restored as it was (View memory after attaching again) and the target still answers `print`.
   - The same cycle runs unattended too: `e2e/deck-scripts.sh <pid> target+0x...` with the instruction's `module+offset` from find what writes.

6. A Proton game, by hand: the same with a script on an instruction found by find what writes.
