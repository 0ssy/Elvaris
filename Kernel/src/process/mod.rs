//! Process table and run loop.
//!
//! Each process owns its lifecycle state and, once prepared, a saved x86-64
//! interrupt context and private address space. The scheduler coordinates
//! runnable contexts; a parent waiting for a child is resumed with that
//! child's result after the child exits.

#![allow(dead_code)]

use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::{Deref, DerefMut};
use spin::{Mutex, MutexGuard};

use crate::fs::FileSystem;
use crate::process::process::{
    ExecutionContext, Process, ProcessId, ResourceTableInsertError, MAX_RESOURCES,
};
use crate::serial;

pub use crate::process::process::{
    ExitStatus, ProcessState, SecurityIdentity,
};

pub const MAX_PROCESSES: usize = 16;

/// The process identifier of the first program of the machine (init).
pub const INIT_PID: ProcessId = ProcessId(1);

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
    pub fn allocate_pid(&mut self) -> Option<ProcessId> {
        let next_pid = self.next_pid.checked_add(1)?;
        let id = ProcessId(self.next_pid);
        self.next_pid = next_pid;
        Some(id)
    }

    /// Add a process to the table.
    pub fn spawn(&mut self, process: Process) -> bool {
        if self.processes.len() >= MAX_PROCESSES {
            return false;
        }
        self.processes.push(process);
        true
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

}

impl Default for ProcessTable {
    fn default() -> Self {
        Self::new()
    }
}

/// The process table of the machine.
struct ProcessTableMutex(Mutex<ProcessTable>);

struct ProcessTableGuard<'a> {
    guard: Option<MutexGuard<'a, ProcessTable>>,
    interrupts_enabled: bool,
}

impl Deref for ProcessTableGuard<'_> {
    type Target = ProcessTable;

    fn deref(&self) -> &Self::Target {
        self.guard.as_deref().expect("process table guard released")
    }
}

impl DerefMut for ProcessTableGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.guard.as_deref_mut().expect("process table guard released")
    }
}

impl Drop for ProcessTableGuard<'_> {
    fn drop(&mut self) {
        drop(self.guard.take());
        #[cfg(target_os = "none")]
        crate::cpu::restore_interrupts(self.interrupts_enabled);
    }
}

impl ProcessTableMutex {
    const fn new(table: ProcessTable) -> Self {
        Self(Mutex::new(table))
    }

    fn lock(&self) -> ProcessTableGuard<'_> {
        // A local timer must not re-enter this lock while it is held. Nested
        // guards restore the interrupt-enable state they observed.
        #[cfg(target_os = "none")]
        let interrupts_enabled = crate::cpu::disable_interrupts();
        #[cfg(not(target_os = "none"))]
        let interrupts_enabled = false;
        let guard = self.0.lock();
        ProcessTableGuard {
            guard: Some(guard),
            interrupts_enabled,
        }
    }
}

static TABLE: ProcessTableMutex = ProcessTableMutex::new(ProcessTable::new());
static REAP_LOCK: Mutex<()> = Mutex::new(());
static DEFERRED_CONTEXTS: Mutex<
    [Option<Arc<spin::Mutex<crate::process::process::ExecutionContext>>>; MAX_PROCESSES],
> =
    Mutex::new([const { None }; MAX_PROCESSES]);

/// Register a program and return the identifier of its process.
pub fn register(name: &str, parent: Option<ProcessId>, entry: u64) -> Option<ProcessId> {
    register_result(name, parent, entry).ok()
}

/// Register a program with specific identity
pub fn register_with_identity(
    name: &str,
    parent: Option<ProcessId>,
    entry: u64,
    security: SecurityIdentity,
) -> Option<ProcessId> {
    try_register_with_identity(name, parent, entry, security).ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessRegistrationError {
    Capacity,
    PidExhausted,
}

pub fn register_result(
    name: &str,
    parent: Option<ProcessId>,
    entry: u64,
) -> Result<ProcessId, ProcessRegistrationError> {
    register_process(name, parent, entry, None)
}

pub fn try_register_with_identity(
    name: &str,
    parent: Option<ProcessId>,
    entry: u64,
    security: SecurityIdentity,
) -> Result<ProcessId, ProcessRegistrationError> {
    register_process(name, parent, entry, Some(security))
}

fn register_process(
    name: &str,
    parent: Option<ProcessId>,
    entry: u64,
    security: Option<SecurityIdentity>,
) -> Result<ProcessId, ProcessRegistrationError> {
    let mut table = TABLE.lock();
    if table.count() >= MAX_PROCESSES {
        return Err(ProcessRegistrationError::Capacity);
    }
    let id = table
        .allocate_pid()
        .ok_or(ProcessRegistrationError::PidExhausted)?;
    let security = security.unwrap_or_else(|| {
        parent
            .and_then(|parent| table.find(parent).map(|process| process.security.clone()))
            .unwrap_or_else(Process::kernel_identity)
    });
    let process = Process {
        id,
        name: String::from(name),
        parent,
        wait_target: None,
        wake_result: None,
        wait_status_buffer: None,
        security,
        state: ProcessState::Created,
        status: ExitStatus::Pending,
        address_space: crate::process::process::AddressSpace::new(0),
        execution_context: None,
        thread: crate::process::process::UserThread {
            id: id.0,
            state: crate::process::process::UserThreadState::Runnable,
            stack_pointer: 0,
        },
        program: crate::process::process::ProgramDescriptor { entry },
        fds: crate::process::process::FdTable::console(),
        interrupt_stack: 0,
        frames_owned: 0,
        syscalls: 0,
        started_at_tick: crate::cpu::timer::timer_ticks(),
        cpu_ticks: 0,
    };
    if table.spawn(process) {
        Ok(id)
    } else {
        Err(ProcessRegistrationError::Capacity)
    }
}

/// Install the first x86-64 user context for a process.
pub fn install_execution_context(
    pid: ProcessId,
    frame: crate::cpu::vectors::InterruptFrame,
    address_space_root: u64,
) -> bool {
    if address_space_root == 0 || address_space_root & 0xFFF != 0 {
        return false;
    }

    let mut table = TABLE.lock();
    let Some(process) = table.get_mut(pid) else {
        return false;
    };
    if process.execution_context.is_some()
        || !matches!(process.state, ProcessState::Created | ProcessState::Running)
    {
        return false;
    }

    let context = ExecutionContext::new(frame, address_space_root, frame.rsp);
    process.interrupt_stack = context.kernel_stack_top();
    process.address_space.pml4_phys = address_space_root;
    process.execution_context = Some(Arc::new(spin::Mutex::new(context)));
    true
}

/// Transfer address-space ownership to a process before it becomes Ready.
pub fn install_address_space(
    pid: ProcessId,
    address_space: crate::process::process::AddressSpace,
) -> Result<(), crate::process::process::AddressSpace> {
    let mut table = TABLE.lock();
    let Some(process) = table.get_mut(pid) else {
        return Err(address_space);
    };
    if process.state != ProcessState::Created || process.address_space.pml4_phys != 0 {
        return Err(address_space);
    }
    process.frames_owned = address_space.owned_frames_count as u64;
    process.address_space = address_space;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessResourceError {
    ProcessNotFound,
    DuplicateHandle,
    HandleLimit,
    HandleNotOwned,
}

pub fn add_open_handle(pid: ProcessId, handle: u32) -> Result<(), ProcessResourceError> {
    let mut table = TABLE.lock();
    let process = table
        .get_mut(pid)
        .ok_or(ProcessResourceError::ProcessNotFound)?;
    match process.fds.install(handle) {
        Ok(_fd) => Ok(()),
        Err(ResourceTableInsertError::Duplicate) => {
            Err(ProcessResourceError::DuplicateHandle)
        }
        Err(ResourceTableInsertError::Capacity) => Err(ProcessResourceError::HandleLimit),
    }
}

pub fn remove_open_handle(pid: ProcessId, handle: u32) -> Result<(), ProcessResourceError> {
    let mut table = TABLE.lock();
    let process = table
        .get_mut(pid)
        .ok_or(ProcessResourceError::ProcessNotFound)?;
    if process.fds.resources.remove_handle(handle) {
        Ok(())
    } else {
        Err(ProcessResourceError::HandleNotOwned)
    }
}

pub fn owns_open_handle(pid: ProcessId, handle: u32) -> bool {
    TABLE
        .lock()
        .get(pid)
        .is_some_and(|process| process.fds.resources.contains_handle(handle))
}

/// The number of descriptors a process may hold, the standard ones
/// included.
pub use crate::process::process::MAX_FDS;

/// What a change of a descriptor did: the slot that was there before, and
/// the handles that no descriptor holds any more and that the caller has to
/// close in the filesystem.
#[derive(Debug, Clone, Copy)]
pub struct FdChange {
    pub old: Option<crate::process::process::FdSlot>,
    pub released: [u32; MAX_RESOURCES],
    pub released_count: usize,
}

impl FdChange {
    pub const fn none() -> Self {
        Self {
            old: None,
            released: [0; MAX_RESOURCES],
            released_count: 0,
        }
    }

    /// The handles to close, in the filesystem.
    pub fn handles(&self) -> &[u32] {
        &self.released[..self.released_count]
    }
}

/// The errors of a change of a descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FdError {
    ProcessNotFound,
    InvalidDescriptor,
    HandleLimit,
    DuplicateHandle,
}

/// What a descriptor of a process stands for.
pub fn fd_slot(pid: ProcessId, fd: u64) -> Option<crate::process::process::FdSlot> {
    TABLE.lock().get(pid).and_then(|process| process.fds.get(fd))
}

/// Give a process a console descriptor in the lowest free slot (0 when the
/// table is empty) and return the descriptor. `dup` of a console descriptor
/// uses it: the duplicated descriptor must not replace an existing one.
pub fn install_console_fd(pid: ProcessId) -> Result<u64, FdError> {
    let mut table = TABLE.lock();
    let process = table.get_mut(pid).ok_or(FdError::ProcessNotFound)?;
    for fd in 0..MAX_FDS {
        if matches!(process.fds.get(fd as u64), None) {
            process.fds.set(fd, crate::process::process::FdSlot::Console);
            return Ok(fd as u64);
        }
    }
    Err(FdError::HandleLimit)
}

/// Give a handle of the filesystem a free descriptor of a process.
pub fn install_fd(pid: ProcessId, handle: u32) -> Result<u64, FdError> {
    let mut table = TABLE.lock();
    let process = table.get_mut(pid).ok_or(FdError::ProcessNotFound)?;
    match process.fds.install(handle) {
        Ok(fd) => Ok(fd as u64),
        Err(ResourceTableInsertError::Duplicate) => Err(FdError::DuplicateHandle),
        Err(ResourceTableInsertError::Capacity) => Err(FdError::HandleLimit),
    }
}

/// Put a slot into a descriptor. When the slot is a file, `handle` is the
/// handle of the filesystem the descriptor holds; it is registered for the
/// process. The handles that the change released are returned in the
/// result.
pub fn set_fd(
    pid: ProcessId,
    fd: u64,
    slot: crate::process::process::FdSlot,
    handle: Option<u32>,
) -> Result<FdChange, FdError> {
    use crate::process::process::FdSlot;
    let mut table = TABLE.lock();
    let process = table.get_mut(pid).ok_or(FdError::ProcessNotFound)?;
    let index = usize::try_from(fd).map_err(|_| FdError::InvalidDescriptor)?;
    if index >= MAX_FDS {
        return Err(FdError::InvalidDescriptor);
    }
    if process.fds.slot(index).is_none() && matches!(slot, FdSlot::Closed) {
        // Closing a descriptor that is not open is an error, as it is in
        // the classic systems.
        return Err(FdError::InvalidDescriptor);
    }
    if let Some(handle) = handle {
        process
            .fds
            .resources
            .try_add_handle(handle)
            .map_err(|error| match error {
                ResourceTableInsertError::Duplicate => FdError::DuplicateHandle,
                ResourceTableInsertError::Capacity => FdError::HandleLimit,
            })?;
    }
    let old = process.fds.set(index, slot);
    let mut change = FdChange {
        old,
        ..FdChange::none()
    };
    change.released_count = process.fds.prune(&mut change.released);
    Ok(change)
}

/// Change the identity of a process. Only the owner of the machine may do it.
pub fn set_identity(pid: ProcessId, uid: u64, gid: u64) -> bool {
    if uid > u32::MAX as u64 || gid > u32::MAX as u64 {
        return false;
    }
    let mut table = TABLE.lock();
    let Some(process) = table.get_mut(pid) else {
        return false;
    };
    process.security.uid = uid;
    process.security.gid = gid;
    true
}

/// The number of file descriptors that the process that runs now holds,
/// the standard ones excluded. `None` when no program runs.
pub fn open_handles_of_current() -> Option<usize> {
    let pid = current_process()?;
    TABLE
        .lock()
        .get(pid)
        .map(|process| process.fds.file_count())
}

/// The identity of the process that is running now.
pub fn current_identity() -> Option<(u64, u64)> {
    let pid = current_process()?;
    let process = find(pid)?;
    Some((process.security.uid, process.security.gid))
}

pub fn process_resource_table_is_consistent(pid: ProcessId) -> bool {
    TABLE
        .lock()
        .get(pid)
        .is_some_and(|process| process.fds.is_consistent())
}

/// Save a process's complete interrupt return frame.
pub fn save_execution_frame(pid: ProcessId, frame: &crate::cpu::vectors::InterruptFrame) -> bool {
    let mut table = TABLE.lock();
    let Some(context) = table
        .get_mut(pid)
        .and_then(|process| process.execution_context.as_mut())
    else {
        return false;
    };
    context.lock().save_frame(frame);
    true
}

/// Return the stable saved-frame address for a process.
///
/// The pointer remains valid until that process's context is removed. Callers
/// must not retain it across process reaping.
pub fn execution_frame_ptr(pid: ProcessId) -> Option<*mut crate::cpu::vectors::InterruptFrame> {
    let mut table = TABLE.lock();
    table
        .get_mut(pid)?
        .execution_context
        .as_mut()
        .map(|context| context.lock().frame_ptr())
}

/// Address-space root and kernel-entry stack top for a process context.
pub fn execution_context_layout(pid: ProcessId) -> Option<(u64, u64)> {
    let table = TABLE.lock();
    let context = table.get(pid)?.execution_context.as_ref()?;
    let context = context.lock();
    Some((context.address_space_root, context.kernel_stack_top()))
}

/// Activate a selected process's address space and return frame.
pub fn activate_execution_context(
    pid: ProcessId,
) -> Option<*mut crate::cpu::vectors::InterruptFrame> {
    let (root, kernel_stack_top) = execution_context_layout(pid)?;
    // SAFETY: execution contexts retain a live, page-aligned root that maps
    // the kernel image, direct map, and this process's kernel-entry stack.
    unsafe { crate::vmm::page_table::load_pml4(root) };
    crate::cpu::tss::set_privilege_stack(kernel_stack_top);
    execution_frame_ptr(pid)
}

pub fn has_execution_context(pid: ProcessId) -> bool {
    TABLE
        .lock()
        .get(pid)
        .is_some_and(|process| process.execution_context.is_some())
}

pub fn pending_wake_result(pid: ProcessId) -> Option<(ProcessId, ExitStatus)> {
    TABLE.lock().get(pid)?.wake_result
}

/// Remember the record address of a `wait_status` call of the process.
pub fn set_wait_status_buffer(pid: ProcessId, address: u64) -> bool {
    let mut table = TABLE.lock();
    let Some(process) = table.get_mut(pid) else {
        return false;
    };
    process.wait_status_buffer = Some(address);
    true
}

/// Forget the record address of a `wait_status` call.
pub fn clear_wait_status_buffer(pid: ProcessId) {
    let mut table = TABLE.lock();
    if let Some(process) = table.get_mut(pid) {
        process.wait_status_buffer = None;
    }
}

/// Take the record address of a `wait_status` call, so that it is written
/// once.
pub fn take_wait_status_buffer(pid: ProcessId) -> Option<u64> {
    let mut table = TABLE.lock();
    table.get_mut(pid).and_then(|process| process.wait_status_buffer.take())
}

/// Set the return register of a saved process context.
pub fn set_execution_return_value(pid: ProcessId, value: u64) -> bool {
    let mut table = TABLE.lock();
    let Some(context) = table
        .get_mut(pid)
        .and_then(|process| process.execution_context.as_mut())
    else {
        return false;
    };
    context.lock().set_return_value(value);
    true
}

/// Release stacks retired by a process switch.
///
/// The interrupt entry calls this only after a prior return switched away
/// from the stack being released.
pub fn release_deferred_kernel_stacks() {
    #[cfg(target_os = "none")]
    let interrupts_enabled = crate::cpu::disable_interrupts();
    let mut contexts = DEFERRED_CONTEXTS.lock();
    for context in contexts.iter_mut() {
        *context = None;
    }
    drop(contexts);
    #[cfg(target_os = "none")]
    crate::cpu::restore_interrupts(interrupts_enabled);
}

/// Mark a process as running.
pub fn set_running(pid: ProcessId) {
    let mut table = TABLE.lock();
    let Some(state) = table.get(pid).map(|process| process.state) else {
        return;
    };
    if !matches!(state, ProcessState::Created | ProcessState::Runnable | ProcessState::Running) {
        return;
    }

    let mut sched = scheduler::lock();
    match state {
        ProcessState::Created if sched.contains(pid) => return,
        ProcessState::Runnable if !sched.contains(pid) => return,
        ProcessState::Running if sched.current() == Some(pid) => return,
        _ => {}
    }

    if let Some(previous) = sched.current() {
        if previous != pid {
            if !table
                .get(previous)
                .is_some_and(|process| process.state == ProcessState::Running)
                || sched.contains(previous)
                || !sched.enqueue(previous)
            {
                return;
            }
            if let Some(previous_process) = table.get_mut(previous) {
                previous_process.state = ProcessState::Runnable;
            }
            sched.set_current(None);
        }
    }
    match state {
        ProcessState::Created => {
            if let Some(process) = table.get_mut(pid) {
                process.state = ProcessState::Runnable;
            } else {
                return;
            }
        }
        ProcessState::Runnable => {
            if !sched.dequeue(pid) {
                return;
            }
        }
        ProcessState::Running => {
            if sched.current().is_some() {
                return;
            }
        }
        _ => return,
    }
    if let Some(process) = table.get_mut(pid) {
        process.state = ProcessState::Running;
    }
    sched.set_current(Some(pid));
}

/// Record how a process ended and release all owned resources.
pub fn finish(pid: ProcessId, status: ExitStatus) {
    let effective_status = if status == ExitStatus::Pending {
        ExitStatus::Exited(0)
    } else {
        status
    };
    let terminal_state = match effective_status {
        ExitStatus::Faulted(_) | ExitStatus::Rejected(_) => ProcessState::Faulted,
        _ => ProcessState::Exited,
    };

    let mut table = TABLE.lock();
    let Some(process) = table.get_mut(pid) else {
        return;
    };
    if matches!(process.state, ProcessState::Exited | ProcessState::Faulted | ProcessState::Reaped) {
        return;
    }
    process.finish(effective_status);
    process.state = terminal_state;
    process.wait_target = None;
    process.wake_result = None;
    let parent_pid = process.parent;

    let mut sched = scheduler::lock();
    sched.detach(pid);
    // The children of the process that ended become orphans. They are given
    // to init, which reaps them when they end, so that no finished process
    // stays in the table unreaped. init itself has no parent to give its
    // children to.
    let guardian = if pid == INIT_PID || table.get(INIT_PID).is_none() {
        None
    } else {
        Some(INIT_PID)
    };
    for child in &mut table.processes {
        if child.parent == Some(pid) {
            child.parent = guardian;
        }
    }

    if let Some(parent_pid) = parent_pid {
        let should_wake = table
            .get(parent_pid)
            .is_some_and(|parent| {
                parent.state == ProcessState::Waiting
                    && parent.wait_target.is_none_or(|target| target == pid)
            });
        if should_wake && sched.enqueue(parent_pid) {
            if let Some(parent) = table.get_mut(parent_pid) {
                parent.state = ProcessState::Runnable;
                parent.wake_result = Some((pid, effective_status));
            }
        }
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

fn collect_open_handles(
    resources: &crate::process::process::ResourceTable,
) -> ([u32; MAX_RESOURCES], usize) {
    let mut handles = [0; MAX_RESOURCES];
    let mut count = 0;
    for (index, handle) in resources.handles.iter().enumerate() {
        if resources.used[index] {
            handles[count] = *handle;
            count += 1;
        }
    }
    (handles, count)
}

fn apply_closed_handle_results(
    resources: &mut crate::process::process::ResourceTable,
    handles: &[u32; MAX_RESOURCES],
    closed: &[bool; MAX_RESOURCES],
    count: usize,
) -> usize {
    let mut failures = 0;
    for index in 0..count {
        if closed[index] {
            resources.remove_handle(handles[index]);
        } else {
            failures += 1;
        }
    }
    failures
}

/// Mark process as reaped.
pub fn reap(pid: ProcessId) -> bool {
    let _reap_guard = REAP_LOCK.lock();
    let mut table = TABLE.lock();
    let Some(process_index) = table.processes.iter().position(|process| process.id == pid) else {
        return false;
    };
    if !matches!(
        table.processes[process_index].state,
        ProcessState::Exited | ProcessState::Faulted
    ) {
        return false;
    }
    if table.processes[process_index].address_space.owned_frames_count > 0 {
        let failures = table.processes[process_index].address_space.cleanup(0);
        table.processes[process_index].frames_owned =
            table.processes[process_index].address_space.owned_frames_count as u64;
        if failures > 0 {
            return false;
        }
    }
    let (handles, handle_count) = collect_open_handles(&table.processes[process_index].fds.resources);
    drop(table);

    let mut closed = [false; MAX_RESOURCES];
    if handle_count > 0 {
        match crate::storage::with_filesystem(|fs| {
            let mut closed = [false; MAX_RESOURCES];
            for index in 0..handle_count {
                closed[index] = fs.close(crate::fs::FileHandle(handles[index])).is_ok();
            }
            closed
        }) {
            Ok(results) => closed = results,
            Err(error) => unsafe {
                serial::write_str("Elvaris kernel: resource: process handles could not be closed: ");
                serial::write_str(error.description());
                serial::write_newline();
            },
        }
    }

    let mut table = TABLE.lock();
    let Some(process_index) = table.processes.iter().position(|process| process.id == pid) else {
        return false;
    };
    let failed_closes = apply_closed_handle_results(
        &mut table.processes[process_index].fds.resources,
        &handles,
        &closed,
        handle_count,
    );
    if failed_closes > 0 {
        unsafe {
            serial::write_str("Elvaris kernel: resource: process reap deferred; handle close failures=");
            serial::write_fmt(core::format_args!("{}", failed_closes));
            serial::write_newline();
        }
        return false;
    }

    let mut deferred = DEFERRED_CONTEXTS.lock();
    let deferred_slot = if table.processes[process_index].execution_context.is_some() {
        let Some(slot) = deferred.iter().position(Option::is_none) else {
            unsafe {
                serial::write_str("Elvaris kernel: resource: deferred context capacity exhausted\r\n");
            }
            return false;
        };
        Some(slot)
    } else {
        None
    };
    let mut process = table.processes.remove(process_index);
    if let Some(slot) = deferred_slot {
        deferred[slot] = process.execution_context.take();
    }
    process.fds.clear();
    process.state = ProcessState::Reaped;
    process.wait_target = None;
    process.wake_result = None;
    scheduler::lock().detach(pid);
    drop(deferred);
    drop(table);
    true
}

/// Reap a process exactly once (idempotent). Returns true only on first successful reap.
pub fn reap_once(pid: ProcessId) -> bool {
    reap(pid)
}

/// The identifiers of every process in the table, in table order.
pub fn pids() -> alloc::vec::Vec<ProcessId> {
    TABLE.lock().processes.iter().map(|process| process.id).collect()
}

/// The number of processes the table holds.
pub fn count() -> usize {
    TABLE.lock().count()
}

/// Mark a process as waiting.
pub fn set_waiting(pid: ProcessId) {
    let _ = mark_blocked(pid);
}

/// Wait for a specific child process (wrapper around wait).
pub fn wait_child(child: ProcessId) -> Option<(ProcessId, ExitStatus)> {
    wait(Some(child))
}

/// Wait for any child process.
pub fn wait_any() -> Option<(ProcessId, ExitStatus)> {
    wait(None)
}

/// Wait for one child. A running child blocks the current parent and returns
/// `None`; its exit makes the parent Ready. The parent consumes and reaps the
/// result on a later call after it has been selected to run again.
pub fn wait(pid: Option<ProcessId>) -> Option<(ProcessId, ExitStatus)> {
    let mut table = TABLE.lock();
    let parent_pid = scheduler::lock().current()?;
    if table.get(parent_pid)?.state != ProcessState::Running {
        return None;
    }

    if let Some(target_pid) = pid {
        if target_pid == parent_pid
            || table
                .get(target_pid)
                .is_none_or(|child| child.parent != Some(parent_pid))
        {
            return None;
        }
    } else if !table
        .processes
        .iter()
        .any(|child| child.parent == Some(parent_pid))
    {
        return None;
    }

    let completed_child = table
        .processes
        .iter()
        .find(|child| {
            child.parent == Some(parent_pid)
                && pid.is_none_or(|target| child.id == target)
                && matches!(child.state, ProcessState::Exited | ProcessState::Faulted)
        })
        .map(|child| (child.id, child.status));

    if let Some((child_pid, status)) = completed_child {
        let parent = table.get(parent_pid)?;
        if parent
            .wait_target
            .is_some_and(|target| target != child_pid)
        {
            return None;
        }
        drop(table);
        if !reap(child_pid) {
            return None;
        }
        if let Some(parent) = TABLE.lock().get_mut(parent_pid) {
            if parent.wait_target == Some(child_pid)
                || parent.wake_result.is_some_and(|(pid, _)| pid == child_pid)
            {
                parent.wait_target = None;
                parent.wake_result = None;
            }
        }
        return Some((child_pid, status));
    }

    let parent = table.get_mut(parent_pid)?;
    parent.state = ProcessState::Waiting;
    parent.wait_target = pid;
    parent.wake_result = None;
    scheduler::lock().detach(parent_pid);
    None
}

/// Report the table of the processes on the console.
pub fn report() {
    let processes = match current_process() {
        Some(caller) => match inspect_all_for(caller) {
            Ok(processes) => processes,
            Err(_) => {
                unsafe {
                    serial::write_str("Elvaris kernel: ps: inspection failed\r\n");
                }
                return;
            }
        },
        None => inspect_all(),
    };
    unsafe {
        serial::write_str("Elvaris kernel: ps: pid state name\r\n");
        for process in &processes {
            serial::write_str("Elvaris kernel: ps: ");
            serial::write_fmt(core::format_args!("{}", process.pid));
            serial::write_str(" ");
            serial::write_str(process.state);
            serial::write_str(" ");
            serial::write_str(&process.name);
            serial::write_str(" ");
            serial::write_str(process.exit_status);
            serial::write_str(" uid=");
            serial::write_fmt(core::format_args!("{}", process.uid));
            serial::write_str(" gid=");
            serial::write_fmt(core::format_args!("{}", process.gid));
            serial::write_str(" ticks=");
            serial::write_fmt(core::format_args!("{}", process.cpu_ticks));
            serial::write_str(" frames=");
            serial::write_fmt(core::format_args!("{}", process.frames));
            serial::write_str(" handles=");
            serial::write_fmt(core::format_args!("{}", process.handles));
            serial::write_str(" children=");
            serial::write_fmt(core::format_args!("{}", process.child_count));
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

/// Enqueue a process in the runnable queue when it becomes ready.
pub fn enqueue_in_scheduler(pid: ProcessId) -> bool {
    let table = TABLE.lock();
    if table.get(pid).is_none_or(|process| process.state != ProcessState::Runnable) {
        return false;
    }
    scheduler::lock().enqueue(pid)
}

/// Block the current process in the scheduler.
pub fn block_in_scheduler(pid: ProcessId) -> bool {
    mark_blocked(pid)
}

/// Wake up a process in the scheduler.
pub fn wakeup_in_scheduler(pid: ProcessId) -> bool {
    mark_ready(pid)
}

/// Exit the current process in the scheduler.
pub fn exit_in_scheduler() -> Option<ProcessId> {
    let pid = scheduler::lock().current()?;
    finish(pid, ExitStatus::Exited(0));
    Some(pid)
}

/// Reap a process in the scheduler.
pub fn reap_in_scheduler(pid: ProcessId) -> bool {
    reap(pid)
}

/// Pick the next runnable process from the scheduler.
pub fn schedule_next_process() -> Option<ProcessId> {
    let mut table = TABLE.lock();
    let mut sched = scheduler::lock();
    if sched.current().is_some() {
        return None;
    }
    while let Some(pid) = sched.pick_next() {
        let Some(process) = table.get_mut(pid) else {
            continue;
        };
        if process.state != ProcessState::Runnable {
            continue;
        }
        process.state = ProcessState::Running;
        sched.set_current(Some(pid));
        return Some(pid);
    }
    None
}

/// Number of runnable processes in the scheduler.
pub fn scheduler_runnable_count() -> usize {
    scheduler::lock().runnable_count()
}

/// Number of blocked processes in the scheduler.
pub fn scheduler_blocked_count() -> usize {
    TABLE.lock().processes.iter().filter(|p| p.state == ProcessState::Waiting).count()
}

/// Number of terminal processes in the scheduler.
pub fn scheduler_terminal_count() -> usize {
    TABLE.lock().processes.iter().filter(|p| {
        matches!(p.state, ProcessState::Exited | ProcessState::Faulted)
    }).count()
}

/// Check if there are any runnable processes in the scheduler.
pub fn has_runnable_processes() -> bool {
    scheduler_runnable_count() > 0
}

/// Total number of processes tracked by the scheduler.
pub fn scheduler_total_count() -> usize {
    TABLE.lock().processes.iter().filter(|p| p.state != ProcessState::Reaped).count()
}

/// Clear the scheduler. Used in tests.
#[cfg(test)]
pub fn clear_scheduler() {
    *TABLE.lock() = ProcessTable::new();
    scheduler::lock().clear();
    release_deferred_kernel_stacks();
}

/// Mark a process blocked (transition to Waiting).
pub fn mark_blocked(pid: ProcessId) -> bool {
    let mut table = TABLE.lock();
    let current = scheduler::lock().current();
    if current != Some(pid) {
        return false;
    }
    let Some(process) = table.get_mut(pid) else {
        return false;
    };
    if process.state != ProcessState::Running {
        return false;
    }
    process.state = ProcessState::Waiting;
    process.wait_target = None;
    process.wake_result = None;
    scheduler::lock().detach(pid);
    true
}

/// Mark a process ready (transition to Runnable).
pub fn mark_ready(pid: ProcessId) -> bool {
    let mut table = TABLE.lock();
    let Some(process) = table.get(pid) else {
        return false;
    };
    if process.state != ProcessState::Waiting {
        return false;
    }
    let mut sched = scheduler::lock();
    if !sched.enqueue(pid) {
        return false;
    }
    if let Some(process) = table.get_mut(pid) {
        process.state = ProcessState::Runnable;
        process.wait_target = None;
        process.wake_result = None;
    }
    true
}

/// The process currently selected by the scheduler.
pub fn current_process() -> Option<ProcessId> {
    scheduler::lock().current()
}

/// Resource usage snapshot for a process.
pub fn resource_usage(pid: ProcessId) -> Option<(usize, u64, u64)> {
    let table = TABLE.lock();
    table.processes.iter().find(|p| p.id == pid).map(|p| (p.fds.file_count(), p.frames_owned, p.syscalls))
}

/// Count open handles and owned address-space frames across the process table.
pub fn resource_totals() -> (usize, usize) {
    let table = TABLE.lock();
    table.processes.iter().fold((0, 0), |(handles, frames), process| {
        (
            handles + process.fds.file_count(),
            frames + process.address_space.owned_frames_count,
        )
    })
}

pub fn resource_accounting_is_consistent() -> bool {
    let table = TABLE.lock();
    table.processes.iter().all(|process| {
        process.fds.is_consistent()
            && process.frames_owned == process.address_space.owned_frames_count as u64
            && process.address_space.owned_count == process.address_space.owned_frames_count
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceSnapshot {
    pub active_processes: usize,
    pub zombie_processes: usize,
    pub allocated_frames: u64,
    pub user_frames: usize,
    pub user_stacks: usize,
    pub user_stack_pages: usize,
    pub kernel_stacks: usize,
    pub kernel_stack_bytes: usize,
    pub open_handles: usize,
    pub child_status_records: usize,
    pub runnable_processes: usize,
    pub blocked_processes: usize,
    pub active_devices: usize,
    pub network_buffers: usize,
    pub network_buffer_bytes: usize,
    pub heap_capacity_bytes: Option<u64>,
    pub heap_used_bytes: Option<u64>,
}

pub fn resource_snapshot() -> ResourceSnapshot {
    let (
        active_processes,
        zombie_processes,
        user_frames,
        user_stacks,
        kernel_stacks,
        open_handles,
        child_status_records,
    ) = {
        let table = TABLE.lock();
        let mut active_processes = 0;
        let mut zombie_processes = 0;
        let mut user_frames = 0;
        let mut user_stacks = 0;
        let mut kernel_stacks = 0;
        let mut open_handles = 0;
        let mut child_status_records = 0;

        for process in &table.processes {
            match process.state {
                ProcessState::Exited | ProcessState::Faulted => {
                    zombie_processes += 1;
                    if process.parent.is_some() {
                        child_status_records += 1;
                    }
                }
                ProcessState::Reaped => {}
                _ => active_processes += 1,
            }
            user_frames += process.address_space.owned_frames_count;
            if process.address_space.user_pages != 0 {
                user_stacks += 1;
            }
            open_handles += process.fds.file_count();
            if process.execution_context.is_some() {
                kernel_stacks += 1;
            }
        }

        (
            active_processes,
            zombie_processes,
            user_frames,
            user_stacks,
            kernel_stacks,
            open_handles,
            child_status_records,
        )
    };

    let (network_buffers, network_buffer_bytes) = crate::net::buffer::allocation_stats();
    let heap_stats = crate::heap::stats().ok();
    ResourceSnapshot {
        active_processes,
        zombie_processes,
        allocated_frames: crate::pmm::with_allocator(|allocator| allocator.allocated_frames()),
        user_frames,
        user_stacks,
        user_stack_pages: user_stacks.saturating_mul(crate::user::address::USER_STACK_PAGES),
        kernel_stacks,
        kernel_stack_bytes: kernel_stacks
            .saturating_mul(crate::process::process::KERNEL_STACK_SIZE),
        open_handles,
        child_status_records,
        runnable_processes: scheduler_runnable_count(),
        blocked_processes: scheduler_blocked_count(),
        active_devices: crate::device::active_device_count(),
        network_buffers,
        network_buffer_bytes,
        heap_capacity_bytes: heap_stats.map(|stats| stats.arena.capacity),
        heap_used_bytes: heap_stats.map(|stats| stats.arena.used_bytes),
    }
}

/// Enforce state transition rules. Returns false on illegal transition.
pub fn transition(pid: ProcessId, new_state: ProcessState) -> bool {
    let mut table = TABLE.lock();
    let Some(old_state) = table.get(pid).map(|process| process.state) else {
        return false;
    };
    let allowed = matches!(
        (old_state, new_state),
        (ProcessState::Created, ProcessState::Runnable)
            | (ProcessState::Runnable, ProcessState::Running)
            | (ProcessState::Running, ProcessState::Waiting)
            | (ProcessState::Running, ProcessState::Runnable)
            | (ProcessState::Waiting, ProcessState::Runnable)
    );
    if !allowed {
        return false;
    }
    let mut sched = scheduler::lock();
    if matches!(
        (old_state, new_state),
        (ProcessState::Runnable, ProcessState::Running)
            | (ProcessState::Running, ProcessState::Waiting)
            | (ProcessState::Running, ProcessState::Runnable)
    ) && sched.current() != Some(pid)
    {
        return false;
    }
    match (old_state, new_state) {
        (ProcessState::Created, ProcessState::Runnable)
        | (ProcessState::Waiting, ProcessState::Runnable)
        | (ProcessState::Running, ProcessState::Runnable) => {
            if !sched.enqueue(pid) {
                return false;
            }
            if old_state == ProcessState::Running {
                sched.set_current(None);
            }
        }
        (ProcessState::Runnable, ProcessState::Running) => {
            if !sched.dequeue(pid) {
                return false;
            }
            sched.set_current(Some(pid));
        }
        (ProcessState::Running, ProcessState::Waiting) => sched.detach(pid),
        _ => {}
    }
    if let Some(process) = table.get_mut(pid) {
        process.state = new_state;
        if new_state != ProcessState::Waiting {
            process.wait_target = None;
            if new_state != ProcessState::Runnable {
                process.wake_result = None;
            }
        }
    }
    true
}

#[derive(Debug, Clone)]
pub struct ProcessInfo {
    pub pid: u64,
    /// Always zero while process IDs are never reused.
    pub generation: u64,
    pub parent: Option<u64>,
    pub uid: u64,
    pub gid: u64,
    pub state: &'static str,
    pub exit_status: &'static str,
    pub exit_code: Option<u64>,
    pub started_at_tick: u64,
    pub cpu_ticks: u64,
    pub memory_bytes: u64,
    pub handles: usize,
    pub child_count: usize,
    pub frames: u64,
    pub syscalls: u64,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessLookupError {
    NotFound,
    PermissionDenied,
}

pub fn inspect(pid: ProcessId) -> Option<ProcessInfo> {
    let table = TABLE.lock();
    table.find(pid).map(|process| process_info(&table, process))
}

pub fn inspect_for(
    caller: ProcessId,
    target: ProcessId,
) -> Result<ProcessInfo, ProcessLookupError> {
    let table = TABLE.lock();
    let caller_process = table.find(caller).ok_or(ProcessLookupError::NotFound)?;
    let target_process = table.find(target).ok_or(ProcessLookupError::NotFound)?;
    if !can_inspect(caller_process, target_process) {
        return Err(ProcessLookupError::PermissionDenied);
    }
    Ok(process_info(&table, target_process))
}

pub fn inspect_all_for(
    caller: ProcessId,
) -> Result<Vec<ProcessInfo>, ProcessLookupError> {
    let table = TABLE.lock();
    let caller_process = table.find(caller).ok_or(ProcessLookupError::NotFound)?;
    Ok(table
        .processes
        .iter()
        .filter(|target| can_inspect(caller_process, target))
        .map(|target| process_info(&table, target))
        .collect())
}

fn can_inspect(caller: &Process, target: &Process) -> bool {
    caller.security.credentials.is_privileged()
        || caller.security.uid == target.security.uid
        || caller.parent == Some(target.id)
        || target.parent == Some(caller.id)
}

fn process_info(table: &ProcessTable, process: &Process) -> ProcessInfo {
    let context_stack_bytes = process
        .execution_context
        .as_ref()
        .map_or(0, |context| context.lock().kernel_stack_bytes() as u64);
    let memory_bytes = process
        .frames_owned
        .saturating_mul(crate::vmm::page_table::PAGE_SIZE)
        .saturating_add(context_stack_bytes);
    ProcessInfo {
        pid: process.id.0,
        generation: 0,
        parent: process.parent.map(|parent| parent.0),
        uid: process.security.uid,
        gid: process.security.gid,
        state: process.state.name(),
        exit_status: process.status.name(),
        exit_code: process.exit_code(),
        started_at_tick: process.started_at_tick,
        cpu_ticks: process.cpu_ticks,
        memory_bytes,
        handles: process.fds.file_count(),
        child_count: table
            .processes
            .iter()
            .filter(|child| child.parent == Some(process.id))
            .count(),
        frames: process.frames_owned,
        syscalls: process.syscalls,
        name: process.name.clone(),
    }
}

pub fn active_count() -> usize {
    TABLE.lock().processes.iter().filter(|p| p.state != ProcessState::Exited && p.state != ProcessState::Faulted && p.state != ProcessState::Reaped).count()
}

pub fn zombie_count() -> usize {
    TABLE.lock().processes.iter().filter(|p| p.state == ProcessState::Exited || p.state == ProcessState::Faulted).count()
}

pub fn inspect_all() -> alloc::vec::Vec<ProcessInfo> {
    let table = TABLE.lock();
    table
        .processes
        .iter()
        .map(|process| process_info(&table, process))
        .collect()
}

pub fn record_cpu_tick(pid: ProcessId) {
    if let Some(process) = TABLE.lock().get_mut(pid) {
        process.cpu_ticks = process.cpu_ticks.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpu::vectors::InterruptFrame;
    use std::sync::Mutex;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn register(name: &str, parent: Option<ProcessId>, entry: u64) -> ProcessId {
        super::register(name, parent, entry).expect("test process registration")
    }

    #[test]
    fn an_unrepresentable_identity_is_rejected_without_partial_update() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let pid = register("identity", None, 0x1234);
        assert!(set_identity(pid, 17, 19));
        assert!(!set_identity(pid, 23, u32::MAX as u64 + 1));
        let process = inspect(pid).expect("the process remains registered");
        assert_eq!((process.uid, process.gid), (17, 19));
    }

    #[test]
    fn saved_execution_frame_remains_stable_when_process_table_grows() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let pid = register("context", None, 0x1234);
        let initial = InterruptFrame {
            r15: 0,
            r14: 0,
            r13: 0,
            r12: 0,
            r11: 0,
            r10: 0,
            r9: 0,
            r8: 0,
            rdi: 0,
            rsi: 0,
            rbp: 0,
            rbx: 0,
            rdx: 0,
            rcx: 0,
            rax: 0,
            vector: 128,
            error_code: 0,
            rip: 0x1234,
            cs: 0x23,
            rflags: 0x202,
            rsp: 0x8000,
            ss: 0x1B,
        };
        assert!(install_execution_context(pid, initial, 0x1000));
        assert_eq!(
            inspect(pid).unwrap().memory_bytes,
            crate::process::process::KERNEL_STACK_SIZE as u64
        );
        let saved_frame = execution_frame_ptr(pid).expect("installed context frame");

        for index in 1..MAX_PROCESSES {
            register("table-growth", None, index as u64);
        }

        let updated = InterruptFrame {
            rip: 0x5678,
            rsp: 0x9000,
            rax: 42,
            ..initial
        };
        assert!(save_execution_frame(pid, &updated));
        let frame_after_growth = execution_frame_ptr(pid).expect("saved context frame");
        assert_eq!(frame_after_growth, saved_frame);
        // SAFETY: the process has not been reaped; its context owns this
        // stable frame allocation for the duration of this test.
        let restored = unsafe { *frame_after_growth };
        assert_eq!(restored.rip, updated.rip);
        assert_eq!(restored.rsp, updated.rsp);
        assert_eq!(restored.rax, updated.rax);

        let (root, kernel_stack_top) =
            execution_context_layout(pid).expect("installed context layout");
        assert_eq!(root, 0x1000);
        assert_eq!(kernel_stack_top & 0xF, 0);
        clear_scheduler();
    }

    #[test]
    fn pid_unique_and_cleanup() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let p = register("t", None, 0);
        finish(p, ExitStatus::Exited(0));
        let info = inspect(p).unwrap();
        assert_eq!(info.state, "exited");
        assert!(reap_once(p));
        assert!(!reap_once(p));
    }

    #[test]
    fn pid_allocation_is_monotonic_and_stops_before_wraparound() {
        let mut table = ProcessTable::new();
        assert_eq!(table.allocate_pid(), Some(ProcessId(1)));
        assert_eq!(table.allocate_pid(), Some(ProcessId(2)));
        table.next_pid = u64::MAX;
        assert_eq!(table.allocate_pid(), None);
        assert_eq!(table.next_pid, u64::MAX);
    }

    #[test]
    fn process_registration_reports_capacity_and_pid_exhaustion_separately() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        TABLE.lock().next_pid = u64::MAX;
        assert_eq!(
            register_result("exhausted", None, 0),
            Err(ProcessRegistrationError::PidExhausted)
        );

        clear_scheduler();
        for _ in 0..MAX_PROCESSES {
            register("capacity", None, 0);
        }
        assert_eq!(
            register_result("full", None, 0),
            Err(ProcessRegistrationError::Capacity)
        );
        clear_scheduler();
    }

    #[test]
    fn reaped_pid_is_not_reused_for_a_later_process() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let mut previous = None;
        for _ in 0..40 {
            let pid = register("repeated", None, 0);
            assert!(previous.is_none_or(|previous: ProcessId| pid > previous));
            finish(pid, ExitStatus::Exited(0));
            assert!(reap_once(pid));
            assert!(inspect(pid).is_none());
            previous = Some(pid);
        }
        clear_scheduler();
    }

    #[test]
    fn inspection_is_a_permission_checked_snapshot_with_inherited_identity() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let user = SecurityIdentity {
            uid: crate::security::USER_UID,
            gid: crate::security::USER_GID,
            credentials: crate::security::Credentials::user(),
        };
        let parent = register_with_identity("parent", None, 0, user.clone()).unwrap();
        let child = register("child", Some(parent), 0);
        let service = SecurityIdentity {
            uid: crate::security::identity::SERVICE_UID,
            gid: crate::security::identity::SERVICE_GID,
            credentials: crate::security::Credentials::service(),
        };
        let unrelated = register_with_identity("unrelated", None, 0, service).unwrap();

        let child_info = inspect_for(parent, child).unwrap();
        assert_eq!(child_info.parent, Some(parent.0));
        assert_eq!(child_info.uid, crate::security::USER_UID);
        assert_eq!(child_info.gid, crate::security::USER_GID);
        assert_eq!(child_info.name, "child");
        assert_eq!(child_info.generation, 0);
        assert_eq!(inspect_for(parent, parent).unwrap().child_count, 1);
        record_cpu_tick(child);
        record_cpu_tick(child);
        assert_eq!(inspect_for(parent, child).unwrap().cpu_ticks, 2);
        assert_eq!(inspect(child).unwrap().uid, crate::security::USER_UID);
        assert_eq!(
            inspect_for(unrelated, child).unwrap_err(),
            ProcessLookupError::PermissionDenied
        );
        assert_eq!(
            inspect_for(unrelated, ProcessId(u64::MAX)).unwrap_err(),
            ProcessLookupError::NotFound
        );
        let visible = inspect_all_for(parent).unwrap();
        assert!(visible.iter().any(|info| info.pid == child.0));
        assert!(!visible.iter().any(|info| info.pid == unrelated.0));

        finish(child, ExitStatus::Exited(23));
        let zombie = inspect_for(parent, child).unwrap();
        assert_eq!(zombie.state, "exited");
        assert_eq!(zombie.exit_code, Some(23));
        assert!(reap_once(child));
        assert_eq!(
            inspect_for(parent, child).unwrap_err(),
            ProcessLookupError::NotFound
        );
        clear_scheduler();
    }

    #[test]
    fn blocked_process_is_never_scheduled() {
        let _guard = TEST_LOCK.lock().unwrap();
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
        let _guard = TEST_LOCK.lock().unwrap();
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
        let _guard = TEST_LOCK.lock().unwrap();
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
        let _guard = TEST_LOCK.lock().unwrap();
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
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let p = register("terminated", None, 0);
        set_running(p);
        finish(p, ExitStatus::Exited(0));
        // A terminated process cannot be woken
        assert!(!wakeup_in_scheduler(p));
    }

    #[test]
    fn parent_blocks_while_child_is_running() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let parent = register("parent", None, 0);
        let child = register("child", Some(parent), 0);
        set_running(parent);
        assert!(wait_child(child).is_none());
        assert_eq!(scheduler_blocked_count(), 1);
        // Child runs
        set_running(child);
        assert_eq!(scheduler_runnable_count(), 0);
    }

    #[test]
    fn child_exit_wakes_waiting_parent() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let parent = register("parent", None, 0);
        let child = register("child", Some(parent), 0);
        set_running(parent);
        assert!(wait_child(child).is_none());
        set_running(child);
        // Child exits - should wake parent
        finish(child, ExitStatus::Exited(42));
        assert_eq!(scheduler_runnable_count(), 1);
        assert_eq!(scheduler_blocked_count(), 0);
        assert_eq!(schedule_next_process(), Some(parent));
        assert_eq!(wait_child(child), Some((child, ExitStatus::Exited(42))));
        assert!(inspect(child).is_none());
    }

    #[test]
    fn wait_returns_a_child_that_exited_before_the_wait() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let parent = register("parent", None, 0);
        let child = register("child", Some(parent), 0);

        set_running(child);
        finish(child, ExitStatus::Exited(11));
        set_running(parent);

        assert_eq!(wait_child(child), Some((child, ExitStatus::Exited(11))));
        assert!(find(child).is_none());
    }

    #[test]
    fn child_exit_does_not_wake_parent_waiting_for_another_child() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let parent = register("parent", None, 0);
        let awaited = register("awaited", Some(parent), 0);
        let unrelated = register("unrelated", Some(parent), 0);

        set_running(parent);
        assert!(wait_child(awaited).is_none());
        set_running(unrelated);
        finish(unrelated, ExitStatus::Exited(3));

        assert_eq!(scheduler_blocked_count(), 1);
        assert_eq!(scheduler_runnable_count(), 0);

        set_running(awaited);
        finish(awaited, ExitStatus::Exited(7));
        assert_eq!(scheduler_runnable_count(), 1);
        assert_eq!(schedule_next_process(), Some(parent));
        assert_eq!(wait_child(awaited), Some((awaited, ExitStatus::Exited(7))));
    }

    #[test]
    fn wait_rejects_non_child_without_blocking() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let parent = register("parent", None, 0);
        let other_parent = register("other-parent", None, 0);
        let child = register("child", Some(other_parent), 0);

        set_running(parent);
        assert!(wait_child(child).is_none());

        assert_eq!(inspect(parent).unwrap().state, "running");
        assert_eq!(scheduler_blocked_count(), 0);
        assert_eq!(current_process(), Some(parent));
    }

    #[test]
    fn parent_exit_cancels_wait_and_reparents_child() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let parent = register("parent", None, 0);
        let child = register("child", Some(parent), 0);

        set_running(parent);
        assert!(wait_child(child).is_none());
        finish(parent, ExitStatus::Exited(2));
        finish(child, ExitStatus::Exited(4));

        assert_eq!(scheduler_blocked_count(), 0);
        assert_eq!(scheduler_runnable_count(), 0);
        assert_eq!(find(child).unwrap().parent, None);
    }

    #[test]
    fn orphaned_children_are_given_to_init() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let init = register("init", None, 0);
        let parent = register("parent", Some(init), 0);
        let child = register("child", Some(parent), 0);
        let grandchild = register("grandchild", Some(child), 0);
        assert_eq!(init, INIT_PID);

        // The children of a process that ends go to init.
        finish(parent, ExitStatus::Exited(0));
        assert_eq!(find(child).unwrap().parent, Some(INIT_PID));
        assert_eq!(find(grandchild).unwrap().parent, Some(child));

        // A child of the orphan that ends goes to init as well.
        finish(child, ExitStatus::Exited(4));
        assert_eq!(find(grandchild).unwrap().parent, Some(INIT_PID));

        // A process is reaped once.
        assert!(reap(child));
        assert!(find(child).is_none());
        assert!(!reap(child));

        // init has no guardian for its own children.
        finish(init, ExitStatus::Exited(0));
        assert_eq!(find(grandchild).unwrap().parent, None);
        finish(grandchild, ExitStatus::Exited(7));
        assert!(reap(init));
        assert!(reap(grandchild));
        assert!(reap(parent));
        assert!(find(init).is_none() && find(grandchild).is_none() && find(parent).is_none());
    }

    #[test]
    fn repeated_yields_keep_one_queue_entry() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let pid = register("yielding", None, 0);
        set_running(pid);

        for _ in 0..32 {
            assert!(transition(pid, ProcessState::Runnable));
            assert_eq!(scheduler_runnable_count(), 1);
            assert_eq!(schedule_next_process(), Some(pid));
        }
    }

    #[test]
    fn exit_selects_another_ready_process() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let first = register("first", None, 0);
        let second = register("second", None, 0);
        set_running(first);
        set_running(second);

        finish(second, ExitStatus::Faulted(crate::process::process::FaultInfo {
            vector: 6,
            error_code: 0,
            fault_address: 0,
            rip: 0x1234,
            rsp: 0x5678,
        }));

        assert_eq!(schedule_next_process(), Some(first));
        assert_eq!(find(second).unwrap().exit_code(), None);
    }

    #[test]
    fn selection_discards_stale_queue_entries() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let pid = register("stale", None, 0);
        assert!(transition(pid, ProcessState::Runnable));

        TABLE.lock().get_mut(pid).unwrap().state = ProcessState::Exited;

        assert_eq!(schedule_next_process(), None);
        assert_eq!(scheduler_runnable_count(), 0);
        assert_eq!(current_process(), None);
    }

    #[test]
    fn multiple_children_exit_in_different_orders() {
        let _guard = TEST_LOCK.lock().unwrap();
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
        
        // The parent did not wait, so no child exit may wake it.
        assert_eq!(scheduler_runnable_count(), 0);
        assert_eq!(scheduler_terminal_count(), 3);
    }

    #[test]
    fn current_process_exits_during_scheduling() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let p = register("exiting", None, 0);
        set_running(p);
        assert!(exit_in_scheduler().is_some());
        assert_eq!(scheduler_terminal_count(), 1);
    }

    #[test]
    fn timer_interrupt_during_state_transition() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let p = register("timer", None, 0);
        set_running(p);
        // Simulate a timer-driven yield.
        assert!(transition(p, ProcessState::Runnable));
        assert_eq!(scheduler_runnable_count(), 1);
        // Process can be scheduled again
        assert_eq!(schedule_next_process(), Some(p));
    }

    #[test]
    fn process_table_or_runnable_queue_reaches_capacity() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        // Fill the runnable queue to capacity
        for i in 0..16 {
            let p = register(&format!("proc{}", i), None, 0);
            set_running(p);
        }
        // The 17th process should not be enqueued
        assert!(super::register("overflow", None, 0).is_none());
        assert_eq!(count(), MAX_PROCESSES);
        assert_eq!(scheduler_runnable_count(), MAX_PROCESSES - 1);
    }

    #[test]
    fn no_runnable_user_process_remains() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        assert!(!has_runnable_processes());
        assert_eq!(schedule_next_process(), None);
    }

    #[test]
    fn scheduler_state_and_process_state_cannot_disagree() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let p = register("consistent", None, 0);
        set_running(p);
        assert_eq!(current_process(), Some(p));
        assert_eq!(scheduler_runnable_count(), 0);
        // Exit the process
        finish(p, ExitStatus::Exited(0));
        // Process is terminal, should not be in runnable queue
        assert_eq!(scheduler_runnable_count(), 0);
        assert_eq!(scheduler_terminal_count(), 1);
        assert_eq!(current_process(), None);
    }

    #[test]
    fn no_terminated_process_runs() {
        let _guard = TEST_LOCK.lock().unwrap();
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
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let parent = register("parent", None, 0);
        let child = register("child", Some(parent), 0);
        set_running(parent);
        assert!(wait_child(child).is_none());
        assert_eq!(scheduler_blocked_count(), 1);
        set_running(child);
        // Child exits
        finish(child, ExitStatus::Exited(17));
        assert_eq!(schedule_next_process(), Some(parent));
        // Second wait call: child is exited, should return
        let result = wait_child(child);
        assert_eq!(result, Some((child, ExitStatus::Exited(17))));
        assert!(wait_child(child).is_none());
    }

    #[test]
    fn resource_counts_return_to_baseline() {
        let _guard = TEST_LOCK.lock().unwrap();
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

    #[test]
    fn resource_snapshot_tracks_process_handles_and_child_status() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let parent = register("parent", None, 0);
        let child = register("child", Some(parent), 0);
        assert_eq!(add_open_handle(parent, 71), Ok(()));
        finish(child, ExitStatus::Exited(12));

        let snapshot = resource_snapshot();
        assert_eq!(snapshot.active_processes, 1);
        assert_eq!(snapshot.zombie_processes, 1);
        assert_eq!(snapshot.open_handles, 1);
        assert_eq!(snapshot.child_status_records, 1);
        assert_eq!(snapshot.user_frames, 0);
        assert_eq!(snapshot.kernel_stacks, 0);

        assert_eq!(remove_open_handle(parent, 71), Ok(()));
        assert_eq!(
            remove_open_handle(parent, 71),
            Err(ProcessResourceError::HandleNotOwned)
        );
        assert!(reap_once(child));
        let restored = resource_snapshot();
        assert_eq!(restored.open_handles, 0);
        assert_eq!(restored.zombie_processes, 0);
        assert_eq!(restored.child_status_records, 0);
        clear_scheduler();
    }

    #[test]
    fn duplicate_handle_registration_preserves_process_accounting() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_scheduler();
        let pid = register("duplicate-handle", None, 0);

        assert_eq!(add_open_handle(pid, 91), Ok(()));
        assert_eq!(
            add_open_handle(pid, 91),
            Err(ProcessResourceError::DuplicateHandle)
        );
        assert_eq!(resource_usage(pid).unwrap().0, 1);
        assert!(process_resource_table_is_consistent(pid));
        assert!(resource_accounting_is_consistent());
        assert_eq!(remove_open_handle(pid, 91), Ok(()));
        finish(pid, ExitStatus::Exited(0));
        assert!(reap_once(pid));
        clear_scheduler();
    }

    #[test]
    fn reap_collects_all_owned_handles_without_index_aliasing() {
        let mut resources = crate::process::process::ResourceTable::empty();
        assert!(resources.add_handle(10));
        assert!(resources.add_handle(20));
        assert!(resources.add_handle(30));

        let (handles, count) = collect_open_handles(&resources);

        assert_eq!(count, 3);
        assert_eq!(&handles[..count], &[10, 20, 30]);
    }

    #[test]
    fn failed_handle_cleanup_keeps_only_failed_handles_for_retry() {
        let mut resources = crate::process::process::ResourceTable::empty();
        assert!(resources.add_handle(10));
        assert!(resources.add_handle(20));
        let mut handles = [0; MAX_RESOURCES];
        handles[..2].copy_from_slice(&[10, 20]);
        let mut closed = [false; MAX_RESOURCES];
        closed[0] = true;

        assert_eq!(
            apply_closed_handle_results(&mut resources, &handles, &closed, 2),
            1
        );
        assert_eq!(resources.count, 1);
        assert!(!resources.contains_handle(10));
        assert!(resources.contains_handle(20));

        closed[1] = true;
        assert_eq!(
            apply_closed_handle_results(&mut resources, &handles, &closed, 2),
            0
        );
        assert_eq!(resources.count, 0);
    }
}
