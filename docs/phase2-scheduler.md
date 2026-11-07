# Phase 2 — Scheduler Integration

## 2.1 Scheduler contract (existing behavior)

1. Runnable structure: `VecDeque<ProcessId>` in `Kernel/src/process/scheduler.rs` (`Scheduler.runnable`).
2. Duplicate possible before fix: `enqueue` checks `contains` to prevent.
3. Added by: `enqueue_process` / `Scheduler::enqueue` (process module, timer, wake paths).
4. Removed by: `dequeue`, `block`, `exit_current`, `pick_next`.
5. Current exits: `exit_current` takes `current`, dequeues, increments `terminal_count`.
6. Current blocks: `block_current` dequeues and increments `blocked_count`.
7. Selection: `pick_next` pops front of runnable queue.
8. No runnable: `has_runnable` false; idle loop in main loop.
9. Timer: triggers reschedule via timer interrupt path calling schedule.
10. wait_child: blocks parent (see 2.4).
11. Child exit: `exit_current` + wakeup parent via `wakeup_process`.
12. Terminated findable: terminal_count tracks; `reap` removes.
13. Blocked remain runnable: prevented by `block` dequeue.
14. Protection: `spin::Mutex<Scheduler>`.

## 2.2 Runnable-queue invariants

- Entry: state == Ready.
- Removal: before/during Blocked/Exited/Zombie/Reaped.
- Uniqueness: at most once.
- Wakeup: only explicit wakeup.
- Termination: terminal never re-inserted.
- Selection: skip non-Ready.
- Current: never continue after Exited/Zombie/Reaped.

## 2.3 Operations

| Operation | Required | New | Queue |
|---|---|---|---|
| enqueue | Created/Blocked | Ready | add once |
| block | Running | Blocked | remove |
| wake | Blocked | Ready | add once |
| exit | Running | Exited/Zombie | remove |
| reap | Zombie | Reaped | must not be queued |
| select | Ready | Running | pop front |

## 2.4 wait_child

Parent calls wait_child(child) -> child running -> parent Blocked -> removed from queue -> scheduler selects another -> child exits -> result stored -> parent Ready -> queued once -> resumes with result. Scope: single child.

## 2.5 Child-exit wakeup

Child transitions out of runnable, stores result, locates parent wait, wakes parent only if waiting for that child, queues once. Handles: parent not waiting, different child, parent exited, reparented, multiple exits, other block reasons.

## 2.6 Current-process transitions

- Exit: Running->Exited/Zombie, remove, select other, never resume.
- Block: Running->Blocked, remove, select other, resume only after wakeup.
- Fault: terminate, release resources, preserve status, schedule other.
- Killed: deferred to safe scheduling point under scheduler lock.

## 2.7 No-runnable behavior

Idle loop halts until interrupt (sti_hlt). Never selects blocked/exited; no full-CPU spin; no panic; deadlock avoided by timer/device wake. Tested: one blocked, several blocked, none, timer-wake, child-exit-wake.

## 2.8 Timer

Timer frequency per cpu/mod.rs; preemptive scheduling; slice exhaustion triggers reschedule; blocked/exited never selected at tick; state changes protected by lock; timer state reset after switch.
