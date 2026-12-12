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

Final validation:

- `cargo test -p kernel --lib process::tests -- --test-threads=1` — 31 passed.
- `cargo test -p kernel --tests -- --test-threads=1` — 272 unit tests and
  20 integration tests passed.
- `cargo build -p os` — passed.
- `cargo test -p kernel --test scheduler -- --test-threads=1` — 3 QEMU tests
  passed, including PID/PPID queries in the fault-child scenario.

## Known limitations and deferred work

PID generations are intentionally unnecessary because the allocator never
reuses IDs. PID allocation is finite and fails once its monotonic range is
exhausted. CPU usage is approximate at timer resolution; wall-clock start
time, nanosecond accounting, per-user quotas, process-control authorization,
and syscall-based per-PID snapshot retrieval are deferred.
