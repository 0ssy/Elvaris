//! Running a program that the filesystem holds.
//!
//! A program that starts another one runs it in a private address space.
//! The parent is suspended in the kernel while the child runs, so it remains
//! resident and needs no copy of its user window. A nested program therefore
//! works in four steps:
//!
//! 1. A private address space and interrupt stack are allocated.
//! 2. The child program is loaded into its address space and started.
//! 3. The child program runs until it ends.
//! 4. The child address space is released, and the caller resumes.
//!
//! Helper accessors/entry points are retained for host tests and staged exec
//! flows; unused items in the kernel binary are intentional.
#![allow(dead_code)]
//!
//! # The stack of the events
//!
//! The processor switches to the stack of the task state segment whenever an
//! event arrives from user mode. That stack belongs to the program that is
//! running: a program that starts another one cannot use the same stack,
//! because the events of the child program would overwrite the frames of the
//! caller. The kernel therefore gives every nested program a stack of its
//! own and puts the stack of the caller back when the child program ends.
//!
//! # Limitations
//!
//! - `run` is the synchronous-exec path: its caller waits for the child.
//!   Independently scheduled children use `prepare_process` and the process
//!   interrupt contexts.
//! - The nesting depth is limited by the memory the kernel heap has.

use alloc::vec::Vec;

use crate::cpu::tss;
use crate::cpu::gdt::{USER_CODE_SELECTOR, USER_DATA_SELECTOR};
use crate::cpu::vectors::InterruptFrame;
use crate::fs::FileSystem;
use crate::process::{self, process::ProcessId};
use crate::user::argv::Arguments;
use crate::user::loader::{self, LoadedProgram, LoadError};
use crate::user::session::{self, Outcome, USER_RFLAGS, USER_RPL};

/// The size of the stack the events of a nested program are handled on.
///
/// The stack belongs to the kernel: the user program never touches it.
pub const NESTED_INTERRUPT_STACK_SIZE: usize = 64 * 1024;

/// The result of running a program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecResult {
    /// How the program ended.
    pub outcome: Outcome,
    /// The number of system calls the program made.
    pub syscalls: u64,
}

/// The exit code the kernel reports for a program that did not end normally.
///
/// A program that caused an exception or that the kernel refused is reported
/// with this code, so that the caller can tell it apart from a program that
/// ended with the code it asked for.
pub const ABNORMAL_EXIT_CODE: u64 = 255;

/// The exit code of a program, or [`ABNORMAL_EXIT_CODE`] when the program did
/// not end normally.
pub fn exit_code(outcome: Outcome) -> u64 {
    match outcome {
        Outcome::Exited(code) => code & 0xFF,
        _ => ABNORMAL_EXIT_CODE,
    }
}

/// A short description of the reason a program could not be loaded.
pub fn load_error_description(error: LoadError) -> alloc::string::String {
    use alloc::format;
    match error {
        LoadError::NotFound => "there is no such program",
        LoadError::NotAFile => "the path does not name a file",
        LoadError::PermissionDenied => "the program may not be run",
        LoadError::IoError => "the medium failed",
        LoadError::InvalidImage(image) => return format!("the image is not a program image: {image:?}"),
        LoadError::ProgramTooLarge => "the program does not fit into the user window",
        LoadError::ArgumentsTooLarge => "the arguments do not fit into the argument pages",
        LoadError::OutOfMemory => "the kernel heap is full",
        LoadError::CleanupFailed => "resource cleanup failed",
        LoadError::Mapping(error) => return format!("the virtual memory subsystem refused the mapping: {error:?}"),
        LoadError::InvalidPath => "the path is not valid",
    }
    .into()
}

/// A program that is ready to be run.
///
/// The preparation and the run are two separate steps, because the kernel
/// must not hold the filesystem while a program runs: the program itself
/// uses the filesystem, and the lock of the filesystem is not recursive.
pub struct Prepared {
    /// The image of the program.
    image: Vec<u8>,
    /// The arguments of the program.
    arguments: Arguments,
}

impl Prepared {
    /// The image of the program.
    pub fn image(&self) -> &[u8] {
        &self.image
    }

    /// The arguments of the program.
    pub fn arguments(&self) -> &Arguments {
        &self.arguments
    }
}

/// Read a program out of the filesystem and prepare it.
///
/// The function resolves the path of the program and reads its image. The
/// caller must not hold the filesystem while it runs the program.
pub fn prepare(
    fs: &mut dyn FileSystem,
    path: &str,
    arguments: &str,
) -> Result<Prepared, LoadError> {
    let (resolved, image) = loader::read_program(fs, path)?;
    Ok(Prepared {
        image,
        arguments: Arguments::new(&resolved, arguments),
    })
}

/// Run a prepared program in a private address space and return when it ends.
///
/// The caller remains suspended in the kernel. Its address space is restored
/// before this function returns.
pub fn run(program: &Prepared) -> Result<ExecResult, LoadError> {
    let physical_offset = crate::vmm::physical_memory_offset();
    if physical_offset == 0 {
        return Err(LoadError::Mapping(
            crate::vmm::mapper::MapError::NoPhysicalMemoryMapping,
        ));
    }

    let mut address_space = crate::process::process::AddressSpace::create(physical_offset)
        .map_err(LoadError::Mapping)?;
    // The events of the program need a stack of their own.
    let stack = match crate::heap::alloc(NESTED_INTERRUPT_STACK_SIZE, 16) {
        Ok(stack) => stack,
        Err(_) => {
            cleanup_exec_resources(&mut address_space, physical_offset, None)?;
            return Err(LoadError::OutOfMemory);
        }
    };
    let stack_top = stack.as_ptr() as u64 + NESTED_INTERRUPT_STACK_SIZE as u64;
    let previous_root = unsafe { crate::vmm::page_table::current_pml4() };
    let previous_stack = tss::kernel_stack_top();

    // SAFETY: the process root inherits the kernel mappings and physical
    // direct map, and its user window is mapped privately by AddressSpace.
    unsafe { crate::vmm::page_table::load_pml4(address_space.pml4_phys) };
    let loaded = match loader::install(&program.image, &program.arguments) {
        Ok(loaded) => loaded,
        Err(error) => {
            unsafe { crate::vmm::page_table::load_pml4(previous_root) };
            cleanup_exec_resources(&mut address_space, physical_offset, Some(stack))?;
            return Err(error);
        }
    };

    if let Some(pid) = process::current_process() {
        if process::find(pid).is_some_and(|process| process.execution_context.is_none()) {
            let frame = user_frame(loaded);
            if !process::install_execution_context(pid, frame, address_space.pml4_phys) {
                unsafe { crate::vmm::page_table::load_pml4(previous_root) };
                cleanup_exec_resources(&mut address_space, physical_offset, Some(stack))?;
                return Err(LoadError::OutOfMemory);
            }
        }
    }

    tss::set_privilege_stack(stack_top);

    let outcome = session::run(
        loaded.entry,
        loaded.stack_pointer,
        loaded.argc,
        loaded.argv,
        loaded.block,
        loaded.block_length,
    );
    let syscalls = session::last_syscalls();

    tss::set_privilege_stack(previous_stack);
    unsafe { crate::vmm::page_table::load_pml4(previous_root) };
    cleanup_exec_resources(&mut address_space, physical_offset, Some(stack))?;
    Ok(ExecResult { outcome, syscalls })
}

fn cleanup_exec_resources(
    address_space: &mut crate::process::process::AddressSpace,
    physical_offset: u64,
    stack: Option<core::ptr::NonNull<u8>>,
) -> Result<(), LoadError> {
    let stack_cleanup_failed = stack.is_some_and(|stack| {
        match crate::heap::dealloc(stack, NESTED_INTERRUPT_STACK_SIZE) {
            Ok(()) => false,
            Err(error) => {
                unsafe {
                    crate::serial::write_str("Elvaris kernel: resource: exec stack release failed: ");
                    crate::serial::write_fmt(core::format_args!("{:?}", error));
                    crate::serial::write_newline();
                }
                true
            }
        }
    });
    let frame_cleanup_failed = address_space.cleanup(physical_offset) > 0;
    if stack_cleanup_failed || frame_cleanup_failed {
        Err(LoadError::CleanupFailed)
    } else {
        Ok(())
    }
}

/// Prepare a process-owned address space, kernel stack, and first user frame.
pub fn prepare_process(pid: ProcessId, program: &Prepared) -> Result<(), LoadError> {
    let physical_offset = crate::vmm::physical_memory_offset();
    if physical_offset == 0 {
        return Err(LoadError::Mapping(
            crate::vmm::mapper::MapError::NoPhysicalMemoryMapping,
        ));
    }

    let mut address_space = crate::process::process::AddressSpace::create(physical_offset)
        .map_err(LoadError::Mapping)?;
    let previous_root = unsafe { crate::vmm::page_table::current_pml4() };
    unsafe { crate::vmm::page_table::load_pml4(address_space.pml4_phys) };
    let loaded = loader::install(&program.image, &program.arguments);
    unsafe { crate::vmm::page_table::load_pml4(previous_root) };
    let loaded = match loaded {
        Ok(loaded) => loaded,
        Err(error) => {
            cleanup_exec_resources(&mut address_space, physical_offset, None)?;
            return Err(error);
        }
    };

    if let Err(mut address_space) = process::install_address_space(pid, address_space) {
        cleanup_exec_resources(&mut address_space, physical_offset, None)?;
        return Err(LoadError::OutOfMemory);
    }
    let Some(process) = process::find(pid) else {
        return Err(LoadError::OutOfMemory);
    };
    if !process::install_execution_context(pid, user_frame(loaded), process.address_space.pml4_phys)
    {
        process::finish(pid, process::ExitStatus::Pending);
        if !process::reap(pid) {
            return Err(LoadError::CleanupFailed);
        }
        return Err(LoadError::OutOfMemory);
    }
    Ok(())
}

fn user_frame(loaded: LoadedProgram) -> InterruptFrame {
    InterruptFrame {
        r15: 0,
        r14: 0,
        r13: 0,
        r12: 0,
        r11: 0,
        r10: 0,
        r9: 0,
        r8: 0,
        rdi: loaded.argc,
        rsi: loaded.argv,
        rbp: 0,
        rbx: 0,
        rdx: loaded.block,
        rcx: loaded.block_length,
        rax: 0,
        vector: 0,
        error_code: 0,
        rip: loaded.entry,
        cs: (USER_CODE_SELECTOR | USER_RPL) as u64,
        rflags: USER_RFLAGS,
        rsp: loaded.stack_pointer,
        ss: (USER_DATA_SELECTOR | USER_RPL) as u64,
    }
}

/// Read a program out of the filesystem and run it.
///
/// The function is the convenience the kernel uses for the first program of
/// the system. The caller must not hold the filesystem while it runs.
pub fn run_program(
    fs: &mut dyn FileSystem,
    path: &str,
    arguments: &str,
) -> Result<ExecResult, LoadError> {
    let program = prepare(fs, path, arguments)?;
    run(&program)
}

/// Run a program out of the filesystem and return its exit code.
///
/// The function is the convenience the system call handler uses: it hides
/// the outcome of the program behind the number the caller expects.
pub fn run_program_for_exit_code(
    fs: &mut dyn FileSystem,
    path: &str,
    arguments: &str,
) -> Result<u64, LoadError> {
    let result = run_program(fs, path, arguments)?;
    Ok(exit_code(result.outcome))
}
