//! User mode.
//!
//! The kernel owns one user window: one code page, one data page and four
//! stack pages. The window holds exactly one program at a time, and a
//! program that starts another one saves the window first, so that the
//! caller finds itself exactly where it was when the program it started
//! ended.
//!
//! The kernel keeps ownership of the window for its whole lifetime. A
//! program never owns memory the kernel cannot take back, and every pointer
//! it hands to the kernel is validated before the kernel uses it.
//!
//! # The userland
//!
//! The userland of this milestone is three programs:
//!
//! - `/init` is the first program of the machine. It starts the shell and
//!   ends with the code the shell ended with.
//! - `/bin/sh` is the shell. It reads the commands of the person at the
//!   console and runs them.
//! - `/bin/hello` is a program of the filesystem, and the shell starts it
//!   like any other program.

pub mod abi;
pub mod address;
pub mod argv;
pub mod exec;
pub mod image;
pub mod loader;
pub mod pointer;
pub mod program;
pub mod programs;
pub mod session;
pub mod syscall;

#[cfg(test)]
mod tests;

use crate::fs::FileSystem;
use crate::serial;
use crate::user::address::{REGIONS, USER_CODE_FLAGS, USER_DATA_FLAGS, USER_STACK_TOP, UserRegion};
use crate::user::session::Outcome;
use crate::vmm::mapper::{MapError, Mapper};
use crate::vmm::page_table::PAGE_SIZE;

/// The program the kernel starts when the machine boots.
pub const INIT_PROGRAM: &str = "/init";

/// The size of the stack the processor switches to when an event arrives from
/// user mode.
///
/// The stack lives in the kernel heap and belongs to the kernel: the user
/// program never touches it.
pub const USER_INTERRUPT_STACK_SIZE: usize = 64 * 1024;

/// Page-table flags the user code page is mapped with while the program is
/// loaded. The page has to be writable for the kernel to put the program
/// into it.
pub const USER_CODE_WRITE_FLAGS: u64 = crate::vmm::page_table::entry_flags::PRESENT
    | crate::vmm::page_table::entry_flags::WRITABLE
    | crate::vmm::page_table::entry_flags::USER_ACCESSIBLE;

/// Errors of the user-mode setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserError {
    /// The virtual-memory subsystem refused a mapping.
    Mapping(MapError),
    /// The kernel heap could not provide the stack for user-mode interrupts.
    OutOfMemory,
    /// The user program does not fit into the user code page.
    ProgramTooLarge,
    /// The first program of the machine is not in the filesystem.
    ProgramNotFound,
    /// The process table has no free slot for the first program.
    ProcessTableFull,
    /// The self test of the user-mode subsystem did not behave as documented.
    SelfTestFailed,
}

impl From<MapError> for UserError {
    fn from(err: MapError) -> Self {
        UserError::Mapping(err)
    }
}

/// Allocate the stack the processor uses for the events that arrive from user
/// mode.
///
/// The block stays allocated for as long as the kernel runs: the task state
/// segment points at it for the whole lifetime of the user program.
pub fn allocate_interrupt_stack() -> Result<u64, UserError> {
    let block =
        crate::heap::alloc(USER_INTERRUPT_STACK_SIZE, 16).map_err(|_| UserError::OutOfMemory)?;
    Ok(block.as_ptr() as u64 + USER_INTERRUPT_STACK_SIZE as u64)
}

/// Map the user address space.
///
/// The regions are mapped with the permissions of their role: the code page
/// is executable and readable, the data page and the stack are writable.
pub fn create_address_space(mapper: &mut Mapper) -> Result<(), UserError> {
    for region in REGIONS {
        let flags = match region {
            UserRegion::Code { .. } => USER_CODE_WRITE_FLAGS,
            _ => USER_DATA_FLAGS,
        };
        mapper.map_range(region.base(), region.pages(), flags)?;
    }
    Ok(())
}

/// Copy the user program and its message into the user address space.
///
/// The code page is read-only once the program is in it: the user program
/// cannot change the code the processor runs.
pub fn load_program(mapper: &mut Mapper) -> Result<(), UserError> {
    let image = program::image();
    if image.len() > address::USER_CODE_PAGES * PAGE_SIZE as usize {
        return Err(UserError::ProgramTooLarge);
    }

    // SAFETY: the user code and data pages are mapped and writable, and the
    // image fits into the code page.
    unsafe {
        core::ptr::copy_nonoverlapping(
            image.as_ptr(),
            address::USER_CODE_BASE as *mut u8,
            image.len(),
        );
        core::ptr::copy_nonoverlapping(
            program::MESSAGE.as_ptr(),
            address::USER_DATA_BASE as *mut u8,
            program::MESSAGE.len(),
        );
    }

    // The code page becomes read-only: the program may read it and run it,
    // but it cannot write to it.
    for index in 0..address::USER_CODE_PAGES {
        let page = address::USER_CODE_BASE + (index as u64) * crate::vmm::page_table::PAGE_SIZE;
        mapper.update_flags(page, USER_CODE_FLAGS)?;
    }

    Ok(())
}

/// Prepare the user address space without entering user mode.
pub fn prepare(mapper: &mut Mapper) -> Result<(), UserError> {
    create_address_space(mapper)?;
    load_program(mapper)?;
    report_mappings();
    Ok(())
}

/// Run the prepared user program.
pub fn run() -> Outcome {
    unsafe {
        serial::write_str("Elvaris kernel: user: starting the user program\r\n");
        serial::write_str("Elvaris kernel: user: entry=0x");
        serial::write_fmt(core::format_args!("{:x}", program::entry_address()));
        serial::write_str(" stack_top=0x");
        serial::write_fmt(core::format_args!("{:x}", USER_STACK_TOP));
        serial::write_newline();
    }

    let outcome = session::run(
        program::entry_address(),
        USER_STACK_TOP,
        address::USER_DATA_BASE,
        program::MESSAGE.len() as u64,
        0,
        0,
    );
    unsafe {
        serial::write_str("Elvaris kernel: user: the user program ended\r\n");
    }

    outcome
}

/// Prepare the user address space and run the user program.
pub fn start(mapper: &mut Mapper) -> Result<Outcome, UserError> {
    prepare(mapper)?;
    Ok(run())
}

/// Run the userland of the machine.
///
/// The kernel reads the first program out of the filesystem and runs it. The
/// program starts the shell, and the shell starts the programs the person
/// at the console asks for.
///
/// The filesystem is released before the program runs: the program uses the
/// filesystem itself, and the lock of the filesystem is not recursive.
pub fn start_userland() -> Result<Outcome, UserError> {
    let prepared = {
        let result = crate::storage::with_filesystem(|fs| exec::prepare(fs, INIT_PROGRAM, ""));
        match result {
            Ok(Ok(program)) => program,
            Ok(Err(error)) => {
                unsafe {
                    serial::write_str(
                        "Elvaris kernel: user: the first program could not be read: ",
                    );
                    { let description = exec::load_error_description(error); serial::write_str(&description); }
                    serial::write_newline();
                }
                return Err(UserError::ProgramNotFound);
            }
            Err(_) => return Err(UserError::ProgramNotFound),
        }
    };

    unsafe {
        serial::write_str("Elvaris kernel: user: starting the userland: program=");
        serial::write_str(INIT_PROGRAM);
        serial::write_newline();
    }

    let resource_baseline = userland_resource_baseline();
    report_userland_resource_baseline("before", resource_baseline);
    let Some(pid) = crate::process::register(INIT_PROGRAM, None, 0) else {
        return Err(UserError::ProcessTableFull);
    };
    crate::process::set_running(pid);

    let result = exec::run(&prepared);
    match result {
        Ok(result) => {
            crate::process::finish(pid, exit_status(result.outcome));
            crate::process::reap(pid);
            reap_leftover_processes();
            verify_userland_resource_baseline(resource_baseline);
            unsafe {
                serial::write_str("Elvaris kernel: user: the userland ended: outcome=");
                serial::write_fmt(core::format_args!("{:?}", result.outcome));
                serial::write_str(" syscalls=");
                serial::write_fmt(core::format_args!("{}", result.syscalls));
                serial::write_newline();
            }
            Ok(result.outcome)
        }
        Err(error) => {
            crate::process::finish(pid, crate::process::ExitStatus::Pending);
            crate::process::reap(pid);
            verify_userland_resource_baseline(resource_baseline);
            unsafe {
                serial::write_str("Elvaris kernel: user: the userland could not run: ");
                { let description = exec::load_error_description(error); serial::write_str(&description); }
                serial::write_newline();
            }
            Err(UserError::ProgramNotFound)
        }
    }
}

/// Reap every process that is still in the table when the userland ends.
///
/// When init ends, no process runs any more. Orphaned children of init are
/// given to init while the userland runs; a process that is still in the
/// table here has no parent that could wait for it. Reaping it releases its
/// pages, frames and handles, and restores the resource baseline.
fn reap_leftover_processes() {
    for pid in crate::process::pids() {
        if crate::process::reap(pid) {
            unsafe {
                serial::write_str("Elvaris kernel: process: reaped orphan pid=");
                serial::write_fmt(core::format_args!("{}", pid.0));
                serial::write_newline();
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UserlandResourceBaseline {
    process_count: usize,
    scheduler_total: usize,
    scheduler_runnable: usize,
    scheduler_blocked: usize,
    scheduler_terminal: usize,
    process_resources: (usize, usize),
    pmm_frames: u64,
    snapshot: crate::process::ResourceSnapshot,
    filesystem_handles: usize,
}

fn userland_resource_baseline() -> UserlandResourceBaseline {
    let filesystem_handles = crate::storage::with_filesystem(|fs| fs.open_handle_count())
        .expect("user: filesystem unavailable while capturing resource baseline");
    UserlandResourceBaseline {
        process_count: crate::process::count(),
        scheduler_total: crate::process::scheduler_total_count(),
        scheduler_runnable: crate::process::scheduler_runnable_count(),
        scheduler_blocked: crate::process::scheduler_blocked_count(),
        scheduler_terminal: crate::process::scheduler_terminal_count(),
        process_resources: crate::process::resource_totals(),
        pmm_frames: crate::pmm::with_allocator(|allocator| allocator.allocated_frames()),
        snapshot: crate::process::resource_snapshot(),
        filesystem_handles,
    }
}

fn report_userland_resource_baseline(label: &str, snapshot: UserlandResourceBaseline) {
    unsafe {
        serial::write_str("Elvaris kernel: resource: userland ");
        serial::write_str(label);
        serial::write_str("=");
        serial::write_fmt(core::format_args!("{:?}", snapshot));
        serial::write_newline();
    }
}

fn verify_userland_resource_baseline(expected: UserlandResourceBaseline) {
    crate::process::release_deferred_kernel_stacks();
    let actual = userland_resource_baseline();
    report_userland_resource_baseline("after", actual);
    // The process table's backing Vec may retain capacity after the last
    // process is removed. The resulting global heap usage is not process-owned
    // and is explicitly excluded from ResourceSnapshot ownership accounting.
    // Keep every process/resource field strict, but normalize those two global
    // allocator fields before comparing the snapshots.
    let mut comparable_actual = actual;
    comparable_actual.snapshot.heap_capacity_bytes = expected.snapshot.heap_capacity_bytes;
    comparable_actual.snapshot.heap_used_bytes = expected.snapshot.heap_used_bytes;
    if comparable_actual != expected {
        unsafe {
            serial::write_str("Elvaris kernel: resource: userland baseline mismatch expected=");
            serial::write_fmt(core::format_args!("{:?}", expected));
            serial::write_str(" actual=");
            serial::write_fmt(core::format_args!("{:?}", actual));
            serial::write_newline();
        }
        panic!(
            "user: process resource baseline changed: expected={:?} actual={:?}",
            expected, actual
        );
    }
    unsafe {
        serial::write_str("Elvaris kernel: process: resource baseline restored\r\n");
    }
}

/// The exit status of a program that ended.
fn exit_status(outcome: Outcome) -> crate::process::ExitStatus {
    match outcome {
        Outcome::Exited(code) => crate::process::ExitStatus::Exited(code),
        Outcome::Faulted(vector) => {
            crate::process::ExitStatus::Faulted(crate::process::process::FaultInfo {
                vector,
                error_code: 0,
                fault_address: 0,
                rip: 0,
                rsp: 0,
            })
        }
        Outcome::Rejected(reason) => {
            crate::process::ExitStatus::Rejected(crate::process::process::RejectInfo { reason })
        }
        Outcome::Running => crate::process::ExitStatus::Pending,
    }
}

/// Report the layout of the user address space.
pub fn report() {
    unsafe {
        serial::write_str("Elvaris kernel: user: address space: start=0x");
        serial::write_fmt(core::format_args!(
            "{:x}",
            address::USER_ADDRESS_SPACE_START
        ));
        serial::write_str(" end=0x");
        serial::write_fmt(core::format_args!("{:x}", address::USER_ADDRESS_SPACE_END));
        serial::write_newline();
        for region in REGIONS {
            serial::write_str("Elvaris kernel: user: region: base=0x");
            serial::write_fmt(core::format_args!("{:x}", region.base()));
            serial::write_str(" pages=");
            serial::write_fmt(core::format_args!("{}", region.pages()));
            serial::write_newline();
        }
    }
}

/// Report the page-table entries of the first page of every region.
///
/// The report shows the raw entry of every level of the page-table walk, so
/// a permission that the processor refuses can be traced to the level that
/// carries it.
pub fn report_mappings() {
    for region in REGIONS {
        let base = region.base();
        let entries = crate::vmm::translate::walk_current(base);
        unsafe {
            serial::write_str("Elvaris kernel: user: mapping: base=0x");
            serial::write_fmt(core::format_args!("{:x}", base));
            for entry in entries {
                serial::write_str(" entry=0x");
                serial::write_fmt(core::format_args!("{:x}", entry));
            }
            serial::write_newline();
        }
    }
}

/// Run the self test of the user-mode subsystem.
///
/// The test runs the two probes of the user image. The first one reads from
/// an address that is not mapped, and the kernel has to take it down with a
/// page fault without the machine going down with it. The second one raises a
/// system call the kernel does not know, and the kernel has to refuse it and
/// take the program down as well.
///
/// The test fails when a probe ends in a way the kernel did not expect: a
/// program that keeps running after it caused a fault, or one that the
/// kernel accepted a refused system call for.
pub fn self_test() -> Result<(), UserError> {
    // The fault probe: the program reads from the first address above the
    // user address space. The address is not mapped, so the processor raises
    // a page fault.
    let outcome = session::run(
        program::fault_probe_address(),
        USER_STACK_TOP,
        address::USER_DATA_BASE,
        program::MESSAGE.len() as u64,
        0,
        0,
    );
    match outcome {
        Outcome::Faulted(vector) if vector == crate::cpu::vectors::vector::PAGE_FAULT => unsafe {
            serial::write_str("Elvaris kernel: user: self_test: fault probe ok\r\n");
        },
        _ => {
            unsafe {
                serial::write_str("Elvaris kernel: user: self_test: fault probe failed\r\n");
                report_outcome(outcome);
            }
            return Err(UserError::SelfTestFailed);
        }
    }

    // The unknown-system-call probe: the program raises a system call the
    // kernel does not know. The kernel refuses it.
    let outcome = session::run(
        program::unknown_syscall_probe_address(),
        USER_STACK_TOP,
        address::USER_DATA_BASE,
        program::MESSAGE.len() as u64,
        0,
        0,
    );
    match outcome {
        Outcome::Rejected(number) if number == program::unknown_syscall_number() => unsafe {
            serial::write_str("Elvaris kernel: user: self_test: unknown syscall probe ok\r\n");
        },
        _ => {
            unsafe {
                serial::write_str(
                    "Elvaris kernel: user: self_test: unknown syscall probe failed\r\n",
                );
                report_outcome(outcome);
            }
            return Err(UserError::SelfTestFailed);
        }
    }

    unsafe {
        serial::write_str("Elvaris kernel: user: self_test ok\r\n");
    }
    Ok(())
}

/// Report the way a user program ended.
pub fn report_outcome(outcome: Outcome) {
    unsafe {
        serial::write_str("Elvaris kernel: user: outcome=");
        match outcome {
            Outcome::Exited(code) => {
                serial::write_str("exited code=");
                serial::write_fmt(core::format_args!("{}", code));
                serial::write_newline();
            }
            Outcome::Faulted(vector) => {
                serial::write_str("faulted vector=");
                serial::write_fmt(core::format_args!("{}", vector));
                serial::write_newline();
            }
            Outcome::Rejected(detail) => {
                serial::write_str("rejected detail=");
                serial::write_fmt(core::format_args!("{}", detail));
                serial::write_newline();
            }
            Outcome::Running => {
                serial::write_str("running\r\n");
            }
        }
    }
}
