# Phase 2 — Scheduler Integration

**Status: complete.** The execution, blocking, wakeup, preemption, fault
termination, and resource-baseline scenarios below are covered by host and
QEMU tests. Blocked or terminal contexts are not restored when no replacement
process is ready.

## Objective and scope

The host-testable process model now keeps process states and runnable-queue
membership in step, prevents duplicate or stale queue entries from being
selected, validates parent-child waits, and wakes only a parent waiting for
the exiting child. Process registration and the runnable queue report capacity
failure instead of silently exceeding their limits.

The kernel stores an x86-64 interrupt frame, address-space root, and
kernel-entry stack per process. User-origin interrupts save and restore those
contexts; blocking a parent for a child schedules another ready process, and
the child's exit records a result and makes the matching parent ready. The
QEMU tests cover parent/child blocking through `SYS_EXEC`, child creation
through `SYS_SPAWN`, timer preemption between runnable user contexts,
active-child `SYS_WAIT`, exact exit status, second-wait rejection,
faulted-child wakeup without resuming the faulting context, and
resource-baseline restoration. The complete host and QEMU regression suite
passes.

Runtime memory-management groundwork now keeps the physical frame allocator
globally available without holding its lock while user code runs. The mapper
can opt into tracking the frames of one process user window, and
`AddressSpace::create` clones the kernel page-table root while giving the new
address space private code, data, and stack mappings. The process exec path
prepares a child's context, blocks the caller, schedules the child, then resumes
the caller after the child exits. A QEMU boot self-test verifies that two roots
have distinct user-data frames, retain the kernel heap mapping, and return PMM
usage to baseline.

## Inspection record

| Responsibility | Existing module and observed behavior |
|---|---|
| Process state and process table | `Kernel/src/process/process.rs` defines `ProcessState`; `Kernel/src/process/mod.rs` owns `ProcessTable`. |
| Runnable-queue membership | `Kernel/src/process/scheduler.rs` owns the bounded queue; the process module is its only lifecycle-facing mutator. |
| Next-process selection | `process::schedule_next_process` removes queue entries and checks the authoritative table state. |
| Wakeups | `process::mark_ready` handles a generic wake; `process::finish` wakes a parent only for a matching `wait_target`. |
| Timer-driven rescheduling | `Kernel/src/cpu/exception.rs` saves and requeues a running user context on timer interrupts; kernel-origin timer interrupts only update counters and acknowledge the APIC. The QEMU scheduler scenario verifies timer-driven switching between two runnable processes. |
| Process exit | User-session completion returns to kernel code; `process::finish` stores the exit result and detaches the process from scheduling. |
| Child-exit notification | `process::finish` checks the effective parent and exact wait target. |
| Address-space construction | `process::address_space::AddressSpace::create` clones the active kernel mappings, replaces the user PML4 entry, maps private user pages, and tracks allocated frames. Synchronous `user::exec::run` uses it to load an isolated child root and cleans it up after return. |
| Runtime physical allocation | `pmm::with_allocator` exposes the allocator initialized at boot; mapper instances are scoped to mapping operations so their lock is not held across user execution. |
| Execution/context switching | `process::ExecutionContext` owns a saved `InterruptFrame`, address-space root, and kernel-entry stack. The common interrupt path activates a selected context and restores its frame. |
| QEMU test infrastructure | `Kernel/tests/scheduler.rs` asserts ordered parent-block, child-run/exit, parent-resume/reap, timer-preemption, active-child `SYS_WAIT`, fault termination/no-resurrection, and resource-baseline markers. |

Process-table state is authoritative. The scheduler queue and current PID are
protected by `spin::Mutex`; lifecycle operations acquire the process-table
mutex before the scheduler mutex. On the x86-64 kernel target, both guards save
and disable local interrupts before taking the mutex, then restore the prior
interrupt state after releasing it. This prevents a timer interrupt from
re-entering a lock held by the interrupted kernel code. Host tests do not
execute privileged interrupt instructions.

## State mapping and transitions

The enum uses these names:

| Concept | `ProcessState` | Meaning | Runnable | Execution context | Schedulable | Reapable |
|---|---|---|---:|---|---:|---:|
| Created | `Created` | Registered but not made ready | No | Not established | No | No |
| Ready | `Runnable` | Eligible for selection | Yes, queued once | Saved context | Yes | No |
| Running | `Running` | Currently executing | No | Active context | Current | No |
| Blocked | `Waiting` | Waiting for one explicit event/child | No | Saved context | No | No |
| Exited | `Exited` | Normal exit result retained | No | No longer executable | No | Yes |
| Faulted | `Faulted` | Fault/rejection result retained | No | No longer executable | No | Yes |
| Reaped | Removed from lookup | Result consumed and owned resources finalized | No | No | No | No |

`Exited` and `Faulted` therefore represent the requested zombie interval;
reaping removes the record from process lookup instead of retaining a
`Reaped` record.

| Transition | Entry point | Queue effect |
|---|---|---|
| `Created → Runnable` | `transition` or `set_running` | Enqueue once; reject full queue |
| `Runnable → Running` | `schedule_next_process` or validated `set_running` | Remove entry and set current |
| `Running → Runnable` | `transition` | Enqueue once and clear current |
| `Running → Waiting` | `mark_blocked` or `wait` | Clear current; ensure not queued |
| `Waiting → Runnable` | `mark_ready` or matching child exit | Enqueue once; reject duplicate/terminal wake |
| `Running/Waiting/Created → Exited/Faulted` | `finish` | Detach queue/current, store result, consider matching parent |
| `Exited/Faulted → removed` | `reap` | Never enqueue; release remaining resources and remove record |

`transition` rejects unsupported and backward transitions. Exit status cannot
be supplied through the generic transition helper; callers must use `finish`.

## Execution-context contract and limitations

Each schedulable process must own an execution context containing:

- The complete x86-64 interrupt return frame: instruction pointer, stack
  pointer, general-purpose registers, code/stack selectors, and flags.
- Its address-space root (CR3 identity), user stack, and a private kernel
  stack used for traps from user mode.
- Its process ID, authoritative scheduler state, and optional wait condition.
- A resume result slot for a blocked system call, so the syscall return
  register can be set before the saved frame is restored.

The context saved at each scheduling point must describe the point at which
that process can safely resume:

| Event | Context action |
|---|---|
| Yield | Save the syscall's post-entry return frame; change Running to Ready and queue once. |
| Block | Save the syscall frame and wait condition; change Running to Blocked and do not queue. |
| Timer preemption | Save the interrupted user frame before acknowledging/returning; change Running to Ready and queue once if still runnable. |
| Exit | Store status and detach the process; never restore its terminal frame. |
| Fault | Store fault details and detach the process; never restore its faulting frame. |
| Wake | Keep the saved blocked frame; change Blocked to Ready only for its matching condition. Do not restore it until selected. |

Selection validates the authoritative process state, installs its address
space and kernel-entry stack, and returns its saved frame to the interrupt
stub. First-run user contexts are constructed by the loader. The parent/child
QEMU scenarios exercise blocking, switching, timer preemption, wakeup,
resumption, active-child wait, fault termination, no-resurrection, and
exactly-once reaping. When no replacement process exists, blocked or terminal
contexts remain in the kernel's interruptible idle loop.

## Runnable queue and operation contracts

Only the process module may mutate the scheduler queue. Enqueue rejects
duplicates and a full 16-entry queue. Selection loops past stale IDs, missing
table entries, and any process not in `Runnable`; an empty queue returns
`None`. Queue removal of a missing ID returns `false`. A terminal process
cannot be woken or scheduled. Process registration returns `None` when the
16-process table is full.

| Operation | Required state | Resulting state | Queue/current effect | Context |
|---|---|---|---|---|
| `enqueue_in_scheduler` | `Runnable` | unchanged | Add once | Normal context |
| `schedule_next_process` | No current process; queued `Runnable` candidate | `Running` | Pop and set current | Scheduler selection; interrupt path restores the context |
| `mark_blocked` | Current `Running` process | `Waiting` | Clear current | Normal context |
| `mark_ready` | `Waiting` | `Runnable` | Add once | Normal context |
| `transition` yield | Current `Running` | `Runnable` | Add once; clear current | Normal context |
| `finish` | Any nonterminal registered process | `Exited` or `Faulted` | Detach; conditionally wake matching parent | Normal context |
| `reap` | `Exited` or `Faulted` | Removed | Detach; never enqueue | Normal context |

Queue selection and process-table state are updated while holding locks in the
order `ProcessTable` then `Scheduler`. The timer path mutates scheduler state
only for user-origin interrupts; kernel-origin timer interrupts use a
counter/acknowledge fast path.

## Wait and child-exit contract

`wait_child(child)` accepts only a child of the current process. If the child
is still active, it stores that exact target, moves the parent from `Running`
to `Waiting`, and returns `None` to the host-testable caller. A later matching
child exit stores `(child_pid, exit_status)`, makes the parent `Runnable`, and
queues it once. A second wake is rejected. Waiting for self, a non-child,
missing/reaped child, or an unrelated child's exit does not block or wake the
parent. A child that exited before the wait is consumed immediately. Exiting
parents lose their wait and orphan their children by clearing their parent ID.

The interrupt path saves the caller's syscall frame before the wait handler
marks it blocked. On a matching child exit, the saved frame's return value is
updated before the parent is restored. `SYS_SPAWN` prepares a child context and
queues it without blocking the caller; `SYS_WAIT` then blocks the caller on
that active child. QEMU verifies the child runs, exits with status 42, wakes
the parent, and is rejected on a second wait. A separate QEMU fault-child test
verifies abnormal status 255, parent wakeup, one-time reaping, and no
resumption after the child's faulting instruction.

## Exit, faults, idle behavior, and timer

Normal and fault outcomes use `finish`, which stores the status and detaches
the process. Parent notification is targeted and does not occur if the parent
is not waiting for that child. Reaping closes retained file handles, releases
tracked address-space frames, and removes the process record. The user-session
fault path returns to kernel code; no scheduler context switch follows it.

`schedule_next_process` returns `None` when no process is ready. In the
interrupt path, a blocked or terminal process is never restored; the kernel
waits interruptibly for future work. Host tests cover this return decision.
The boot path also waits for timer ticks in a bounded spin loop before
starting userland.

The CPU timer is programmed at 100 Hz. User-origin timer interrupts save the
current frame, requeue a still-running process, and select a ready context.
Kernel-origin timer interrupts only increment counters and acknowledge the
APIC. QEMU verifies preemption between two runnable contexts, continued
execution with a single runnable child while its parent is blocked, and
fault-driven parent wakeup. Host tests verify no-runnable selection does not
return a blocked or terminal context.

## Tests and diagnostics

Host tests cover queue uniqueness/capacity, missing removals, stale selection,
state/queue agreement, blocking/waking, exact child result, wrong-child
wakeup, invalid wait target, terminal wake rejection, process-table capacity,
parent exit/reparenting, and repeated reaping. Process lifecycle tests use a
test mutex and reset the process table and scheduler between cases.

The serial process report lists PID, state, name, and status. Scheduler QEMU
tests assert transition markers and restore process, scheduler, handle,
address-space, and PMM baselines. The harness uses a private OVMF variable
image per run and drains serial output after QEMU exits.

## Failure-injection coverage

| Case | Current verification |
|---|---|
| Duplicate enqueue / full ready queue | Queue unit tests |
| Full process table | Lifecycle test; registration returns `None` |
| Stale or missing queue reference | Selection drops stale/missing candidates |
| Repeated wake / terminal wake | Lifecycle tests |
| Invalid wait target / unrelated child exit | Lifecycle tests |
| Double reap | Lifecycle test; second call returns `false` |
| Parent exiting while blocked / missing parent | Lifecycle tests cover parent exit and child orphaning; QEMU fault scenario covers wakeup after child termination. |
| Fault exit / no resurrection | QEMU fault-child scenario checks the abnormal wait status and absence of post-fault execution. |
| No runnable process | Host return-decision tests; interrupt path stays in an interruptible kernel idle loop. |
| Address-space/resource cleanup under QEMU | Baseline is asserted by all three scheduler scenarios. |

## Non-goals

Persistent storage/filesystem changes, new filesystem formats, shell
utilities, graphics, ARM64, compatibility layers, networking, audio, USB,
and general performance work are outside this phase.

## Known limitations and exit criteria

Phase 2 acceptance is complete for the documented x86-64 scope. Timer
preemption, active-child waiting, normal and fault exit, parent wakeup,
no-resurrection, exactly-once reaping, and resource-baseline restoration are
covered by QEMU or host tests. Timer fairness and generalized kernel blocking
remain outside the phase's correctness scope.

## Validation performed

- `cargo test -p kernel --tests -- --test-threads=1` — 268 unit tests and
  20 integration tests passed, including boot, scheduler, userland, security,
  heap, and network checks.
- `cargo build -p os` — passed.
- `cargo test -p kernel --test scheduler -- --test-threads=1` — 3 QEMU tests
  passed, including fault exit, no-resurrection, and resource-baseline checks.
- `rustfmt --edition 2024 --check --config skip_children=true Kernel\src\process\scheduler.rs Kernel\tests\scheduler.rs` — passed.
- `cargo fmt --all -- --check` — previously failed because rustfmt reports
  pre-existing formatting differences across unrelated repository files; no
  repository-wide formatting was applied.
