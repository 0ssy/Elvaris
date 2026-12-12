# Process scheduling model

The host-testable lifecycle and its current limitations are documented in
[Phase 2 — Scheduler Integration](./phase2-scheduler.md).

`ProcessState` in `Kernel/src/process/process.rs` is authoritative.
`Runnable` means Ready, `Waiting` means Blocked, and `Exited`/`Faulted` retain
the result until `reap` removes the process record. The queue is owned by
`Kernel/src/process/scheduler.rs` and is mutated through the process module.

Each process now owns a saved x86-64 interrupt frame, address-space root, and
kernel-entry stack. The interrupt path can block a parent while a ready child
runs, then restore the parent with the matching child's result. User-origin
timer interrupts also requeue a running context when another process is
ready.

The process-table and scheduler locks save and disable local interrupts on the
kernel target, preventing the timer from re-entering either lock. The QEMU
scenarios cover `SYS_EXEC` blocking, `SYS_SPAWN`, timer preemption between
runnable contexts, active-child `SYS_WAIT`, status propagation, and exactly-once
reaping. A faulted child wakes its parent without resuming, and the interrupt
path parks blocked or terminal contexts if no process is ready. Phase 2 is
complete for the documented x86-64 scope; see
[Phase 2 — Scheduler Integration](./phase2-scheduler.md) for the remaining
implementation and test evidence.
