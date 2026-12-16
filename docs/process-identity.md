# Phase 3 — Process Identity and Inspection

**Status: complete for the documented x86-64 scope.** This document records the
identity contract implemented and tested for the current kernel.

## Purpose and scope

Process identifiers are stable for the lifetime of the kernel, stale references
cannot target a later process, and inspection returns snapshots rather than
mutable process-table references. Process creation inherits the creator's
security identity unless an explicit identity is supplied by kernel code.

This phase covers process IDs, lookup, native identity queries, and
permission-aware process inspection. Process termination permissions,
signals, and process generations are not introduced here.

## PID contract

- PID width is 64 bits; PID zero means “no process” and is not allocated.
- The process table and runnable queue each have a fixed capacity of 16.
- PIDs are allocated monotonically from 1 through `u64::MAX - 1`.
- PIDs are never reused, including after reaping. This makes stale PIDs
  unambiguous without a generation field in the user-visible handle.
- The snapshot's `generation` field is reserved and always zero under this
  no-reuse policy.
- `u64::MAX` is reserved for the `wait(any child)` syscall argument.
- Allocation fails deterministically before integer wraparound. Registration
  distinguishes process-table capacity from PID exhaustion through
  `ProcessRegistrationError`.

## Inspection snapshot

`ProcessInfo` is an immutable owned snapshot. It contains PID and reserved
generation, parent PID, UID/GID, state, exit-status category and normal exit
code, creation tick, CPU timer ticks, tracked memory bytes, owned frame count,
open-handle count, child count, syscall count, and process name.

Memory bytes include tracked owned frames and the process's private kernel
entry stack. CPU time is measured in timer ticks, not nanoseconds. Shared
kernel mappings and allocations not attributed to the process are not included.

## Visibility and errors

`inspect_for(caller, target)` returns `NotFound` for missing caller or target
and `PermissionDenied` for an existing but invisible target. Inspection is
allowed for privileged callers, processes with the same UID, and direct
parent-child relationships. `inspect_all_for` returns only visible processes.
The native `SYS_PROCS` report uses this filtered snapshot API; kernel
diagnostics without a current process may inspect the full table.

`SYS_GET_PID` and `SYS_GET_PPID` return the active process's actual IDs; zero
is returned when no process or parent exists. `SYS_GETUID` and `SYS_GETGID`
return the active process identity. `SYS_PROCS` reports PID, state, name,
status, UID/GID, CPU ticks, tracked frames, open handles, and child count.

## Invariants

- A reaped PID never resolves again.
- PID allocation never wraps or aliases a stale PID.
- Process inspection never returns references into mutable process-table
  storage.
- A process can inspect itself, same-UID peers, and its direct parent/children;
  unrelated identities cannot inspect one another.
- Children inherit the parent's identity through the normal registration
  path.

## Tests

`cargo test -p kernel --lib process::tests -- --test-threads=1` covers
monotonic allocation, PID exhaustion, explicit registration errors, no reuse
after reap, stale lookup rejection, active/zombie/reaped lookup, inherited
identity, parent visibility, unrelated-identity denial, snapshot metadata,
CPU-tick accounting, and process-table capacity.

The scheduler QEMU fault scenario checks that `getpid` and `getppid` return
nonzero, distinct IDs for a process with a parent. The full Phase 2 scheduler
QEMU suite and all previous integration tests remain part of the regression
gate.

The reaping path collects owned handles before releasing the process-table
borrow. Its table position is kept distinct from the handle-slot index; this
prevents a process with multiple open resources from indexing the process table
with a handle-slot number. The regression test
`reap_collects_all_owned_handles_without_index_aliasing` verifies that every
owned handle is collected exactly once.

The userland resource-baseline check remains strict for process-owned state,
including process records, scheduler state, physical frames, address-space
frames, kernel stacks, handles, devices, network resources, and filesystem
handles. It does not compare global heap capacity or used bytes because the
process table's backing allocation may retain capacity after the final process
is reaped; that allocator bookkeeping is not process-owned.

Validation record:

- `cargo test -p kernel --test scheduler -- --test-threads=1` — 3 QEMU tests
  passed after the reaping and baseline fixes, including PID/PPID queries,
  fault-child no-resurrection, exact reaping, and resource-baseline
  restoration.
- `cargo build -p os` passed after the serial-driver change.
- `cargo test -p kernel --lib process::tests -- --test-threads=1` passed.
- `cargo test -p kernel --test boot -- --test-threads=1` passed with 1 test.
- `cargo test -p kernel --tests -- --test-threads=1` passed. The complete
  library and integration-test run reported 280 library tests passed, 1 boot
  test passed, 2 heap tests passed, 2 user tests passed, and 3 userland tests
  passed, with no failures.
- COM1 now waits for transmitter-ready before each byte and transmitter-idle
  before the QEMU success-exit signal. The complete final marker is therefore
  observed reliably instead of being truncated during QEMU shutdown.

## Known limitations and deferred work

PID generations are intentionally unnecessary because the allocator never
reuses IDs. PID allocation is finite and fails once its monotonic range is
exhausted. CPU usage is approximate at timer resolution; wall-clock start
time, nanosecond accounting, per-user quotas, process-control authorization,
and syscall-based per-PID snapshot retrieval are deferred.
