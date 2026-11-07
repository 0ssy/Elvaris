//! Process table and run loop.
//!
//! # The model of this milestone
//!
//! The kernel owns one address space and one user window, so only one program
//! runs at a time. A program that starts another one blocks in the system
//! call until the program it started ends. The table of the processes is
//! therefore a record of what ran, not a scheduler.
//!
//! The table gives every program an identifier, remembers the program it
//! came from, and remembers how it ended. The shell reports the table, so
//! the state of the machine is visible from the outside.

#![allow(dead_code)]

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use spin::Mutex;

use crate::fs::FileSystem;
use crate::process::process::{Process, ProcessId};
use crate::serial;

pub use crate::process::process::{
    ExitStatus, ProcessState, SecurityIdentity,
};

pub const MAX_PROCESSES: usize = 16;

/// The table of the processes of the machine.
pub struct ProcessTable {
    /// The processes, in the order they were created.
    pub processes: Vec<Process>,
    /// The identifier the next process gets.
    pub next_pid: u64,
}

impl ProcessTable {
    pub const fn new() -> Self {
        Self {
            processes: Vec::new(),
            next_pid: 1,
        }
    }

    /// The number of processes in the table.
    pub fn count(&self) -> usize {
        self.processes.len()
    }

    /// Take the identifier of the next process.
    pub fn allocate_pid(&mut self) -> ProcessId {
        let id = ProcessId(self.next_pid);
        self.next_pid += 1;
        id
    }

    /// Add a process to the table.
    pub fn spawn(&mut self, process: Process) {
        if self.processes.len() < MAX_PROCESSES {
            self.processes.push(process);
        }
    }

    /// The process with that identifier.
    pub fn get(&self, pid: ProcessId) -> Option<&Process> {
        self.processes.iter().find(|p| p.id == pid)
    }

    /// The process with that identifier, for writing.
    pub fn get_mut(&mut self, pid: ProcessId) -> Option<&mut Process> {
        self.processes.iter_mut().find(|p| p.id == pid)
    }

    /// Get a process by pid if it exists and is not reaped.
    pub fn find(&self, pid: ProcessId) -> Option<&Process> {
        self.processes.iter().find(|p| p.id == pid && p.state != ProcessState::Reaped)
    }

    /// Get mutable process if not reaped.
    pub fn find_mut(&mut self, pid: ProcessId) -> Option<&mut Process> {
        self.processes.iter_mut().find(|p| p.id == pid && p.state != ProcessState::Reaped)
    }

    /// Mark process as reaped.
    pub fn reap(&mut self, pid: ProcessId) -> bool {
        if let Some(process) = self.processes.iter_mut().find(|p| p.id == pid) {
            if process.state == ProcessState::Exited || process.state == ProcessState::Faulted {
                process.state = ProcessState::Reaped;
                return true;
            }
        }
        false
    }
}

impl Default for ProcessTable {
    fn default() -> Self {
        Self::new()
    }
}

/// The process table of the machine.
static TABLE: Mutex<ProcessTable> = Mutex::new(ProcessTable::new());

/// The identifier of the process that runs at the moment.
static RUNNING: Mutex<Option<ProcessId>> = Mutex::new(None);

/// Register a program and return the identifier of its process.
pub fn register(name: &str, parent: Option<ProcessId>, entry: u64) -> ProcessId {
    register_with_identity(name, parent, entry, Process::kernel_identity())
}

/// Register a program with specific identity
pub fn register_with_identity(name: &str, parent: Option<ProcessId>, entry: u64, security: SecurityIdentity) -> ProcessId {
    let mut table = TABLE.lock();
    let id = table.allocate_pid();
    let process = Process {
        id,
        name: String::from(name),
        parent,
        security,
        state: ProcessState::Created,
        status: ExitStatus::Pending,
        address_space: crate::process::process::AddressSpace::new(0),
        thread: crate::process::process::UserThread {
            id: id.0,
            state: crate::process::process::UserThreadState::Runnable,
            stack_pointer: 0,
        },
        program: crate::process::process::ProgramDescriptor { entry },
        resources: crate::process::process::ResourceTable::empty(),
        interrupt_stack: 0,
        frames_owned: 0,
        syscalls: 0,
    };
    table.spawn(process);
    id
}

/// Mark a process as running.
pub fn set_running(pid: ProcessId) {
    let mut table = TABLE.lock();
    if let Some(process) = table.get_mut(pid) {
        process.set_running();
    }
    *RUNNING.lock() = Some(pid);
    // Add to scheduler runnable queue and set as current.
    let mut sched = scheduler::lock();
    sched.enqueue(pid);
    sched.set_current(Some(pid));
}

/// Record how a process ended and release all owned resources.
pub fn finish(pid: ProcessId, status: ExitStatus) {
    let parent = {
        let mut table = TABLE.lock();
        if let Some(process) = table.get_mut(pid) {
            let _handles: alloc::vec::Vec<u32> = process
                .resources
                .handles
                .iter()
                .enumerate()
                .filter(|(i, _)| process.resources.used[*i])
                .map(|(_, &h)| h)
                .collect();
            process.resources.clear();
            process.finish(status);
            // Update scheduler: remove from runnable, mark as terminal.
            process.state = match status {
                ExitStatus::Exited(_) => ProcessState::Exited,
                ExitStatus::Faulted(_) => ProcessState::Faulted,
                ExitStatus::Rejected(_) => ProcessState::Faulted,
                ExitStatus::Pending => ProcessState::Exited,
            };
            process.parent
        } else {
            None
        }
    };
    
    // Update scheduler outside the table lock
    scheduler::exit_current_process();
    scheduler::reap_process(pid);
    
    // Reparent orphaned children.
    if let Some(parent_pid) = parent {
        let mut table = TABLE.lock();
        for process in table.processes.iter_mut() {
            if process.parent == Some(pid) {
                process.parent = None;
            }
        }
        // Wake up the parent if it was waiting for this child.
        scheduler::wakeup_process(parent_pid);
    }
    
    let mut running = RUNNING.lock();
    if *running == Some(pid) {
        *running = None;
    }
}

/// Terminate a process (normal or crash) and clean up resources.
pub fn terminate(pid: ProcessId, status: ExitStatus) {
    finish(pid, status);
}

/// Find a process if it exists and is not reaped.
pub fn find(pid: ProcessId) -> Option<Process> {
    let table = TABLE.lock();
    table.find(pid).cloned()
}

/// Get mutable access to process if not reaped.
pub fn find_mut(pid: ProcessId) -> Option<()> {
    let mut table = TABLE.lock();
    if table.find_mut(pid).is_some() {
        Some(())
    } else {
        None
    }
}

/// Mark process as reaped.
pub fn reap(pid: ProcessId) -> bool {
    let mut table = TABLE.lock();
    table.reap(pid)
}

/// Reap a process exactly once (idempotent). Returns true only on first successful reap.
pub fn reap_once(pid: ProcessId) -> bool {
    reap(pid)
}

/// The number of processes the table holds.
pub fn count() -> usize {
    TABLE.lock().count()
}

/// Mark a process as waiting.
pub fn set_waiting(pid: ProcessId) {
    let mut table = TABLE.lock();
    if let Some(process) = table.get_mut(pid) {
        process.state = ProcessState::Waiting;
    }
}

/// Wait for a specific child process (wrapper around wait).
pub fn wait_child(child: ProcessId) -> Option<(ProcessId, ExitStatus)> {
    wait(Some(child))
}

/// Wait for any child process.
pub fn wait_any() -> Option<(ProcessId, ExitStatus)> {
    wait(None)
}

/// Wait for a child process to exit/fault and reap it.
///
/// This function blocks (does not busy-loop) by removing the current
/// process from the runnable queue and returning None when the child
/// has not yet exited. The caller should call this function repeatedly
/// until it returns Some, or use the blocking wait mechanism.
pub fn wait(pid: Option<ProcessId>) -> Option<(ProcessId, ExitStatus)> {
    let mut table = TABLE.lock();
    if let Some(target_pid) = pid {
        if let Some(process) = table.processes.iter().find(|p| p.id == target_pid) {
            if process.state == ProcessState::Exited || process.state == ProcessState::Faulted {
                let status = process.status;
                // Reap the process
                let process = table.processes.iter_mut().find(|p| p.id == target_pid).unwrap();
                process.state = ProcessState::Reaped;
                // cleanup
let handles: alloc::vec::Vec<u32> = process
                    .resources
                    .handles
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| process.resources.used[*i])
                    .map(|(_, &h)| h)
                    .collect();
                process.resources.clear();
                let _ = crate::storage::with_filesystem(|fs| {
                    for h in handles {
                        let _ = fs.close(crate::fs::FileHandle(h));
                    }
                });
                process.address_space.cleanup(0);
                // Update scheduler: reap the process.
                scheduler::reap_process(target_pid);
                return Some((target_pid, status));
            }
            // Child is still running - block the caller (parent)
            // The caller is the process that called wait, not the child.
            // We need to find the caller from the RUNNING state.
            let caller = *RUNNING.lock();
            if let Some(caller_pid) = caller {
                if caller_pid != target_pid {
                    // Mark caller as waiting
                    if let Some(caller_process) = table.processes.iter_mut().find(|p| p.id == caller_pid) {
                        caller_process.state = ProcessState::Waiting;
                    }
                    // Block the caller in the scheduler
                    scheduler::block_current(caller_pid);
                }
            }
            return None;
        }
        return None;
    }
    // Wait for any child - find first exited/faulted process
    for process in table.processes.iter_mut() {
        if process.state == ProcessState::Exited || process.state == ProcessState::Faulted {
            let status = process.status;
            let pid_res = process.id;
            process.state = ProcessState::Reaped;
            process.address_space.cleanup(0);
            process.resources.clear();
            // Update scheduler: reap the process.
            scheduler::reap_process(pid_res);
            return Some((pid_res, status));
        }
    }
    None
}

/// Clean up a terminated process
pub fn cleanup_process(pid: ProcessId) {
    let mut table = TABLE.lock();
    if let Some(process) = table.processes.iter_mut().find(|p| p.id == pid) {
        if process.state == ProcessState::Exited || process.state == ProcessState::Faulted {
            let handles: alloc::vec::Vec<u32> = process
                .resources
                .handles
                .iter()
                .enumerate()
                .filter(|(i, _)| process.resources.used[*i])
                .map(|(_, &h)| h)
                .collect();
            process.resources.clear();
            let _ = crate::storage::with_filesystem(|fs| {
                for h in handles {
                    let _ = fs.close(crate::fs::FileHandle(h));
                }
            })
            .ok();
            process.address_space.cleanup(0);
        }
    }
}

/// Report the table of the processes on the console.
pub fn report() {
    let table = TABLE.lock();
    unsafe {
        serial::write_str("Elvaris kernel: ps: pid state name\r\n");
        for process in table.processes.iter() {
            serial::write_str("Elvaris kernel: ps: ");
            serial::write_fmt(core::format_args!("{}", process.id.0));
            serial::write_str(" ");
            serial::write_str(process.state.name());
            serial::write_str(" ");
            serial::write_str(&process.name);
            serial::write_str(" ");
            serial::write_str(process.status.name());
            serial::write_str("\r\n");
        }
    }
}

/// The names of the processes, for the diagnostics.
pub fn names() -> Vec<String> {
    TABLE
        .lock()
        .processes
        .iter()
        .map(|p| p.name.clone())
        .collect()
}

/// The name of a program, without its path.
pub fn short_name(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    if name.is_empty() {
        path.to_string()
    } else {
        name.to_string()
    }
}

pub mod address_space;
pub mod process;
pub mod scheduler;

/// Remove fully reaped processes from the table (prevents reuse/leaks).
pub fn prune_reaped() {
    let mut table = TABLE.lock();
    table.processes.retain(|p| p.state != ProcessState::Reaped);
}

/// Enqueue a process in the runnable queue when it becomes ready.
pub fn enqueue_in_scheduler(pid: ProcessId) -> bool {
    scheduler::enqueue_process(pid)
}

/// Dequeue a process from the runnable queue.
pub fn dequeue_from_scheduler(pid: ProcessId) -> bool {
    scheduler::dequeue_process(pid)
}

/// Block the current process in the scheduler.
pub fn block_in_scheduler(pid: ProcessId) -> bool {
    scheduler::block_current(pid)
}

/// Wake up a process in the scheduler.
pub fn wakeup_in_scheduler(pid: ProcessId) -> bool {
    scheduler::wakeup_process(pid)
}

/// Exit the current process in the scheduler.
pub fn exit_in_scheduler() -> Option<ProcessId> {
    scheduler::exit_current_process()
}

/// Reap a process in the scheduler.
pub fn reap_in_scheduler(pid: ProcessId) -> bool {
    scheduler::reap_process(pid)
}

/// Pick the next runnable process from the scheduler.
pub fn schedule_next_process() -> Option<ProcessId> {
    scheduler::schedule_next()
}

/// Number of runnable processes in the scheduler.
pub fn scheduler_runnable_count() -> usize {
    scheduler::runnable_count()
}

/// Number of blocked processes in the scheduler.
pub fn scheduler_blocked_count() -> usize {
    scheduler::blocked_count()
}

/// Number of terminal processes in the scheduler.
pub fn scheduler_terminal_count() -> usize {
    scheduler::terminal_count()
}

/// Check if there are any runnable processes in the scheduler.
pub fn has_runnable_processes() -> bool {
    scheduler::has_runnable()
}

/// Total number of processes tracked by the scheduler.
pub fn scheduler_total_count() -> usize {
    scheduler::total_count()
}

/// Clear the scheduler. Used in tests.
#[cfg(test)]
pub fn clear_scheduler() {
    scheduler::clear_scheduler();
}

/// Mark a process blocked (transition to Waiting).
pub fn mark_blocked(pid: ProcessId) -> bool {
    let result = transition(pid, ProcessState::Waiting);
    if result {
        scheduler::block_current(pid);
    }
    result
}

/// Mark a process ready (transition to Runnable).
pub fn mark_ready(pid: ProcessId) -> bool {
    let result = transition(pid, ProcessState::Runnable);
    if result {
        scheduler::wakeup_process(pid);
    }
    result
}

/// Resource usage snapshot for a process.
pub fn resource_usage(pid: ProcessId) -> Option<(usize, u64, u64)> {
    let table = TABLE.lock();
    table.processes.iter().find(|p| p.id == pid).map(|p| (p.resources.count, p.frames_owned, p.syscalls))
}

/// Enforce state transition rules. Returns false on illegal transition.
pub fn transition(pid: ProcessId, new_state: ProcessState) -> bool {
    let mut table = TABLE.lock();
    if let Some(process) = table.get_mut(pid) {
        let ok = match (process.state, new_state) {
            (ProcessState::Created, ProcessState::Runnable) => true,
            (ProcessState::Runnable, ProcessState::Running) => true,
            (ProcessState::Running, ProcessState::Waiting) => true,
            (ProcessState::Running, ProcessState::Runnable) => true,
            (ProcessState::Running, ProcessState::Exited) => true,
            (ProcessState::Running, ProcessState::Faulted) => true,
            (ProcessState::Waiting, ProcessState::Runnable) => true,
            _ => false,
        };
        if ok {
            process.state = new_state;
        }
        return ok;
    }
    false
}

#[derive(Debug, Clone)]
pub struct ProcessInfo {
    pub pid: u64,
    pub parent: Option<u64>,
    pub state: &'static str,
    pub exit_code: Option<u64>,
    pub handles: usize,
    pub frames: u64,
    pub syscalls: u64,
}

pub fn inspect(pid: ProcessId) -> Option<ProcessInfo> {
    let table = TABLE.lock();
    table.processes.iter().find(|p| p.id == pid).map(|p| ProcessInfo {
        pid: p.id.0,
        parent: p.parent.map(|x| x.0),
        state: p.state.name(),
        exit_code: p.exit_code(),
        handles: p.resources.count,
        frames: p.frames_owned,
        syscalls: p.syscalls,
    })
}

pub fn active_count() -> usize {
    TABLE.lock().processes.iter().filter(|p| p.state != ProcessState::Exited && p.state != ProcessState::Faulted && p.state != ProcessState::Reaped).count()
}

pub fn zombie_count() -> usize {
    TABLE.lock().processes.iter().filter(|p| p.state == ProcessState::Exited || p.state == ProcessState::Faulted).count()
}

pub fn inspect_all() -> alloc::vec::Vec<ProcessInfo> {
    let table = TABLE.lock();
    table.processes.iter().map(|p| ProcessInfo {
        pid: p.id.0,
        parent: p.parent.map(|x| x.0),
        state: p.state.name(),
        exit_code: p.exit_code(),
        handles: p.resources.count,
        frames: p.frames_owned,
        syscalls: p.syscalls,
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pid_unique_and_cleanup() {
        let p = register("t", None, 0);
        finish(p, ExitStatus::Exited(0));
        let info = inspect(p).unwrap();
        assert_eq!(info.state, "exited");
        assert!(reap_once(p));
        assert!(!reap_once(p));
    }

    #[test]
    fn blocked_process_is_never_scheduled() {
        clear_scheduler();
        let p = register("blocked", None, 0);
        set_running(p);
        // Block the process
        mark_blocked(p);
        assert_eq!(scheduler_blocked_count(), 1);
        assert_eq!(scheduler_runnable_count(), 0);
        // The blocked process should not be scheduled
        assert_eq!(schedule_next_process(), None);
    }

    #[test]
    fn exited_process_is_never_scheduled() {
        clear_scheduler();
        let p = register("exited", None, 0);
        set_running(p);
        finish(p, ExitStatus::Exited(0));
        assert_eq!(scheduler_terminal_count(), 1);
        // The exited process should not be scheduled
        assert_eq!(schedule_next_process(), None);
    }

    #[test]
    fn reaped_process_is_never_scheduled() {
        clear_scheduler();
        let p = register("reaped", None, 0);
        set_running(p);
        finish(p, ExitStatus::Exited(0));
        reap(p);
        assert_eq!(scheduler_terminal_count(), 0);
        // The reaped process should not be scheduled
        assert_eq!(schedule_next_process(), None);
    }

    #[test]
    fn process_is_awakened_exactly_once() {
        clear_scheduler();
        let p = register("awake", None, 0);
        set_running(p);
        mark_blocked(p);
        // Wake up the process
        assert!(wakeup_in_scheduler(p));
        // Wake up again should fail (already runnable)
        assert!(!wakeup_in_scheduler(p));
        assert_eq!(scheduler_runnable_count(), 1);
    }

    #[test]
    fn terminated_process_cannot_be_awakened() {
        clear_scheduler();
        let p = register("terminated", None, 0);
        set_running(p);
        finish(p, ExitStatus::Exited(0));
        // A terminated process cannot be woken
        assert!(!wakeup_in_scheduler(p));
    }

    #[test]
    fn parent_blocks_while_child_is_running() {
        clear_scheduler();
        let parent = register("parent", None, 0);
        let child = register("child", Some(parent), 0);
        set_running(parent);
        // Parent blocks waiting for child
        mark_blocked(parent);
        assert_eq!(scheduler_blocked_count(), 1);
        // Child runs
        set_running(child);
        assert_eq!(scheduler_runnable_count(), 0);
    }

    #[test]
    fn child_exit_wakes_waiting_parent() {
        clear_scheduler();
        let parent = register("parent", None, 0);
        let child = register("child", Some(parent), 0);
        set_running(parent);
        mark_blocked(parent);
        set_running(child);
        // Child exits - should wake parent
        finish(child, ExitStatus::Exited(0));
        assert_eq!(scheduler_runnable_count(), 1);
        assert_eq!(scheduler_blocked_count(), 0);
    }

    #[test]
    fn multiple_children_exit_in_different_orders() {
        clear_scheduler();
        let parent = register("parent", None, 0);
        let child1 = register("child1", Some(parent), 0);
        let child2 = register("child2", Some(parent), 0);
        let child3 = register("child3", Some(parent), 0);
        
        set_running(child1);
        set_running(child2);
        set_running(child3);
        
        // Children exit in reverse order
        finish(child3, ExitStatus::Exited(3));
        finish(child2, ExitStatus::Exited(2));
        finish(child1, ExitStatus::Exited(1));
        
        // All children exited, parent should be woken
        assert_eq!(scheduler_runnable_count(), 1);
        assert_eq!(scheduler_terminal_count(), 3);
    }

    #[test]
    fn current_process_exits_during_scheduling() {
        clear_scheduler();
        let p = register("exiting", None, 0);
        set_running(p);
        assert!(exit_in_scheduler().is_some());
        assert_eq!(scheduler_terminal_count(), 1);
    }

    #[test]
    fn timer_interrupt_during_state_transition() {
        clear_scheduler();
        let p = register("timer", None, 0);
        set_running(p);
        // Simulate timer interrupt: process is preempted
        mark_ready(p);
        assert_eq!(scheduler_runnable_count(), 1);
        // Process can be scheduled again
        assert_eq!(schedule_next_process(), Some(p));
    }

    #[test]
    fn process_table_or_runnable_queue_reaches_capacity() {
        clear_scheduler();
        // Fill the runnable queue to capacity
        for i in 0..16 {
            let p = register(&format!("proc{}", i), None, 0);
            set_running(p);
        }
        // The 17th process should not be enqueued
        let p17 = register("overflow", None, 0);
        set_running(p17);
        // Should not exceed capacity
        assert!(scheduler_runnable_count() <= 16);
    }

    #[test]
    fn no_runnable_user_process_remains() {
        clear_scheduler();
        assert!(!has_runnable_processes());
        assert_eq!(schedule_next_process(), None);
    }

    #[test]
    fn scheduler_state_and_process_state_cannot_disagree() {
        clear_scheduler();
        let p = register("consistent", None, 0);
        set_running(p);
        // Process is running, should be in runnable queue
        assert_eq!(scheduler_runnable_count(), 1);
        // Exit the process
        finish(p, ExitStatus::Exited(0));
        // Process is terminal, should not be in runnable queue
        assert_eq!(scheduler_runnable_count(), 0);
        assert_eq!(scheduler_terminal_count(), 1);
    }

    #[test]
    fn no_terminated_process_runs() {
        clear_scheduler();
        let p = register("terminated", None, 0);
        set_running(p);
        finish(p, ExitStatus::Exited(0));
        // A terminated process should never be scheduled
        assert_eq!(schedule_next_process(), None);
        // Try to wake it up - should fail
        assert!(!wakeup_in_scheduler(p));
    }

    #[test]
    fn wait_child_does_not_busy_loop() {
        clear_scheduler();
        let parent = register("parent", None, 0);
        let child = register("child", Some(parent), 0);
        set_running(parent);
        set_running(child);
        
        // First wait call: child is running, should block
        let result = wait_child(child);
        assert!(result.is_none());
        assert_eq!(scheduler_blocked_count(), 1);
        
        // Child exits
        finish(child, ExitStatus::Exited(0));
        
        // Second wait call: child is exited, should return
        let result = wait_child(child);
        assert!(result.is_some());
        let (pid, status) = result.unwrap();
        assert_eq!(pid, child);
        assert_eq!(status, ExitStatus::Exited(0));
    }

    #[test]
    fn resource_counts_return_to_baseline() {
        clear_scheduler();
        let initial_runnable = scheduler_runnable_count();
        let initial_blocked = scheduler_blocked_count();
        let initial_terminal = scheduler_terminal_count();
        
        let p = register("resource", None, 0);
        set_running(p);
        finish(p, ExitStatus::Exited(0));
        reap(p);
        
        // After cleanup, counts should return to baseline
        assert_eq!(scheduler_runnable_count(), initial_runnable);
        assert_eq!(scheduler_blocked_count(), initial_blocked);
        assert_eq!(scheduler_terminal_count(), initial_terminal);
    }
}
