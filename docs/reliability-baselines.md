# Reliability and performance baselines

## Environment

Historical Phase 10 gate measurements were collected on the Manus Sandbox using the x86-64 Linux host target, nightly Rust toolchain, QEMU x86-64 with Q35, 512 MiB guest RAM, OVMF UEFI firmware, and an 8 MiB virtio data disk where the test used one. These are host test-suite durations, not guest CPU benchmarks.

## Recorded suite timings

The following values are from the completed Phase 10 targeted gate run (`/tmp/gate10e/summary.txt`):

| Suite | Result | Wall-clock duration |
| --- | --- | ---: |
| Kernel library | 407 passed, 0 failed | 71.49 s |
| Kernel user integration | 2 passed, 0 failed | 37.28 s |
| Kernel userland integration | 16 passed, 0 failed | 429.92 s |
| Kernel storage integration | 3 passed, 0 failed | 87.70 s |
| Packages | 18 passed, 0 failed | 1.13 s |

The restarted Phase 10 workspace run completed with exit code 0. The recorded test counts were kernel library 407, boot 1, heap 2, network 4, scheduler 3, security 5, storage 3, user 2, userland 16, and packages 18, plus the other workspace unit/doc targets. The userland integration target took 485.59 s. This run preceded the Phase 11 filesystem-permission changes, so it is not a substitute for the final Phase 9–12 workspace gate.

## Runtime resource baselines

The Phase 12 persistence test was run successfully with `cargo test -p kernel --test persistence -- --test-threads=1 --nocapture`, using an 8 MiB virtio data disk, three explicit soak cycles, and two QEMU sessions. The measured timings and resource snapshots follow. Heap values are allocator usage snapshots at the userland boundary; the small positive delta is retained rather than described as zero drift.

| Metric | Before workload | After workload/reboot | Status |
| --- | ---: | ---: | --- |
| Process count / active processes | 0 / 0 | 0 / 0 | unchanged across both userland sessions |
| Open filesystem handles | 0 | 0 | unchanged |
| Allocated frames | 8,257 | 8,257 | unchanged |
| Heap capacity / used bytes (first session) | 33,554,432 / 10,487,168 | 33,554,432 / 10,492,208 | +5,040 bytes used |
| Heap capacity / used bytes (reboot session) | 33,554,432 / 10,488,016 | 33,554,432 / 10,492,080 | +4,064 bytes used |
| Scheduler runnable / blocked / terminal | 0 / 0 / 0 | 0 / 0 / 0 | unchanged |
| Filesystem dirty state | not exposed by current API | not exposed by current API | known instrumentation gap |
| Service count | not separately reported by current snapshot | not separately reported | known instrumentation gap |
| Boot-to-shell / init startup | not separately timed | not separately timed | instrumentation gap |
| Bounded soak plus sync | 26,211 ms | n/a | host wall time for first QEMU session |
| Remount plus validation | n/a | 23,068 ms | host wall time for reboot QEMU session |

The persistence test verifies the stored owner value 1000 and mode `000` after reboot, confirms that this mode denies reads, then restores the test file's owner to root and read permission so it can verify the original bytes. The first test attempt exposed a fixture error (restoring owner-read permission while the file still belonged to UID 1000); the fixture now validates the persisted metadata before restoring root ownership. The passing rerun above is the reported measurement.

No kernel-side operation-level latency numbers are currently available for process creation/exit, wait/reap, individual file open/read/write/close, directory listing, command launch, service restart, or filesystem sync. The measured suite durations above are not substituted for those missing measurements. No performance optimization or improvement claim is made.
