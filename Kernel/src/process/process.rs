use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use crate::cpu::vectors::InterruptFrame;
use crate::security::{Credentials, ROOT_UID, ROOT_GID, USER_UID, USER_GID};
use spin::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ProcessId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessState {
    Created,
    Runnable,
    Running,
    Waiting,
    Exited,
    Faulted,
    Reaped,
}

impl ProcessState {
    pub fn name(self) -> &'static str {
        match self {
            ProcessState::Created => "created",
            ProcessState::Runnable => "runnable",
            ProcessState::Running => "running",
            ProcessState::Waiting => "waiting",
            ProcessState::Exited => "exited",
            ProcessState::Faulted => "faulted",
            ProcessState::Reaped => "reaped",
        }
    }

    /// Returns true if this state is a terminal state from which no
    /// transition is allowed.
    pub fn is_terminal(self) -> bool {
        matches!(self, ProcessState::Exited | ProcessState::Faulted | ProcessState::Reaped)
    }

    /// Returns true if the process is in a state that should never be
    /// scheduled.
    pub fn is_unscheduled(self) -> bool {
        matches!(self, ProcessState::Exited | ProcessState::Faulted | ProcessState::Reaped | ProcessState::Waiting)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FaultInfo {
    pub vector: u8,
    pub error_code: u64,
    pub fault_address: u64,
    pub rip: u64,
    pub rsp: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RejectInfo {
    pub reason: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitStatus {
    Pending,
    Exited(u64),
    /// The program was stopped by the `kill` system call.
    Killed,
    Faulted(FaultInfo),
    Rejected(RejectInfo),
}

impl ExitStatus {
    pub fn name(self) -> &'static str {
        match self {
            ExitStatus::Pending => "pending",
            ExitStatus::Exited(_) => "exited",
            ExitStatus::Killed => "killed",
            ExitStatus::Faulted(_) => "faulted",
            ExitStatus::Rejected(_) => "rejected",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserThreadState {
    Runnable,
    Running,
    Terminated,
}

#[derive(Debug, Clone, Copy)]
pub struct UserThread {
    pub id: u64,
    pub state: UserThreadState,
    pub stack_pointer: u64,
}

#[derive(Debug, Clone)]
pub struct SecurityIdentity {
    pub uid: u64,
    pub gid: u64,
    pub credentials: Credentials,
}

pub const MAX_RESOURCES: usize = 8;

/// The first file descriptor that is not one of the three standard ones.
pub const FIRST_FD: usize = 3;

/// The number of file descriptors a process may hold, the standard ones
/// included.
pub const MAX_FDS: usize = FIRST_FD + MAX_RESOURCES;


/// What a file descriptor stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FdSlot {
    /// The descriptor is closed.
    Closed,
    /// The standard input, output or error of the machine.
    Console,
    /// A handle of the filesystem.
    File(u32),
}

/// The file descriptors of a process.
///
/// Descriptors 0, 1 and 2 are the console. A program can replace them with
/// a file with `dup2`, which is how the shell redirects the output of a
/// program. Every descriptor that stands for a file holds a handle of the
/// filesystem; two descriptors that `dup` created hold two handles that
/// share one description, so they share the position in the file.
#[derive(Debug, Clone)]
pub struct FdTable {
    slots: [FdSlot; MAX_FDS],
    /// The file handles the descriptors hold, without repetition.
    pub resources: ResourceTable,
}

impl FdTable {
    /// A table with the three standard descriptors on the console.
    pub const fn console() -> Self {
        let mut slots = [FdSlot::Closed; MAX_FDS];
        slots[0] = FdSlot::Console;
        slots[1] = FdSlot::Console;
        slots[2] = FdSlot::Console;
        Self {
            slots,
            resources: ResourceTable::empty(),
        }
    }

    /// What the descriptor stands for. A closed or invalid descriptor is
    /// `None`.
    pub fn get(&self, fd: u64) -> Option<FdSlot> {
        let index = usize::try_from(fd).ok()?;
        match self.slots.get(index) {
            Some(FdSlot::Closed) | None => None,
            Some(slot) => Some(*slot),
        }
    }

    /// The handle of a descriptor that stands for a file.
    pub fn handle(&self, fd: u64) -> Option<u32> {
        match self.get(fd) {
            Some(FdSlot::File(handle)) => Some(handle),
            _ => None,
        }
    }

    /// The number of file descriptors that stand for a file.
    pub fn file_count(&self) -> usize {
        self.resources.count
    }

    /// Give a handle a free descriptor. The descriptor is the lowest one
    /// that is not in use, the standard ones included.
    pub fn install(&mut self, handle: u32) -> Result<usize, ResourceTableInsertError> {
        self.resources.try_add_handle(handle)?;
        for fd in FIRST_FD..MAX_FDS {
            if self.slots[fd] == FdSlot::Closed {
                self.slots[fd] = FdSlot::File(handle);
                return Ok(fd);
            }
        }
        // The resources and the slots have the same size, so this is
        // unreachable; the rollback keeps the table consistent anyway.
        self.resources.remove_handle(handle);
        Err(ResourceTableInsertError::Capacity)
    }

    /// Put a slot into a descriptor. The old slot is returned so the caller
    /// can close the handle it held.
    pub fn set(&mut self, fd: usize, slot: FdSlot) -> Option<FdSlot> {
        let old = self.slots.get(fd).copied()?;
        self.slots[fd] = slot;
        Some(old)
    }

    /// Remove from the resources the handles that no descriptor holds any
    /// more. The handles are written into `released`; the caller closes them
    /// in the filesystem.
    pub fn prune(&mut self, released: &mut [u32; MAX_RESOURCES]) -> usize {
        let mut count = 0;
        for index in 0..MAX_RESOURCES {
            if !self.resources.used[index] {
                continue;
            }
            let handle = self.resources.handles[index];
            if !self.slots.iter().any(|slot| *slot == FdSlot::File(handle)) {
                self.resources.used[index] = false;
                self.resources.handles[index] = 0;
                self.resources.count -= 1;
                released[count] = handle;
                count += 1;
            }
        }
        debug_assert!(self.is_consistent());
        count
    }

    /// The slot of a descriptor.
    pub fn slot(&self, fd: usize) -> Option<FdSlot> {
        self.slots.get(fd).copied()
    }

    /// Forget every descriptor. The handles are not closed: the caller
    /// closes them first.
    pub fn clear(&mut self) {
        self.slots = [FdSlot::Closed; MAX_FDS];
        self.resources.clear();
    }

    pub fn is_consistent(&self) -> bool {
        if !self.resources.is_consistent() {
            return false;
        }
        // Every handle that a descriptor holds is registered, and every
        // registered handle is held by at least one descriptor. A program
        // may replace the standard descriptors with files (`dup2`), so a
        // descriptor below [`FIRST_FD`] may hold a handle as well.
        for (fd, slot) in self.slots.iter().enumerate() {
            if let FdSlot::File(handle) = slot {
                if !self.resources.contains_handle(*handle) {
                    return false;
                }
            }
        }
        for index in 0..MAX_RESOURCES {
            if self.resources.used[index]
                && !self
                    .slots
                    .iter()
                    .any(|slot| *slot == FdSlot::File(self.resources.handles[index]))
            {
                return false;
            }
        }
        true
    }
}

/// The maximum number of frames a process owns, tracked for cleanup.
/// The number of frames one address space may own: the user window is
/// 32 pages, and the page tables of the window need a few more.
pub const MAX_OWNED_FRAMES: usize = 64;

#[derive(Debug, Clone)]
pub struct ResourceTable {
    pub count: usize,
    pub handles: [u32; MAX_RESOURCES],
    pub used: [bool; MAX_RESOURCES],
}

impl ResourceTable {
    pub const fn empty() -> Self {
        Self {
            count: 0,
            handles: [0; MAX_RESOURCES],
            used: [false; MAX_RESOURCES],
        }
    }

    pub fn try_add_handle(&mut self, handle: u32) -> Result<(), ResourceTableInsertError> {
        if self
            .used
            .iter()
            .zip(self.handles.iter())
            .any(|(used, current)| *used && *current == handle)
        {
            return Err(ResourceTableInsertError::Duplicate);
        }
        for i in 0..MAX_RESOURCES {
            if !self.used[i] {
                self.handles[i] = handle;
                self.used[i] = true;
                self.count += 1;
                debug_assert!(self.is_consistent());
                return Ok(());
            }
        }
        Err(ResourceTableInsertError::Capacity)
    }

    pub fn add_handle(&mut self, handle: u32) -> bool {
        self.try_add_handle(handle).is_ok()
    }

    pub fn remove_handle(&mut self, handle: u32) -> bool {
        let Some(index) = self
            .used
            .iter()
            .zip(self.handles.iter())
            .position(|(used, current)| *used && *current == handle)
        else {
            return false;
        };
        self.used[index] = false;
        self.handles[index] = 0;
        self.count -= 1;
        debug_assert!(self.is_consistent());
        true
    }

    pub fn contains_handle(&self, handle: u32) -> bool {
        self.used
            .iter()
            .zip(self.handles.iter())
            .any(|(used, current)| *used && *current == handle)
    }

    pub fn clear(&mut self) {
        self.count = 0;
        self.used = [false; MAX_RESOURCES];
        self.handles = [0; MAX_RESOURCES];
    }

    pub fn is_consistent(&self) -> bool {
        let used_count = self.used.iter().filter(|used| **used).count();
        if used_count != self.count || self.count > MAX_RESOURCES {
            return false;
        }
        for left in 0..MAX_RESOURCES {
            if !self.used[left] {
                if self.handles[left] != 0 {
                    return false;
                }
                continue;
            }
            for right in (left + 1)..MAX_RESOURCES {
                if self.used[right] && self.handles[left] == self.handles[right] {
                    return false;
                }
            }
        }
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceTableInsertError {
    Duplicate,
    Capacity,
}

#[derive(Debug, Clone, Copy)]
pub struct AddressSpace {
    pub pml4_phys: u64,
    pub owned_count: usize,
    pub user_pages: u64,
    /// Track owned physical frames (for cleanup)
    pub owned_frames: [u64; MAX_OWNED_FRAMES],
    pub owned_frames_count: usize,
}

impl AddressSpace {
    pub const fn new(pml4_phys: u64) -> Self {
        Self {
            pml4_phys,
            owned_count: 0,
            user_pages: 0,
            owned_frames: [0; MAX_OWNED_FRAMES],
            owned_frames_count: 0,
        }
    }

    pub fn track_frame(&mut self, frame: u64) -> bool {
        if self.owned_frames_count == MAX_OWNED_FRAMES {
            return false;
        }
        self.owned_frames[self.owned_frames_count] = frame;
        self.owned_frames_count += 1;
        self.owned_count += 1;
        true
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ProgramDescriptor {
    pub entry: u64,
}

/// Size of the kernel stack of a user process.
///
/// The kernel runs the system calls and interrupts of a user process on
/// this stack. Deep call chains (the address-space setup, the program
/// loader, formatting) need more than the sixteen kilobytes the first
/// design reserved; the heap has room for 64 KiB per process.
pub const KERNEL_STACK_SIZE: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct ExecutionContext {
    frame: Box<InterruptFrame>,
    kernel_stack: Box<[u128]>,
    pub address_space_root: u64,
    pub user_stack: u64,
}

impl ExecutionContext {
    pub fn new(frame: InterruptFrame, address_space_root: u64, user_stack: u64) -> Self {
        debug_assert_eq!(address_space_root & 0xFFF, 0);
        let stack_words = KERNEL_STACK_SIZE / core::mem::size_of::<u128>();
        Self {
            frame: Box::new(frame),
            kernel_stack: alloc::vec![0; stack_words].into_boxed_slice(),
            address_space_root,
            user_stack,
        }
    }

    pub fn save_frame(&mut self, frame: &InterruptFrame) {
        *self.frame = *frame;
        self.user_stack = frame.rsp;
    }

    pub fn frame_ptr(&mut self) -> *mut InterruptFrame {
        &mut *self.frame
    }

    pub fn set_return_value(&mut self, value: u64) {
        self.frame.rax = value;
    }

    pub fn take_kernel_stack(&mut self) -> Box<[u128]> {
        core::mem::replace(&mut self.kernel_stack, Box::new([]))
    }

    pub fn kernel_stack_top(&self) -> u64 {
        self.kernel_stack.as_ptr() as u64 + KERNEL_STACK_SIZE as u64
    }

    pub fn kernel_stack_bytes(&self) -> usize {
        self.kernel_stack.len() * core::mem::size_of::<u128>()
    }
}


#[derive(Debug, Clone)]
pub struct Process {
    pub id: ProcessId,
    pub name: String,
    pub parent: Option<ProcessId>,
    /// The child this process is blocked waiting for, if any.
    pub wait_target: Option<ProcessId>,
    /// The matching child result is kept until the parent consumes it.
    pub wake_result: Option<(ProcessId, ExitStatus)>,
    /// The user address of the record of `wait_status`, when the process
    /// blocked in that call. The kernel writes the record there when the
    /// process is resumed, so the record is written exactly once, for the
    /// child that was reaped.
    pub wait_status_buffer: Option<u64>,
    pub security: SecurityIdentity,
    pub state: ProcessState,
    pub status: ExitStatus,
    pub address_space: AddressSpace,
    pub execution_context: Option<Arc<Mutex<ExecutionContext>>>,
    pub thread: UserThread,
    pub program: ProgramDescriptor,
    /// The open file descriptors of the process.
    pub fds: FdTable,
    pub interrupt_stack: u64,
    pub frames_owned: u64,
    pub syscalls: u64,
    pub started_at_tick: u64,
    pub cpu_ticks: u64,
}

impl Process {
    pub(crate) fn finish(&mut self, status: ExitStatus) {
        self.status = status;
        self.state = match status {
            ExitStatus::Exited(_) => ProcessState::Exited,
            ExitStatus::Killed => ProcessState::Exited,
            ExitStatus::Faulted(_) => ProcessState::Faulted,
            ExitStatus::Rejected(_) => ProcessState::Faulted,
            ExitStatus::Pending => ProcessState::Exited,
        };
    }

    pub const fn exit_code(&self) -> Option<u64> {
        match self.status {
            ExitStatus::Exited(code) => Some(code),
            _ => None,
        }
    }

    pub const fn kernel_identity() -> SecurityIdentity {
        SecurityIdentity {
            uid: ROOT_UID,
            gid: ROOT_GID,
            credentials: Credentials::root(),
        }
    }

    pub const fn user_identity() -> SecurityIdentity {
        SecurityIdentity {
            uid: USER_UID,
            gid: USER_GID,
            credentials: Credentials::user(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AddressSpace, ExecutionContext, ResourceTable, ResourceTableInsertError,
        MAX_OWNED_FRAMES, MAX_RESOURCES,
    };
    use crate::cpu::vectors::InterruptFrame;

    #[test]
    fn address_space_rejects_frames_beyond_its_tracking_capacity() {
        let mut address_space = AddressSpace::new(0x1000);

        for index in 0..MAX_OWNED_FRAMES {
            assert!(address_space.track_frame((index as u64 + 1) * 0x1000));
        }

        assert!(!address_space.track_frame(0xFFFF));
        assert_eq!(address_space.owned_frames_count, MAX_OWNED_FRAMES);
        assert_eq!(address_space.owned_count, MAX_OWNED_FRAMES);
    }

    #[test]
    fn execution_context_keeps_its_saved_frame_stable_and_complete() {
        let initial_frame = InterruptFrame {
            r15: 15,
            r14: 14,
            r13: 13,
            r12: 12,
            r11: 11,
            r10: 10,
            r9: 9,
            r8: 8,
            rdi: 7,
            rsi: 6,
            rbp: 5,
            rbx: 4,
            rdx: 3,
            rcx: 2,
            rax: 1,
            vector: 128,
            error_code: 0,
            rip: 0x1234,
            cs: 0x23,
            rflags: 0x202,
            rsp: 0x5678,
            ss: 0x1B,
        };
        let mut context = ExecutionContext::new(initial_frame, 0x9000, 0x5678);
        let frame_address = context.frame_ptr() as usize;

        let resumed_frame = InterruptFrame {
            rip: 0x4321,
            rsp: 0x8765,
            rax: 0xABCD,
            ..initial_frame
        };
        context.save_frame(&resumed_frame);

        assert_eq!(context.frame_ptr() as usize, frame_address);
        assert_eq!(unsafe { *context.frame_ptr() }.rip, resumed_frame.rip);
        assert_eq!(unsafe { *context.frame_ptr() }.rsp, resumed_frame.rsp);
        assert_eq!(unsafe { *context.frame_ptr() }.rax, resumed_frame.rax);
        assert_eq!(context.address_space_root, 0x9000);
        assert_eq!(context.user_stack, resumed_frame.rsp);
        assert_ne!(context.kernel_stack_top(), 0);
    }

    #[test]
    fn resource_table_enforces_handle_limit_and_exactly_once_release() {
        let mut resources = ResourceTable::empty();
        for handle in 0..MAX_RESOURCES as u32 {
            assert!(resources.add_handle(handle));
        }
        assert_eq!(resources.count, MAX_RESOURCES);
        assert!(resources.is_consistent());
        assert_eq!(
            resources.try_add_handle(MAX_RESOURCES as u32),
            Err(ResourceTableInsertError::Capacity)
        );
        assert_eq!(resources.try_add_handle(0), Err(ResourceTableInsertError::Duplicate));
        assert!(!resources.add_handle(MAX_RESOURCES as u32));
        assert!(!resources.add_handle(0));
        assert!(resources.remove_handle(0));
        assert!(resources.is_consistent());
        assert!(!resources.remove_handle(0));
        assert!(resources.add_handle(MAX_RESOURCES as u32));
        assert_eq!(resources.count, MAX_RESOURCES);
        resources.clear();
        assert_eq!(resources.count, 0);
        assert!(resources.is_consistent());
    }
}
