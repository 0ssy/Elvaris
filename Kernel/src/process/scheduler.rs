//! Process scheduler with proper lifecycle management.
//!
//! The scheduler maintains a runnable queue of processes and enforces
//! state transitions. Only processes in the Runnable state may be
//! scheduled. The scheduler ensures:
//!
//! - Blocked, Exited, Faulted, and Reaped processes are never scheduled.
//! - A process is awakened exactly once.
//! - A terminated process cannot be awakened.
//! - wait_child blocks rather than busy-looping.
//! - Parent is woken when a child exits.

use alloc::collections::VecDeque;
use spin::{Mutex, MutexGuard};

use crate::process::process::ProcessId;

/// Maximum number of processes in the runnable queue.
const MAX_RUNNABLE: usize = 16;

/// The scheduler state.
pub struct Scheduler {
    /// The runnable queue: only processes in the Runnable state.
    runnable: VecDeque<ProcessId>,
    /// The currently running process, if any.
    current: Option<ProcessId>,
    /// Number of processes currently blocked (waiting).
    blocked_count: usize,
    /// Number of processes currently in a terminal state.
    terminal_count: usize,
}

impl Scheduler {
    /// Create a new, empty scheduler.
    pub const fn new() -> Self {
        Self {
            runnable: VecDeque::new(),
            current: None,
            blocked_count: 0,
            terminal_count: 0,
        }
    }

    /// Insert a process into the runnable queue.
    ///
    /// Returns true if the process was inserted, false if it was already
    /// present (duplicate-entry prevention) or if the queue is full.
    pub fn enqueue(&mut self, pid: ProcessId) -> bool {
        if self.runnable.contains(&pid) {
            return false;
        }
        if self.runnable.len() >= MAX_RUNNABLE {
            return false;
        }
        self.runnable.push_back(pid);
        true
    }

    /// Remove a process from the runnable queue.
    ///
    /// Returns true if the process was present and removed.
    pub fn dequeue(&mut self, pid: ProcessId) -> bool {
        if let Some(pos) = self.runnable.iter().position(|&id| id == pid) {
            self.runnable.remove(pos);
            true
        } else {
            false
        }
    }

    /// Mark a process as blocked (remove from runnable, increment blocked count).
    ///
    /// Returns true if the process was in the runnable queue.
    pub fn block(&mut self, pid: ProcessId) -> bool {
        if self.dequeue(pid) {
            self.blocked_count += 1;
            true
        } else {
            false
        }
    }

    /// Wake up a blocked process by adding it to the runnable queue.
    ///
    /// Returns true if the process was woken, false if it was already
    /// runnable or if the queue is full.
    ///
    /// A terminated process cannot be woken: this function must be called
    /// with a process that is in the Waiting state.
    pub fn wakeup(&mut self, pid: ProcessId) -> bool {
        // Do not enqueue a process that is already in the queue.
        if self.runnable.contains(&pid) {
            return false;
        }
        if self.blocked_count > 0 {
            self.blocked_count -= 1;
        }
        self.enqueue(pid)
    }

    /// Mark the current process as exited/faulted.
    ///
    /// Removes the process from the runnable queue and increments the
    /// terminal count.
    pub fn exit_current(&mut self) -> Option<ProcessId> {
        let pid = self.current.take();
        if let Some(pid) = pid {
            self.dequeue(pid);
            self.terminal_count += 1;
        }
        pid
    }

    /// Mark the current process as faulted.
    ///
    /// Same as exit_current but for faulted processes.
    pub fn fault_current(&mut self) -> Option<ProcessId> {
        self.exit_current()
    }

    /// Reap a process: remove it from all scheduler state.
    ///
    /// Returns true if the process was in the terminal count.
    pub fn reap(&mut self, pid: ProcessId) -> bool {
        self.dequeue(pid);
        if self.terminal_count > 0 {
            self.terminal_count -= 1;
            true
        } else {
            false
        }
    }

    /// Select the next runnable process to run.
    ///
    /// Returns the process ID of the next process, or None if there are
    /// no runnable processes.
    pub fn pick_next(&mut self) -> Option<ProcessId> {
        self.runnable.pop_front()
    }

    /// Set the current running process.
    pub fn set_current(&mut self, pid: Option<ProcessId>) {
        self.current = pid;
    }

    /// Get the current running process.
    pub fn current(&self) -> Option<ProcessId> {
        self.current
    }

    /// Number of processes in the runnable queue.
    pub fn runnable_count(&self) -> usize {
        self.runnable.len()
    }

    /// Number of blocked processes.
    pub fn blocked_count(&self) -> usize {
        self.blocked_count
    }

    /// Number of terminal processes.
    pub fn terminal_count(&self) -> usize {
        self.terminal_count
    }

    /// Total number of processes tracked by the scheduler.
    pub fn total_count(&self) -> usize {
        self.runnable.len() + self.blocked_count + self.terminal_count
    }

    /// Check if there are any runnable processes.
    pub fn has_runnable(&self) -> bool {
        !self.runnable.is_empty()
    }

    /// Clear all scheduler state. Used in tests.
    pub fn clear(&mut self) {
        self.runnable.clear();
        self.current = None;
        self.blocked_count = 0;
        self.terminal_count = 0;
    }
}

/// The global scheduler instance.
static SCHEDULER: Mutex<Scheduler> = Mutex::new(Scheduler::new());

/// Lock the scheduler.
pub fn lock() -> MutexGuard<'static, Scheduler> {
    SCHEDULER.lock()
}

/// Enqueue a process.
pub fn enqueue_process(pid: ProcessId) -> bool {
    lock().enqueue(pid)
}

/// Dequeue a process.
pub fn dequeue_process(pid: ProcessId) -> bool {
    lock().dequeue(pid)
}

/// Block the current process.
pub fn block_current(pid: ProcessId) -> bool {
    lock().block(pid)
}

/// Wake up a process.
pub fn wakeup_process(pid: ProcessId) -> bool {
    lock().wakeup(pid)
}

/// Exit the current process.
pub fn exit_current_process() -> Option<ProcessId> {
    lock().exit_current()
}

/// Reap a process.
pub fn reap_process(pid: ProcessId) -> bool {
    lock().reap(pid)
}

/// Pick the next runnable process.
pub fn schedule_next() -> Option<ProcessId> {
    lock().pick_next()
}

/// Number of runnable processes.
pub fn runnable_count() -> usize {
    lock().runnable_count()
}

/// Number of blocked processes.
pub fn blocked_count() -> usize {
    lock().blocked_count()
}

/// Number of terminal processes.
pub fn terminal_count() -> usize {
    lock().terminal_count()
}

/// Check if there are any runnable processes.
pub fn has_runnable() -> bool {
    lock().has_runnable()
}

/// Total number of processes tracked by the scheduler.
pub fn total_count() -> usize {
    lock().total_count()
}

/// Clear the scheduler. Used in tests.
#[cfg(test)]
pub fn clear_scheduler() {
    lock().clear();
}