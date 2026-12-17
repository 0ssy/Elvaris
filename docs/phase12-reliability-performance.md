# Phase 12: reliability, failure recovery and performance validation

## Status

The bounded persistence/soak test passes after a fixture correction. The complete Phase 12 exit gate has not been run after the Phase 11 changes, so Phase 12 is not claimed as fully gate-complete. The test attempt and measurement results below are actual; remaining gate work is explicit.

## Workload added

`Kernel/tests/persistence.rs::bounded_soak_and_metadata_survive_a_reboot` uses an 8 MiB virtio data disk and a fixed three-iteration loop expressed as three explicit command groups. It creates, writes, reads, removes, and syncs files, then reboots using the same disk. It checks that the directory and file survive, the owner and mode persist, mode `000` denies reading, and restoring read permission exposes the original content. Each QEMU session uses the common 60-second harness timeout. No unbounded test loop is used.

The passing run measured 26,211 ms for the first boot's soak plus sync and 23,068 ms for reboot/remount plus validation. The snapshots showed process count 0, active processes 0, filesystem handles 0, allocated frames 8,257, and scheduler runnable/blocked/terminal counts 0 before and after both sessions. Heap usage changed from 10,487,168 to 10,492,208 bytes in the first session (+5,040) and from 10,488,016 to 10,492,080 bytes in the reboot session (+4,064), with capacity 33,554,432 bytes. These are host QEMU test-harness timings, not guest cycle-level benchmarks; see `docs/reliability-baselines.md` for environment and table.

## Existing reliability coverage

- Process lifecycle and service retry bounds: `Kernel/tests/userland.rs`.
- Heap exhaustion and allocator errors: `Kernel/src/heap/tests.rs`.
- Scheduler transitions and process table capacity: `Kernel/src/process/mod.rs` unit tests.
- Persistent sync, unclean shutdown, full medium, corrupt metadata/data, interrupted format, and read-only filesystem behavior: `Kernel/src/fs/tests.rs`.
- Data-disk remount, read-only boot fallback, and unknown-disk preservation: `Kernel/tests/storage.rs`.
- User pointer bounds and loader validation: `Kernel/src/user/tests.rs` and loader tests.

These existing tests do not amount to failure injection at every process allocation, handle allocation, block read/write, and sync call site. That limitation is recorded in `docs/failure-injection.md`.

## Baselines and performance

Measured historical suite durations and the passing persistence snapshots are in `docs/reliability-baselines.md`. No optimization is claimed; values are reported as measurements only.

The code does not currently expose per-operation guest timers for process creation, wait/reap, individual file operations, command launch, or sync. Those operation-level latency figures remain unmeasured and are an explicit limitation rather than estimates.

## Required Phase 12 gate

```text
cargo test -p kernel --lib -- --test-threads=1
cargo test -p kernel --test boot -- --test-threads=1
cargo test -p kernel --test heap -- --test-threads=1
cargo test -p kernel --test scheduler -- --test-threads=1
cargo test -p kernel --test storage -- --test-threads=1
cargo test -p kernel --test persistence -- --test-threads=1
cargo test -p kernel --test user -- --test-threads=1
cargo test -p kernel --test userland -- --test-threads=1
cargo test -p kernel --test security -- --test-threads=1
cargo test -p packages -- --test-threads=1
cargo test --workspace -- --test-threads=1
cargo build -p os
cargo build -p kernel --target x86_64-unknown-none --features bare
git diff --check
```

**Results:** persistence test passed (1/1); security integration test passed (8/8); the earlier Phase 10 workspace run passed before Phase 11. The complete Phase 12 gate, including a post-hardening workspace run, remains pending and this phase is not marked fully complete.
