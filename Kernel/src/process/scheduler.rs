//! Runnable-queue ownership for the process model.
//!
//! Process state lives in `process::ProcessTable`; this module owns only queue
//! membership and the current-process identifier. Callers must validate and
//! change process state while holding the process-table lock before mutating
//! this queue.

use core::ops::{Deref, DerefMut};
use spin::{Mutex, MutexGuard};

use crate::process::process::ProcessId;

/// The queue is bounded by the maximum process-table size.
const MAX_RUNNABLE: usize = super::MAX_PROCESSES;

/// Queue and current-process bookkeeping. Process states are authoritative in
/// the process table and are deliberately not mirrored here.
pub struct Scheduler {
    runnable: [Option<ProcessId>; MAX_RUNNABLE],
    runnable_len: usize,
    current: Option<ProcessId>,
}

impl Scheduler {
    pub const fn new() -> Self {
        Self {
            runnable: [None; MAX_RUNNABLE],
            runnable_len: 0,
            current: None,
        }
    }

    /// Add one already-validated Ready process. Duplicate and full-queue
    /// attempts are rejected without changing queue membership.
    pub(super) fn enqueue(&mut self, pid: ProcessId) -> bool {
        if self.contains(pid) || self.runnable_len >= MAX_RUNNABLE {
            return false;
        }
        self.runnable[self.runnable_len] = Some(pid);
        self.runnable_len += 1;
        true
    }

    /// Remove a process if it is queued.
    pub(super) fn dequeue(&mut self, pid: ProcessId) -> bool {
        let Some(position) = self.runnable[..self.runnable_len]
            .iter()
            .position(|&queued| queued == Some(pid))
        else {
            return false;
        };
        self.runnable.copy_within(position + 1..self.runnable_len, position);
        self.runnable_len -= 1;
        self.runnable[self.runnable_len] = None;
        true
    }

    pub(super) fn contains(&self, pid: ProcessId) -> bool {
        self.runnable[..self.runnable_len].contains(&Some(pid))
    }

    /// Detach a process from scheduling, clearing it as current when needed.
    pub(super) fn detach(&mut self, pid: ProcessId) {
        self.dequeue(pid);
        if self.current == Some(pid) {
            self.current = None;
        }
    }

    /// Take the next queue entry. The process-table owner must validate its
    /// state before allowing it to run; stale entries are skipped there.
    pub(super) fn pick_next(&mut self) -> Option<ProcessId> {
        if self.runnable_len == 0 {
            return None;
        }
        let next = self.runnable[0].take();
        self.runnable.copy_within(1..self.runnable_len, 0);
        self.runnable_len -= 1;
        self.runnable[self.runnable_len] = None;
        next
    }

    pub(super) fn set_current(&mut self, pid: Option<ProcessId>) {
        self.current = pid;
    }

    pub(super) fn current(&self) -> Option<ProcessId> {
        self.current
    }

    pub(super) fn runnable_count(&self) -> usize {
        self.runnable_len
    }

    pub(super) fn clear(&mut self) {
        self.runnable.fill(None);
        self.runnable_len = 0;
        self.current = None;
    }
}

static SCHEDULER: Mutex<Scheduler> = Mutex::new(Scheduler::new());

pub(super) struct SchedulerGuard {
    guard: Option<MutexGuard<'static, Scheduler>>,
    interrupts_enabled: bool,
}

impl Deref for SchedulerGuard {
    type Target = Scheduler;

    fn deref(&self) -> &Self::Target {
        self.guard.as_deref().expect("scheduler guard released")
    }
}

impl DerefMut for SchedulerGuard {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.guard.as_deref_mut().expect("scheduler guard released")
    }
}

impl Drop for SchedulerGuard {
    fn drop(&mut self) {
        drop(self.guard.take());
        #[cfg(target_os = "none")]
        crate::cpu::restore_interrupts(self.interrupts_enabled);
    }
}

pub(super) fn lock() -> SchedulerGuard {
    // A local timer must not re-enter this lock while it is held. Nested
    // guards restore the interrupt-enable state they observed.
    #[cfg(target_os = "none")]
    let interrupts_enabled = crate::cpu::disable_interrupts();
    #[cfg(not(target_os = "none"))]
    let interrupts_enabled = false;
    let guard = SCHEDULER.lock();
    SchedulerGuard {
        guard: Some(guard),
        interrupts_enabled,
    }
}

#[cfg(test)]
pub(super) fn clear_scheduler() {
    lock().clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_queue_rejects_duplicates_and_missing_removals() {
        let mut scheduler = Scheduler::new();
        let pid = ProcessId(1);

        assert!(scheduler.enqueue(pid));
        assert!(!scheduler.enqueue(pid));
        assert!(!scheduler.dequeue(ProcessId(2)));
        assert_eq!(scheduler.runnable_count(), 1);
        assert_eq!(scheduler.pick_next(), Some(pid));
        assert_eq!(scheduler.pick_next(), None);
    }

    #[test]
    fn ready_queue_rejects_entries_after_capacity() {
        let mut scheduler = Scheduler::new();
        for id in 1..=MAX_RUNNABLE as u64 {
            assert!(scheduler.enqueue(ProcessId(id)));
        }

        assert!(!scheduler.enqueue(ProcessId(MAX_RUNNABLE as u64 + 1)));
        assert_eq!(scheduler.runnable_count(), MAX_RUNNABLE);
    }
}
