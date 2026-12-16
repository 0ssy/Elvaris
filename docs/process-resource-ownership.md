# Process resource ownership

This describes the implemented process lifecycle and its current limitations.
The related [resource accounting and limits](./resource-accounting.md) page
lists counters, enforced capacities, and the completed Phase 4 verification.

## Ownership

- The kernel process table owns process records; userland receives an opaque
  process ID.
- Each process owns its private address-space frames, execution context,
  kernel stack, and registered filesystem handles.
- The scheduler owns runnable entries; blocked and terminal processes are not
  runnable.
- A parent may wait for and reap its child. A child status is retained in the
  zombie record until reaping.
- Device handles are currently kernel/driver-owned, not process-owned.
- Child creation starts with an empty process handle table. Handles are not
  implicitly inherited or shared; a future explicit descriptor-transfer API
  must name each transferred handle and update both ownership records.

## Lifecycle

On normal exit or a user fault, the process becomes a zombie with its status
retained for its parent. The parent is awakened only when its wait condition
matches that child. Reaping removes the process record, releases tracked
address-space frames, defers execution-context destruction until safe, and
closes remaining registered file handles. If a frame or file-handle release
fails, the record and still-owned resource remain available for retry. Explicit
close removes a handle from the process resource table.

PID values are monotonic and are not reused. Process-table capacity includes
unreaped zombies. Handle, frame-tracking, and stack limits are documented in
[resource accounting and limits](./resource-accounting.md).

## Deliberate limitations outside Phase 4

- Open handles are intentionally not inherited across spawn. This is the
  current ownership policy, not an accidental leak of parent state.
- Working-directory inheritance and per-process working-directory ownership
  are not implemented.
- Parent exit detaches children; reparenting to an init process is not
  implemented.
- Address-space cleanup retains failed frame releases for retry; individual
  release diagnostics are not exposed through the process API.
- Deterministic failure injection is test-only and is not available to
  production callers.

These are explicit limitations outside the completed resource-accounting
phase, not untracked Phase 4 gaps.
