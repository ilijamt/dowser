# End-to-end test

Starts a small target program holding known values, runs `dowserd` as root next to it and drives the HTTP API with curl: attach, scan, rescan, write, freeze, pause, unknown-value scan, `module+offset` and pointer watch entries, pointer scan and rescan, saving and loading a pointer list, pointer tabs.

    docker build -f e2e/Dockerfile -t dowser-e2e . && docker run --rm --cap-add SYS_PTRACE dowser-e2e

The image builds for the host architecture on purpose. On Apple Silicon that is arm64, which runs natively. Under amd64 emulation (qemu/Rosetta), reading another process's `/proc/<pid>/mem` is unreliable and everything is much slower. The test checks the daemon's logic, not the x86-64 build, so native is enough.
