# Failure-injection and recovery coverage

This document distinguishes tests that deliberately construct a failure from code paths that merely return an error. “Covered” means a named existing test exercises the scenario; it does not imply exhaustive injection at every internal allocation or device call.

| Failure | Existing test/evidence | Status / limitation |
| --- | --- | --- |
| Service crash and bounded restart | `Kernel/tests/userland.rs`: failed service restart limit, terminal failure, permanent session-service failure | Covered by QEMU lifecycle tests. |
| Failed service spawn / unknown executable | userland manifest tests for unknown program and recovery | Covered at manifest/loader boundary; not every internal spawn allocation failure. |
| Process table full | process-table capacity unit tests in `Kernel/src/process/mod.rs` | Host coverage; no QEMU full-table syscall injection. |
| Heap exhaustion / invalid allocation | `Kernel/src/heap/tests.rs::exhaustion_is_reported` and adjacent allocator error tests | Covered at allocator layer; kernel-wide OOM unwind is not exhaustive. |
| Physical frame exhaustion | No deterministic PMM-exhaustion integration injection found | Not covered. |
| Full filesystem medium | `Kernel/src/fs/tests.rs::a_full_medium_reports_full_and_keeps_its_files` | Covered in host filesystem tests. |
| Failed filesystem sync | Device and filesystem write/flush error paths return errors; no dedicated injected sync failure currently exists | Not covered end-to-end. |
| Read-only storage | `Kernel/tests/storage.rs::a_read_only_data_disk_does_not_stop_the_boot`; filesystem read-only mutation test | Covered for boot fallback and mutation rejection. |
| Corrupt filesystem / foreign disk | FS corrupt superblock/data/inode and unknown-medium tests; storage test ensures unknown disk is unchanged | Covered at format and boot boundaries. |
| Missing/corrupt executable | loader tests and userland manifest recovery tests | Covered for representative invalid image/path cases, not all malformed-image mutations. |
| Handle table full / handle allocation failure | Descriptor/handle capacity and duplicate cleanup tests exist in filesystem/process unit suites | Internal allocation-failure sequencing is not exhaustively injected. |
| Permission denial | filesystem access tests, Phase 10 userland permission QEMU test, Phase 11 owner/world permission tests | Covered for representative owner/world read/write cases; path traversal and every syscall permutation remain incomplete. |
| Interrupted shutdown / dirty medium | filesystem mount/recovery tests cover dirty-state recovery; reboot integration verifies explicit sync persistence | No forced power-cut at each block write boundary. |
| Unavailable data disk | storage tests verify no-disk/in-memory operation and read-only fallback | Hardware hot-unplug during active sync is not injected. |

The Phase 12 bounded soak in `Kernel/tests/persistence.rs` uses exactly three explicit create/read/remove cycles, a sync, and a second boot on the same disk. The shared QEMU harness applies a 60-second timeout per boot. The test is not an unbounded stress test.

The untested PMM exhaustion, injected sync/device failures, exhaustive handle-allocation rollback, and interrupted-shutdown boundaries are release limitations. The Phase 12 gate results remain pending until all required commands pass.
