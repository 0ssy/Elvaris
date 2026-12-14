# Phase 4 — Resource Accounting and Ownership

**Status: in progress.** Phase 3 process identity and lifecycle validation is
complete and pushed. Phase 4 makes every process-owned resource explicit,
accounted, cleaned up, and testable across normal exit, fault exit, and reap.

## Objective

A process must never lose track of an owned resource, release a resource twice,
release another process's resource, or disappear while cleanup is incomplete.
Global kernel resources remain global and are not falsely attributed to a
process.

## Scope

Phase 4 covers:

- process-owned filesystem handles and handle-table invariants;
- address-space and physical-frame ownership and rollback;
- execution-context and kernel-stack lifetime;
- process resource counters and diagnostic snapshots;
- normal, fault, rejected, and repeated termination cleanup;
- retry-safe cleanup when a release operation fails;
- ownership-aware inheritance and transfer decisions for resources created by
  child processes;
- failure injection at allocation, registration, close, frame release, and
  deferred-context boundaries;
- host tests, QEMU lifecycle tests, stress/repetition tests, and documentation.

## Non-goals

This phase does not introduce persistent storage, new syscall numbers, a new
filesystem format, signals, quotas exposed to applications, device-driver
ownership by user processes, a desktop, a window manager, a compositor, or
higher-level graphics.

## Ordered implementation slices

1. **Handle-table invariants** — distinguish duplicate registration from table
   capacity, validate count/slot uniqueness, and preserve retry-safe removal.
2. **Resource ownership ledger** — document and expose ownership categories for
   handles, frames, contexts, stacks, child statuses, and global resources.
3. **Allocation and rollback accounting** — ensure partial address-space and
   context construction returns every already-acquired resource on failure.
4. **Termination/reap transaction** — make cleanup idempotent and refuse final
   removal while any owned resource remains or any release failed.
5. **Inheritance and transfer rules** — define and test which resources are
   inherited, shared, transferred, or closed at child creation and exit.
6. **Failure injection** — add deterministic test-only failures for each
   creation and cleanup boundary without affecting production behavior.
7. **QEMU lifecycle verification** — exercise normal exit, fault exit, repeated
   child creation, failed cleanup retry, and resource-baseline restoration.
8. **Review and release gate** — run all host, integration, QEMU, bare-metal
   build, diff, and documentation checks; commit and push before Phase 5.

## First completed slice

`ResourceTable` now provides:

- a typed insertion result distinguishing `Duplicate` from `Capacity`;
- a consistency predicate checking count, occupancy, cleared slots, and
  duplicate handles;
- debug assertions after insertion and removal;
- process-level mapping of duplicate registration to
  `ProcessResourceError::DuplicateHandle`;
- host tests for capacity, duplicate detection, exact-once removal, and clear.

The compatibility `add_handle() -> bool` API remains for existing internal
callers; new ownership-aware code should use `try_add_handle()`.

## Invariants

- Every live process resource table has `count == number of occupied slots`.
- An occupied slot contains a unique nonzero-or-valid handle value; an unused
  slot is cleared.
- A successful close removes ownership exactly once.
- A failed close leaves ownership recorded for a later retry.
- A process record is not finally reaped while owned frames or handles remain.
- Resource snapshots distinguish process-owned values from global allocator,
  device, network, and filesystem state.
- Cleanup paths are safe to retry after partial failure.

## Exit criteria

Phase 4 is complete only when all slices above are implemented and documented,
all failure-injection tests pass, normal and fault QEMU scenarios restore the
resource baseline, repeated lifecycle tests pass, the bare-metal build passes,
and the complete existing test suite passes. The final commit must be pushed to
`origin/v1.1-dev` before Phase 5 begins.
