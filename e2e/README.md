# End-to-end test

Starts a small target program holding known values, runs `dowserd` as root next to it and drives the HTTP API with curl: attach, scan, rescan, write, freeze, unknown-value scan.

    docker build -f e2e/Dockerfile -t dowser-e2e . && docker run --rm --cap-add SYS_PTRACE dowser-e2e

The image builds for the host architecture on purpose. On Apple Silicon that is arm64, which runs natively. Under amd64 emulation (qemu/Rosetta), reading another process's `/proc/<pid>/mem` is unreliable and everything is much slower. The test checks the daemon's logic, not the x86-64 build, so native is enough.
