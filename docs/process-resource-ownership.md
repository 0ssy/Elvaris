# Process resource ownership

This describes the implemented process lifecycle and its current limitations.
The related [resource accounting and limits](./resource-accounting.md) page
lists counters, enforced capacities, and outstanding Phase 4 gates.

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

## Known gaps

- Open handles are not inherited across spawn.
- Working-directory inheritance and per-process working-directory ownership
  are not implemented.
- Parent exit detaches children; reparenting to an init process is not
  implemented.
- Address-space cleanup does not yet report individual frame-release failures.
- Failure injection at every creation and cleanup boundary is not yet
  implemented.

These are explicit limitations, not completion claims for the roadmap's
resource-accounting phase.
