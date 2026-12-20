//! The system-call ABI.
//!
//! Diagnostic/validation helpers are retained for staged syscall surface and
//! host-side/kernel diagnostics; unused items in the kernel binary are
//! intentional.
#![allow(dead_code)]
//!
//! A user program reaches the kernel through one instruction: `int 0x80`. The
//! interrupt descriptor table entry of that vector is the only entry the
//! processor accepts from user mode, so a user program cannot raise any
//! other interrupt.
//!
//! # The registers
//!
//! The registers follow the System V convention:
//!
//! | Register | Meaning                                               |
//! |----------|-------------------------------------------------------|
//! | `RAX`    | the number of the system call                          |
//! | `RDI`    | the first argument                                    |
//! | `RSI`    | the second argument                                   |
//! | `RDX`    | the third argument                                    |
//! | `RCX`    | the fourth argument                                   |
//! | `RAX`    | the return value                                      |
//!
//! The arguments are untrusted. Every pointer a program passes is validated
//! against the user address space and against the page tables before the
//! kernel dereferences it.
//!
//! # The calls
//!
//! | Number | Call | Meaning |
//! |--------|------|---------|
//! | 1 | `write(fd, buffer, length)` | write to the console or to a file |
//! | 2 | `exit(code)` | end the program |
//! | 3 | `open(path, length, flags)` | open a file |
//! | 4 | `read(fd, buffer, length)` | read a line of the console or read a file |
//! | 5 | `getdents(path, length, buffer, length)` | list a directory |
//! | 6 | `close(fd)` | close a descriptor |
//! | 7 | `stat(path, length, buffer)` | read the metadata of an object |
//! | 8 | `exec(path, length, arguments, length)` | run a program |
//! | 9 | `meminfo()` | report the memory of the machine |
//! | 10 | `procs()` | report the processes of the machine |
//! | 11 | `shutdown()` | stop the machine |
//! | 12 | `reboot()` | stop the machine |
//! | 13 | `format_number(value, buffer, length)` | render a number |
//! | 14 | `wait(pid)` | wait for a child and return its exit status |
//! | 40 | `wait_status(pid, buffer, length)` | wait for a child and write the pid and the exit status |
//! | 15 | `get_pid()` | the process identifier |
//! | 16 | `get_ppid()` | the identifier of the parent |
//! | 17 | `getuid()` | the user id of the process |
//! | 18 | `getgid()` | the group id of the process |
//! | 19 | `spawn(path, length, arguments, length)` | start a child without waiting |
//! | 20 | `abi_version(buffer, length)` | the ABI version record |
//! | 21 | `seek(fd, position)` | move the position of a descriptor |
//! | 22 | `mkdir(path, length, mode)` | create a directory |
//! | 23 | `unlink(path, length)` | remove a file |
//! | 24 | `rmdir(path, length)` | remove an empty directory |
//! | 25 | `rename(from, from_length, to, to_length)` | rename or move an object |
//! | 26 | `chmod(path, length, mode)` | change the permissions |
//! | 27 | `chown(path, length, uid, gid)` | give an object to another user |
//! | 28 | `dup(fd)` | duplicate a descriptor |
//! | 29 | `dup2(fd, new_fd)` | make a descriptor stand for another one |
//! | 30 | `kill(pid)` | stop a process |
//! | 31 | `dmesg(buffer, length)` | read the log of the kernel |
//! | 32 | `proc_list(buffer, length)` | list the processes as records |
//! | 33 | `memory_info(buffer, length)` | the frames of the machine |
//! | 34 | `truncate(fd, size)` | cut a file |
//! | 35 | `umount()` | detach the data disk |
//! | 36 | `mount()` | mount the data disk |
//! | 37 | `sync()` | write the files back to their medium |
//! | 38 | `mkfs()` | format the data disk |
//! | 39 | `setuid(uid, gid)` | give the process another identity |
//! | 41 | `spawn_stdio(path, path_length, arguments, arguments_length, record)` | start a child whose descriptors 0, 1 and 2 are the files of `record` (`u64::MAX` keeps the console) |
//!
//! # The result
//!
//! A call that succeeds returns the number it produced: the number of bytes
//! written, the number of the file descriptor, the number of the exit code
//! of the program that ran. A call that fails returns a negative number,
//! whose magnitude is the number of the error.

use alloc::string::String;
use alloc::vec::Vec;

use crate::console::Console;
use crate::cpu::vectors::InterruptFrame;
use crate::fs::{FileHandle, FileSystem, FileType, FsError, OpenFlags};
use crate::process::{self, ExitStatus};
use crate::serial;
use crate::storage;
use crate::sysinfo;
use crate::user::exec;
use crate::user::loader::LoadError;
use crate::user::pointer;
use crate::user::session;
use super::abi;

/// The number of the `write` system call.
pub const SYS_WRITE: u64 = 1;

/// The number of the `exit` system call.
pub const SYS_EXIT: u64 = 2;

/// The number of the `open` system call.
pub const SYS_OPEN: u64 = 3;

/// The number of the `read` system call.
pub const SYS_READ: u64 = 4;

/// The number of the `getdents` system call.
pub const SYS_GETDENTS: u64 = 5;

/// The number of the `close` system call.
pub const SYS_CLOSE: u64 = 6;

/// The number of the `stat` system call.
pub const SYS_STAT: u64 = 7;

/// The number of the `exec` system call.
pub const SYS_EXEC: u64 = 8;

/// The number of the `meminfo` system call.
pub const SYS_MEMINFO: u64 = 9;

/// The number of the `procs` system call.
pub const SYS_PROCS: u64 = 10;

/// The number of the `shutdown` system call.
pub const SYS_SHUTDOWN: u64 = 11;

/// The number of the `reboot` system call.
pub const SYS_REBOOT: u64 = 12;

/// The number of the `format_number` system call.
pub const SYS_FORMAT_NUMBER: u64 = 13;

/// The number of the `wait` system call.
pub const SYS_WAIT: u64 = 14;

/// The number of the Phase 9 `wait_status` system call.
pub const SYS_WAIT_STATUS: u64 = abi::SYS_WAIT_STATUS;

/// The number of the `spawn_stdio` system call.
pub const SYS_SPAWN_STDIO: u64 = abi::SYS_SPAWN_STDIO;

/// The size of the record of `spawn_stdio`: three little-endian `u64`.
pub const STDIO_RECORD_SIZE: u64 = 24;

/// The size of the record `wait_status` writes: the pid and the status.
pub const WAIT_STATUS_SIZE: u64 = 16;

/// The number of the `get_pid` system call.
pub const SYS_GET_PID: u64 = 15;

/// The number of the `getuid` system call.
pub const SYS_GETUID: u64 = 17;

/// The number of the `getgid` system call.
pub const SYS_GETGID: u64 = 18;

/// `get_ppid()` - get parent process id.
pub const SYS_GET_PPID: u64 = 16;

/// The number of the `spawn` system call.
pub const SYS_SPAWN: u64 = 19;

/// The number of the native ABI version query.
pub const SYS_ABI_VERSION: u64 = abi::SYS_ABI_VERSION;
/// Move the position of a descriptor.
pub const SYS_SEEK: u64 = 21;
/// Create a directory.
pub const SYS_MKDIR: u64 = 22;
/// Remove a file.
pub const SYS_UNLINK: u64 = 23;
/// Remove an empty directory.
pub const SYS_RMDIR: u64 = 24;
/// Rename or move an object.
pub const SYS_RENAME: u64 = 25;
/// Change the permissions of an object.
pub const SYS_CHMOD: u64 = 26;
/// Give an object to another user.
pub const SYS_CHOWN: u64 = 27;
/// Duplicate a descriptor.
pub const SYS_DUP: u64 = 28;
/// Make a descriptor stand for what another one stands for.
pub const SYS_DUP2: u64 = 29;
/// Stop a process.
pub const SYS_KILL: u64 = 30;
/// Read the log of the kernel.
pub const SYS_DMESG: u64 = 31;
/// List the processes.
pub const SYS_PROC_LIST: u64 = 32;
/// The number of frames of the machine.
pub const SYS_MEMORY_INFO: u64 = 33;
/// Cut a file.
pub const SYS_TRUNCATE: u64 = 34;
/// Detach the data disk.
pub const SYS_UMOUNT: u64 = 35;
/// Mount the data disk.
pub const SYS_MOUNT: u64 = 36;
/// Write the files back to their medium.
pub const SYS_SYNC: u64 = 37;
/// Format the data disk.
pub const SYS_MKFS: u64 = 38;
/// Change the identity of the running program.
pub const SYS_SETUID: u64 = 39;

/// The largest number of file descriptors a process can hold, the three
/// standard ones included.
pub const MAX_FDS: usize = crate::process::MAX_FDS;

/// The file descriptor of the console input.
pub const STDIN: u64 = 0;

/// The file descriptor of the console output.
pub const STDOUT: u64 = 1;

/// The file descriptor of the error output.
pub const STDERR: u64 = 2;

/// The first file descriptor a program gets for a file of the filesystem.
pub const FIRST_FILE_DESCRIPTOR: u64 = 3;

/// The longest output a single `write` call may produce.
///
/// The limit keeps a user program from flooding the console, and keeps the
/// kernel from copying an unbounded amount of user memory in one go.
pub const MAX_WRITE_LENGTH: u64 = 64 * 1024;

/// The longest text a program may hand to the kernel.
pub const MAX_TEXT_LENGTH: u64 = 1024;

/// The size of the metadata the `stat` call writes.
pub const METADATA_SIZE: u64 = 32;

/// The errors a system call reports.
pub mod error {
    /// The object does not exist.
    pub const NOT_FOUND: u64 = 1;
    /// The caller is not allowed to do what it asked for.
    pub const PERMISSION_DENIED: u64 = 2;
    /// The arguments of the call are not usable.
    pub const INVALID_ARGUMENT: u64 = 3;
    /// The medium failed.
    pub const IO: u64 = 4;
    /// The object exists already.
    pub const ALREADY_EXISTS: u64 = 5;
    /// The path does not name a directory.
    pub const NOT_A_DIRECTORY: u64 = 6;
    /// The directory is not empty.
    pub const NOT_EMPTY: u64 = 7;
    /// There is no free file handle left.
    pub const TOO_MANY_OPEN_FILES: u64 = 8;
    /// The filesystem is not mounted.
    pub const NOT_MOUNTED: u64 = 9;
    /// The operation is not supported.
    pub const UNSUPPORTED: u64 = 10;
    /// The kernel heap could not provide the memory the call needs.
    pub const NO_MEMORY: u64 = 11;
    /// The filesystem or the disk is busy: a file is open on it.
    pub const BUSY: u64 = 12;
    /// The path names a directory, but a file was expected.
    pub const IS_A_DIRECTORY: u64 = 13;
    /// The process was stopped by `kill`.
    pub const KILLED: u64 = 14;
    /// The number does not name an open descriptor.
    pub const BAD_FILE_DESCRIPTOR: u64 = 15;
}

/// The value a system call returns when it fails.
///
/// The value is the two's complement of the number of the error, so the
/// program can tell a failure from a result by the sign of the number.
pub const fn failure(code: u64) -> u64 {
    abi::failure(code)
}

/// Handle a system call.
///
/// The frame holds the register state of the interrupted user program. The
/// return value is written back into it, so the user program finds it in
/// `RAX` when the kernel returns to it.
pub fn handle(frame: &mut InterruptFrame) {
    let number = frame.rax;
    session::count_syscall();

    match number {
        SYS_WRITE => write(frame),
        SYS_EXIT => exit(frame),
        SYS_OPEN => open(frame),
        SYS_READ => read(frame),
        SYS_GETDENTS => getdents(frame),
        SYS_CLOSE => close(frame),
        SYS_STAT => stat(frame),
        SYS_EXEC => exec(frame),
        SYS_SPAWN => spawn(frame),
        SYS_MEMINFO => meminfo(frame),
        SYS_PROCS => procs(frame),
        SYS_SHUTDOWN => shutdown(frame),
        SYS_REBOOT => shutdown(frame),
        SYS_FORMAT_NUMBER => format_number(frame),
        SYS_WAIT => wait(frame),
        SYS_WAIT_STATUS => wait_status(frame),
        SYS_SPAWN_STDIO => spawn_stdio(frame),
        SYS_GET_PID => get_pid(frame),
        SYS_GET_PPID => get_ppid(frame),
        SYS_GETUID => getuid(frame),
        SYS_GETGID => getgid(frame),
        SYS_ABI_VERSION => abi_version(frame),
        SYS_SEEK => seek(frame),
        SYS_MKDIR => mkdir(frame),
        SYS_UNLINK => unlink(frame),
        SYS_RMDIR => rmdir(frame),
        SYS_RENAME => rename(frame),
        SYS_CHMOD => chmod(frame),
        SYS_CHOWN => chown(frame),
        SYS_DUP => dup(frame),
        SYS_DUP2 => dup2(frame),
        SYS_KILL => kill(frame),
        SYS_DMESG => dmesg(frame),
        SYS_PROC_LIST => proc_list(frame),
        SYS_MEMORY_INFO => memory_info(frame),
        SYS_TRUNCATE => truncate(frame),
        SYS_UMOUNT => umount(frame),
        SYS_MOUNT => mount(frame),
        SYS_SYNC => sync(frame),
        SYS_MKFS => mkfs(frame),
        SYS_SETUID => setuid(frame),
        _ => unknown_syscall(number),
    }
}

/// `write(fd, buffer, length)`: write to the console or to a file.
///
/// Returns the number of bytes written.
fn write(frame: &mut InterruptFrame) {
    let fd = frame.rdi;
    let buffer = frame.rsi;
    let length = frame.rdx;

    if length > MAX_WRITE_LENGTH {
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }

    let Some(slot) = fd_slot_of(fd) else {
        frame.rax = failure(error::BAD_FILE_DESCRIPTOR);
        return;
    };
    if slot == crate::process::process::FdSlot::Console {
        if fd == STDIN {
            frame.rax = failure(error::BAD_FILE_DESCRIPTOR);
            return;
        }
        if let Err(error) = pointer::validate_access(buffer, length, false) {
            report_pointer("write", error);
            frame.rax = failure(error::INVALID_ARGUMENT);
            return;
        }
        // SAFETY: the pages of the buffer are mapped and accessible from
        // user mode, so the kernel may read them.
        let bytes = unsafe { core::slice::from_raw_parts(buffer as *const u8, length as usize) };
        Console::write(bytes);
        frame.rax = length;
        return;
    }

    let Some(handle) = handle_of(fd) else {
        frame.rax = failure(error::BAD_FILE_DESCRIPTOR);
        return;
    };
    if let Err(error) = pointer::validate_access(buffer, length, false) {
        report_pointer("write", error);
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    // SAFETY: the pages of the buffer are mapped and accessible from user
    // mode, so the kernel may read them.
    let bytes = unsafe { core::slice::from_raw_parts(buffer as *const u8, length as usize) };
    let result = storage::with_filesystem(|fs| fs.write(handle, bytes));
    frame.rax = match result {
        Ok(Ok(count)) => count as u64,
        Ok(Err(error)) => failure(fs_error_code(error)),
        Err(_) => failure(error::NOT_MOUNTED),
    };
}

/// `exit(code)`: terminate the user program.
///
/// The function does not return: the kernel takes the program down and
/// resumes where it left user mode.
fn exit(frame: &mut InterruptFrame) {
    let code = frame.rdi;

    unsafe {
        serial::write_str("Elvaris kernel: user: exit: code=");
        serial::write_fmt(core::format_args!("{}", code));
        serial::write_newline();
    }

    if let Some(pid) = process::current_process() {
        if process::has_execution_context(pid) {
            let Some(process_info) = process::find(pid) else {
                session::terminate(session::OUTCOME_EXITED, code);
            };
            if process_info.parent.is_some() {
                process::finish(pid, ExitStatus::Exited(code));
                unsafe {
                    serial::write_str("Elvaris kernel: process: child exited: ");
                    serial::write_str(&process_info.name);
                    serial::write_str(" status=");
                    serial::write_fmt(core::format_args!("{}", code));
                    serial::write_newline();
                }
                return;
            }
        }
    }

    session::terminate(session::OUTCOME_EXITED, code)
}

/// `open(path, length, flags)`: open a file of the filesystem.
///
/// Returns the number of the file descriptor.
fn open(frame: &mut InterruptFrame) {
    let path = match read_text(frame.rdi, frame.rsi) {
        Ok(path) => path,
        Err(code) => {
            frame.rax = failure(code);
            return;
        }
    };
    let flags = match open_flags(frame.rdx) {
        Ok(flags) => flags,
        Err(code) => {
            frame.rax = failure(code);
            return;
        }
    };

    let handle = match storage::with_filesystem(|fs| fs.open(&path, flags)) {
        Ok(Ok(handle)) => handle,
        Ok(Err(error)) => {
            frame.rax = failure(fs_error_code(error));
            return;
        }
        Err(_) => {
            frame.rax = failure(error::NOT_MOUNTED);
            return;
        }
    };
    let Some(pid) = process::current_process() else {
        close_untracked_handle(handle);
        frame.rax = failure(error::UNSUPPORTED);
        return;
    };
    match process::install_fd(pid, handle.raw()) {
        Ok(fd) => frame.rax = fd,
        Err(error) => {
            close_untracked_handle(handle);
            frame.rax = failure(fd_error_code(error));
        }
    }
}

/// `read(fd, buffer, length)`: read a line of the console or read a file.
///
/// Returns the number of bytes read. A line of the console that is longer
/// than the buffer is discarded as a whole; the call then returns
/// `length + 1`, which no line that fits can produce, and the caller must
/// not use the buffer. This is how a program tells a line it lost from a
/// line it read (Phase 10).
fn read(frame: &mut InterruptFrame) {
    let fd = frame.rdi;
    let buffer = frame.rsi;
    let length = frame.rdx;

    if length == 0 || length > MAX_WRITE_LENGTH {
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }

    let Some(slot) = fd_slot_of(fd) else {
        frame.rax = failure(error::BAD_FILE_DESCRIPTOR);
        return;
    };
    if slot == crate::process::process::FdSlot::Console && fd == STDIN {
        if let Err(error) = pointer::validate_access(buffer, length, true) {
            report_pointer("read", error);
            frame.rax = failure(error::INVALID_ARGUMENT);
            return;
        }
        // SAFETY: the pages of the buffer are mapped and writable, so the
        // kernel may write the line into it.
        let bytes = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, length as usize) };
        frame.rax = match Console::read_line(bytes) {
            // An overlong line was discarded: `length + 1` is reported.
            Some(count) => count as u64,
            None => failure(error::IO),
        };
        return;
    }

    let Some(handle) = handle_of(fd) else {
        frame.rax = failure(error::BAD_FILE_DESCRIPTOR);
        return;
    };
    if let Err(error) = pointer::validate_access(buffer, length, true) {
        report_pointer("read", error);
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    // SAFETY: the pages of the buffer are mapped and writable, so the
    // kernel may write the content of the file into it.
    let bytes = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, length as usize) };
    let result = storage::with_filesystem(|fs| fs.read(handle, bytes));
    frame.rax = match result {
        Ok(Ok(count)) => count as u64,
        Ok(Err(error)) => failure(fs_error_code(error)),
        Err(_) => failure(error::NOT_MOUNTED),
    };
}

/// `getdents(path, length, buffer, length)`: list a directory.
///
/// The kernel writes the entries of the directory into the buffer of the
/// program. Every entry is a byte that says what the entry is, a byte that
/// holds the length of its name, and the name itself.
fn getdents(frame: &mut InterruptFrame) {
    let path = match read_text(frame.rdi, frame.rsi) {
        Ok(path) => path,
        Err(code) => {
            frame.rax = failure(code);
            return;
        }
    };
    let buffer = frame.rdx;
    let length = frame.rcx;

    if length == 0 || length > MAX_WRITE_LENGTH {
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    if let Err(error) = pointer::validate_access(buffer, length, true) {
        report_pointer("getdents", error);
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }

    let entries = match storage::with_filesystem(|fs| fs.read_dir(&path)) {
        Ok(Ok(entries)) => entries,
        Ok(Err(error)) => {
            frame.rax = failure(fs_error_code(error));
            return;
        }
        Err(_) => {
            frame.rax = failure(error::NOT_MOUNTED);
            return;
        }
    };

    let records = encode_entries(&entries);
    // SAFETY: the pages of the buffer are mapped and writable, and the
    // number of bytes that are written was checked against the length.
    let bytes = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, length as usize) };
    let count = records.len().min(bytes.len());
    bytes[..count].copy_from_slice(&records[..count]);
    frame.rax = count as u64;
}

/// `close(fd)`: close a descriptor.
///
/// The last descriptor that holds a file description closes it in the
/// filesystem; a descriptor that was duplicated does not.
fn close(frame: &mut InterruptFrame) {
    let fd = frame.rdi;
    let Some(pid) = process::current_process() else {
        frame.rax = failure(error::UNSUPPORTED);
        return;
    };
    match process::set_fd(pid, fd, crate::process::process::FdSlot::Closed, None) {
        Ok(change) => {
            close_released(&change);
            frame.rax = 0;
        }
        Err(error) => frame.rax = failure(fd_error_code(error)),
    }
}

/// `stat(path, length, buffer)`: read the metadata of an object.
///
/// The kernel writes the metadata into the buffer of the program: the kind
/// of the object, its size, its owner and its permissions.
fn stat(frame: &mut InterruptFrame) {
    let path = match read_text(frame.rdi, frame.rsi) {
        Ok(path) => path,
        Err(code) => {
            frame.rax = failure(code);
            return;
        }
    };
    let buffer = frame.rdx;

    if let Err(error) = pointer::validate_access(buffer, METADATA_SIZE, true) {
        report_pointer("stat", error);
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }

    let metadata = match storage::with_filesystem(|fs| fs.stat(&path)) {
        Ok(Ok(metadata)) => metadata,
        Ok(Err(error)) => {
            frame.rax = failure(fs_error_code(error));
            return;
        }
        Err(_) => {
            frame.rax = failure(error::NOT_MOUNTED);
            return;
        }
    };

    let kind = match metadata.file_type {
        FileType::File => 0u64,
        FileType::Directory => 1u64,
    };
    let owner = match metadata.owner {
        crate::fs::Owner::System => 0u64,
        crate::fs::Owner::User(uid) => uid + 1,
        crate::fs::Owner::UserGroup { uid, .. } => uid + 1,
    };
    let mut permissions = 0u64;
    if metadata.permissions.read {
        permissions |= 1;
    }
    if metadata.permissions.write {
        permissions |= 2;
    }
    if metadata.permissions.execute {
        permissions |= 4;
    }

    // SAFETY: the pages of the buffer are mapped and writable, and the
    // metadata fits into the length that was checked.
    unsafe {
        let bytes = core::slice::from_raw_parts_mut(buffer as *mut u8, METADATA_SIZE as usize);
        bytes[0..8].copy_from_slice(&kind.to_le_bytes());
        bytes[8..16].copy_from_slice(&metadata.size.to_le_bytes());
        bytes[16..24].copy_from_slice(&owner.to_le_bytes());
        bytes[24..32].copy_from_slice(&permissions.to_le_bytes());
    }
    frame.rax = 0;
}

/// `exec(path, length, arguments, length)`: run a program of the filesystem.
///
/// The call returns the exit code of the program. The program runs before
/// the call returns, so the caller waits for it.
fn exec(frame: &mut InterruptFrame) {
    let path = match read_text(frame.rdi, frame.rsi) {
        Ok(path) => path,
        Err(code) => {
            frame.rax = failure(code);
            return;
        }
    };
    let arguments = match read_text(frame.rdx, frame.rcx) {
        Ok(arguments) => arguments,
        Err(code) => {
            frame.rax = failure(code);
            return;
        }
    };

    // The filesystem is released before the program runs: the program uses
    // the filesystem itself, and the lock of the filesystem is not
    // recursive.
    let prepared = match storage::with_filesystem(|fs| exec::prepare(fs, &path, &arguments)) {
        Ok(Ok(program)) => program,
        Ok(Err(error)) => {
            report_load_error("exec", error);
            frame.rax = failure(load_error_code(error));
            return;
        }
        Err(_) => {
            frame.rax = failure(error::NOT_MOUNTED);
            return;
        }
    };

    if let Some(parent) = process::current_process() {
        if process::has_execution_context(parent) {
            spawn_and_wait(frame, parent, &path, &prepared);
            return;
        }
    }

    let process_count_before = process::count();
    let scheduler_counts_before = (
        process::scheduler_runnable_count(),
        process::scheduler_blocked_count(),
        process::scheduler_terminal_count(),
    );
    let frame_count_before = crate::pmm::with_allocator(|allocator| allocator.allocated_frames());
    let handle_count_before = match storage::with_filesystem(|fs| fs.open_handle_count()) {
        Ok(count) => count,
        Err(error) => {
            frame.rax = failure(fs_error_code(error));
            return;
        }
    };

    let parent = process::current_process();
    let Some(pid) = process::register(&path, parent, 0) else {
        frame.rax = failure(error::NO_MEMORY);
        return;
    };

    if let Some(parent_pid) = parent {
        let _ = process::wait_child(pid);
        let parent_blocked = process::find(parent_pid).is_some_and(|parent| {
            parent.state == process::ProcessState::Waiting && parent.wait_target == Some(pid)
        });
        if !parent_blocked {
            process::finish(pid, ExitStatus::Pending);
            process::reap(pid);
            frame.rax = failure(error::NOT_FOUND);
            return;
        }
        unsafe {
            serial::write_str("Elvaris kernel: process: parent blocked waiting for child: ");
            serial::write_str(&path);
            serial::write_newline();
        }
    }

    process::set_running(pid);
    unsafe {
        serial::write_str("Elvaris kernel: process: child running: ");
        serial::write_str(&path);
        serial::write_newline();
    }

    let (status, return_value) = match exec::run(&prepared) {
        Ok(result) => {
            (
                exit_status(result.outcome),
                exec::exit_code(result.outcome),
            )
        }
        Err(error) => {
            report_load_error("exec", error);
            (ExitStatus::Pending, failure(load_error_code(error)))
        }
    };
    process::finish(pid, status);
    unsafe {
        serial::write_str("Elvaris kernel: process: child exited: ");
        serial::write_str(&path);
        serial::write_str(" status=");
        match status {
            ExitStatus::Exited(code) => {
                serial::write_fmt(core::format_args!("{}", code));
            }
            other => serial::write_str(other.name()),
        }
        serial::write_newline();
    }

    if let Some(parent_pid) = parent {
        process::set_running(parent_pid);
        let Some((reaped_pid, _)) = process::wait_child(pid) else {
            frame.rax = failure(error::NOT_FOUND);
            return;
        };
        if reaped_pid != pid || process::find(pid).is_some() || process::wait_child(pid).is_some() {
            panic!("process: child wait did not reap exactly once");
        }
        unsafe {
            serial::write_str("Elvaris kernel: process: parent resumed after child: ");
            serial::write_str(&path);
            serial::write_newline();
            serial::write_str("Elvaris kernel: process: child reaped exactly once: ");
            serial::write_str(&path);
            serial::write_newline();
        }
    } else {
        process::reap(pid);
    }

    let handle_count_after = match storage::with_filesystem(|fs| fs.open_handle_count()) {
        Ok(count) => count,
        Err(error) => {
            frame.rax = failure(fs_error_code(error));
            return;
        }
    };
    let scheduler_counts_after = (
        process::scheduler_runnable_count(),
        process::scheduler_blocked_count(),
        process::scheduler_terminal_count(),
    );
    let frame_count_after = crate::pmm::with_allocator(|allocator| allocator.allocated_frames());
    if process::count() != process_count_before
        || scheduler_counts_after != scheduler_counts_before
        || frame_count_after != frame_count_before
        || handle_count_after != handle_count_before
    {
        panic!(
            "process: exec resource baseline changed: processes={}->{} scheduler={:?}->{:?} frames={}->{} handles={}->{}",
            process_count_before,
            process::count(),
            scheduler_counts_before,
            scheduler_counts_after,
            frame_count_before,
            frame_count_after,
            handle_count_before,
            handle_count_after
        );
    }
    unsafe {
        serial::write_str("Elvaris kernel: process: child resource baseline restored\r\n");
    }

    frame.rax = return_value;
}

/// `spawn(path, length, arguments, length)`: create a runnable child.
fn spawn(frame: &mut InterruptFrame) {
    let path = match read_text(frame.rdi, frame.rsi) {
        Ok(path) => path,
        Err(code) => {
            frame.rax = failure(code);
            return;
        }
    };
    let arguments = match read_text(frame.rdx, frame.rcx) {
        Ok(arguments) => arguments,
        Err(code) => {
            frame.rax = failure(code);
            return;
        }
    };
    let Some(parent) = process::current_process() else {
        frame.rax = failure(error::UNSUPPORTED);
        return;
    };
    if !process::has_execution_context(parent) {
        frame.rax = failure(error::UNSUPPORTED);
        return;
    }
    frame.rax = match start_child(parent, &path, &arguments, [None, None, None]) {
        Ok(child) => child.0,
        Err(code) => failure(code),
    };
}

/// The descriptor of `spawn_stdio` that keeps the console.
pub const KEEP_CONSOLE: u64 = u64::MAX;

/// `spawn_stdio(path, path_len, arguments, args_len, descriptors)`: start a
/// child whose standard descriptors 0, 1 and 2 are the descriptors
/// `descriptors[0..3]` of the caller, or the console when a value is
/// [`KEEP_CONSOLE`]. `descriptors` is a user range of [`STDIO_RECORD_SIZE`]
/// bytes holding three little-endian `u64`; it is passed in `r8`.
///
/// The descriptors are checked before the child exists: a descriptor the
/// caller does not hold is `BAD_FILE_DESCRIPTOR`, and a bad pointer or
/// length is `INVALID_ARGUMENT`. The child gets its own handles of the same
/// open files, so it shares the position of the file with the caller.
fn spawn_stdio(frame: &mut InterruptFrame) {
    let path = match read_text(frame.rdi, frame.rsi) {
        Ok(path) => path,
        Err(code) => {
            frame.rax = failure(code);
            return;
        }
    };
    let arguments = match read_text(frame.rdx, frame.rcx) {
        Ok(arguments) => arguments,
        Err(code) => {
            frame.rax = failure(code);
            return;
        }
    };
    let record_address = frame.r8;
    if let Err(pointer_error) = pointer::validate_access(record_address, STDIO_RECORD_SIZE, false) {
        report_pointer("spawn_stdio", pointer_error);
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    // SAFETY: the range is mapped and readable from user mode.
    let record = unsafe {
        core::slice::from_raw_parts(record_address as *const u8, STDIO_RECORD_SIZE as usize)
    };
    let Some(parent) = process::current_process() else {
        frame.rax = failure(error::UNSUPPORTED);
        return;
    };
    if !process::has_execution_context(parent) {
        frame.rax = failure(error::UNSUPPORTED);
        return;
    }
    let mut standard = [None, None, None];
    for (index, value) in record.chunks_exact(8).enumerate() {
        let requested = u64::from_le_bytes(value.try_into().unwrap_or([0; 8]));
        if requested == KEEP_CONSOLE {
            continue;
        }
        match process::fd_slot(parent, requested) {
            Some(slot) => standard[index] = Some(slot),
            None => {
                frame.rax = failure(error::BAD_FILE_DESCRIPTOR);
                return;
            }
        }
    }
    frame.rax = match start_child(parent, &path, &arguments, standard) {
        Ok(child) => child.0,
        Err(code) => failure(code),
    };
}

/// Load `path` with the arguments, create the child of `parent` and make it
/// runnable. `standard` replaces the console descriptors 0, 1 and 2 of the
/// child; a file descriptor of the parent is shared with the child.
fn start_child(
    parent: crate::process::process::ProcessId,
    path: &str,
    arguments: &str,
    standard: [Option<crate::process::process::FdSlot>; 3],
) -> Result<crate::process::process::ProcessId, u64> {
    let prepared = match storage::with_filesystem(|fs| exec::prepare(fs, path, arguments)) {
        Ok(Ok(program)) => program,
        Ok(Err(load_error)) => {
            report_load_error("spawn", load_error);
            return Err(load_error_code(load_error));
        }
        Err(fs_error) => return Err(fs_error_code(fs_error)),
    };
    // Duplicate the file handles of the parent before the child exists, so
    // a failure leaves the filesystem unchanged.
    let mut duplicated: [Option<FileHandle>; 3] = [None, None, None];
    for (index, slot) in standard.iter().enumerate() {
        let Some(crate::process::process::FdSlot::File(handle)) = slot else {
            continue;
        };
        let source = FileHandle(*handle);
        match storage::with_filesystem(|fs| fs.duplicate(source)) {
            Ok(Ok(handle)) => duplicated[index] = Some(handle),
            Ok(Err(fs_error)) => {
                close_duplicates(&mut duplicated);
                return Err(fs_error_code(fs_error));
            }
            Err(_) => {
                close_duplicates(&mut duplicated);
                return Err(error::NOT_MOUNTED);
            }
        }
    }
    let Some(child) = process::register(path, Some(parent), 0) else {
        close_duplicates(&mut duplicated);
        return Err(error::NO_MEMORY);
    };
    for index in 0..3 {
        let (slot, handle) = match duplicated[index] {
            Some(handle) => (crate::process::process::FdSlot::File(handle.raw()), Some(handle.raw())),
            None => match standard[index] {
                Some(crate::process::process::FdSlot::Console) => (crate::process::process::FdSlot::Console, None),
                _ => continue,
            },
        };
        if process::set_fd(child, index as u64, slot, handle).is_err() {
            close_duplicates(&mut duplicated);
            process::finish(child, ExitStatus::Pending);
            process::reap(child);
            return Err(error::INVALID_ARGUMENT);
        }
        duplicated[index] = None;
    }
    if let Err(load_error) = exec::prepare_process(child, &prepared) {
        report_load_error("spawn", load_error);
        process::finish(child, ExitStatus::Pending);
        process::reap(child);
        return Err(load_error_code(load_error));
    }
    if !process::transition(child, process::ProcessState::Runnable) {
        process::finish(child, ExitStatus::Pending);
        process::reap(child);
        return Err(error::NO_MEMORY);
    }

    unsafe {
        serial::write_str("Elvaris kernel: process: spawned: ");
        serial::write_str(path);
        serial::write_str(" pid=");
        serial::write_fmt(core::format_args!("{}", child.0));
        serial::write_newline();
    }
    Ok(child)
}

/// Close the handles of a failed `start_child`, and forget them.
fn close_duplicates(duplicated: &mut [Option<FileHandle>; 3]) {
    for handle in duplicated.iter_mut() {
        if let Some(handle) = handle.take() {
            close_untracked_handle(handle);
        }
    }
}

fn spawn_and_wait(
    frame: &mut InterruptFrame,
    parent: process::process::ProcessId,
    path: &str,
    prepared: &exec::Prepared,
) {
    let Some(child) = process::register(path, Some(parent), 0) else {
        frame.rax = failure(error::NO_MEMORY);
        return;
    };

    if let Err(load_error) = exec::prepare_process(child, prepared) {
        report_load_error("exec", load_error);
        process::finish(child, ExitStatus::Pending);
        process::reap(child);
        frame.rax = failure(load_error_code(load_error));
        return;
    }
    if !process::transition(child, process::ProcessState::Runnable) {
        process::finish(child, ExitStatus::Pending);
        process::reap(child);
        frame.rax = failure(error::NO_MEMORY);
        return;
    }
    if process::wait_child(child).is_some() {
        panic!("process: active child wait completed before child execution");
    }

    let blocked = process::find(parent).is_some_and(|parent| {
        parent.state == process::ProcessState::Waiting && parent.wait_target == Some(child)
    });
    if !blocked {
        process::finish(child, ExitStatus::Pending);
        process::reap(child);
        frame.rax = failure(error::NOT_FOUND);
        return;
    }

    unsafe {
        serial::write_str("Elvaris kernel: process: parent blocked waiting for child: ");
        serial::write_str(path);
        serial::write_newline();
        serial::write_str("Elvaris kernel: process: child ready: ");
        serial::write_str(path);
        serial::write_newline();
    }
    frame.rax = 0;
}

/// `meminfo()`: report the memory of the machine.
fn meminfo(frame: &mut InterruptFrame) {
    sysinfo::report_memory();
    frame.rax = 0;
}

/// `procs()`: report the processes of the machine.
fn procs(frame: &mut InterruptFrame) {
    process::report();
    frame.rax = 0;
}

/// `wait(pid)`: wait for a process.
fn wait(frame: &mut InterruptFrame) {
    let pid_arg = frame.rdi;
    let pid = if pid_arg == u64::MAX || pid_arg == 0 { None } else { Some(crate::process::process::ProcessId(pid_arg)) };

    let Some(parent) = process::current_process() else {
        frame.rax = failure(error::NOT_FOUND);
        return;
    };
    if let Some(target) = pid {
        let Some(child) = process::find(target) else {
            frame.rax = failure(error::NOT_FOUND);
            return;
        };
        if child.parent != Some(parent) {
            frame.rax = failure(error::NOT_FOUND);
            return;
        }
    } else {
        if !process::inspect_all().iter().any(|child| child.parent == Some(parent.0)) {
            frame.rax = failure(error::NOT_FOUND);
            return;
        }
    }

    match crate::process::wait(pid) {
        Some((_pid, status)) => {
            // The child may have exited before the parent entered SYS_WAIT.
            // In that case this path reaps it immediately instead of blocking
            // and being completed by the scheduler wake path.
            unsafe {
                serial::write_str("Elvaris kernel: process: parent resumed after child\r\n");
                serial::write_str("Elvaris kernel: process: child reaped exactly once\r\n");
            }
            frame.rax = wait_code(status) as u64;
        }
        None => {
            let blocked = process::find(parent).is_some_and(|process| {
                process.state == process::ProcessState::Waiting
                    && pid.is_none_or(|target| process.wait_target == Some(target))
            });
            if blocked {
                unsafe {
                    serial::write_str("Elvaris kernel: process: parent blocked in SYS_WAIT\r\n");
                }
            }
            frame.rax = if blocked { 0 } else { failure(error::NOT_FOUND) };
        }
    }
}

/// The status `wait` and `wait_status` report for an exit status. A killed
/// child reports `-KILLED`; a faulted or rejected child reports
/// [`exec::ABNORMAL_EXIT_CODE`].
pub fn wait_code(status: ExitStatus) -> i64 {
    match status {
        ExitStatus::Exited(code) => code as i64,
        ExitStatus::Killed => -(error::KILLED as i64),
        _ => crate::user::exec::ABNORMAL_EXIT_CODE as i64,
    }
}

/// `wait_status(pid, buffer, length)`: wait for a child and report which
/// child exited.
///
/// `pid` is the child to wait for, or zero (or -1) to wait for any child.
/// On success the kernel writes a record of [`WAIT_STATUS_SIZE`] bytes to the
/// buffer of the caller: the pid of the reaped child as a little-endian
/// `u64`, then the exit status as a little-endian `i64` with the meaning of
/// the result of `wait`. The result of the call is the pid of the child.
///
/// The buffer is checked before the caller blocks, so a bad pointer fails
/// with `INVALID_ARGUMENT` and the caller does not wait. The record is
/// written only when a child was reaped, never when the call blocks, so a
/// failed call leaves the buffer unchanged.
fn wait_status(frame: &mut InterruptFrame) {
    let pid_arg = frame.rdi;
    let buffer = frame.rsi;
    let length = frame.rdx;
    let pid = if pid_arg == u64::MAX || pid_arg == 0 {
        None
    } else {
        Some(crate::process::process::ProcessId(pid_arg))
    };

    if length != WAIT_STATUS_SIZE {
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    if let Err(pointer_error) = pointer::validate_access(buffer, WAIT_STATUS_SIZE, true) {
        report_pointer("wait_status", pointer_error);
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }

    let Some(parent) = process::current_process() else {
        frame.rax = failure(error::NOT_FOUND);
        return;
    };
    if let Some(target) = pid {
        let Some(child) = process::find(target) else {
            frame.rax = failure(error::NOT_FOUND);
            return;
        };
        if child.parent != Some(parent) || target == parent {
            frame.rax = failure(error::NOT_FOUND);
            return;
        }
    } else if !process::inspect_all().iter().any(|child| child.parent == Some(parent.0)) {
        frame.rax = failure(error::NOT_FOUND);
        return;
    }

    // The record address is kept in the process while it is blocked: the
    // wake path of the kernel writes the record when the child is reaped.
    if !process::set_wait_status_buffer(parent, buffer) {
        frame.rax = failure(error::NOT_FOUND);
        return;
    }
    match crate::process::wait(pid) {
        Some((child, status)) => {
            process::clear_wait_status_buffer(parent);
            // SAFETY: the record fits into the buffer whose pages were
            // validated as mapped, user accessible and writable.
            unsafe {
                write_wait_record(buffer, child.0, wait_code(status));
            }
            frame.rax = child.0;
        }
        None => {
            let blocked = process::find(parent).is_some_and(|process| {
                process.state == process::ProcessState::Waiting
                    && pid.is_none_or(|target| process.wait_target == Some(target))
            });
            if blocked {
                unsafe {
                    serial::write_str("Elvaris kernel: process: parent blocked in SYS_WAIT_STATUS\r\n");
                }
            } else {
                process::clear_wait_status_buffer(parent);
            }
            frame.rax = if blocked { 0 } else { failure(error::NOT_FOUND) };
        }
    }
}

/// Write the record of `wait_status`: the pid and the status, little-endian.
///
/// # Safety
/// The caller has validated the range of [`WAIT_STATUS_SIZE`] bytes at
/// `address` as mapped, user accessible and writable.
pub unsafe fn write_wait_record(address: u64, pid: u64, status: i64) {
    unsafe {
        let bytes = core::slice::from_raw_parts_mut(address as *mut u8, WAIT_STATUS_SIZE as usize);
        bytes[0..8].copy_from_slice(&pid.to_le_bytes());
        bytes[8..16].copy_from_slice(&status.to_le_bytes());
    }
}

/// `get_pid()`: get current process id.
fn get_pid(frame: &mut InterruptFrame) {
    frame.rax = process::current_process().map_or(0, |pid| pid.0);
}

/// `get_ppid()`: get parent process id.
fn get_ppid(frame: &mut InterruptFrame) {
    frame.rax = process::current_process()
        .and_then(process::find)
        .and_then(|current| current.parent)
        .map_or(0, |parent| parent.0);
}

/// `shutdown()`: stop the machine.
fn shutdown(frame: &mut InterruptFrame) {
    unsafe {
        serial::write_str("Elvaris kernel: shutdown: the machine stops\r\n");
    }
    // The files of the machine are written back before it stops, so they
    // survive a restart.
    let _ = crate::storage::sync();
    // SAFETY: the machine stops here, and the code tells the host that the
    // boot was successful.
    unsafe { crate::exit::exit(crate::exit::EXIT_SUCCESS) };
    frame.rax = 0;
}

/// `getuid()`: get current user id.
fn getuid(frame: &mut InterruptFrame) {
    frame.rax = process::current_process()
        .and_then(process::find)
        .map_or(crate::security::ROOT_UID, |current| current.security.uid);
}

/// `getgid()`: get current group id.
fn getgid(frame: &mut InterruptFrame) {
    frame.rax = process::current_process()
        .and_then(process::find)
        .map_or(crate::security::ROOT_GID, |current| current.security.gid);
}

/// `abi_version(buffer, length)`: write the fixed native ABI version record.
///
/// The record contains four little-endian `u64` values: native API major,
/// minor, patch, and trap ABI version. The caller may provide a larger buffer,
/// but the first `VERSION_RECORD_SIZE` bytes are the only bytes written.
fn abi_version(frame: &mut InterruptFrame) {
    let buffer = frame.rdi;
    let length = frame.rsi;
    if length < abi::VERSION_RECORD_SIZE as u64 {
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    if let Err(pointer_error) =
        pointer::validate_access(buffer, abi::VERSION_RECORD_SIZE as u64, true)
    {
        report_pointer("abi_version", pointer_error);
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    // SAFETY: the fixed record range was validated as user-writable above.
    let bytes = unsafe {
        core::slice::from_raw_parts_mut(buffer as *mut u8, abi::VERSION_RECORD_SIZE)
    };
    if abi::encode_version(bytes).is_err() {
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    unsafe {
        serial::write_str("Elvaris kernel: user: abi_version ok\r\n");
    }
    frame.rax = abi::VERSION_RECORD_SIZE as u64;
}


/// `format_number(value, buffer, length)`: render a number.
///
/// The kernel writes the decimal representation of the number into the buffer
/// of the program and returns the number of bytes it wrote.
fn format_number(frame: &mut InterruptFrame) {
    let value = frame.rdi;
    let buffer = frame.rsi;
    let length = frame.rdx;

    if length == 0 || length > MAX_TEXT_LENGTH {
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    if let Err(error) = pointer::validate_access(buffer, length, true) {
        report_pointer("format_number", error);
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }

    let mut digits = [0u8; 24];
    let count = render_number(value, &mut digits);
    // SAFETY: the pages of the buffer are mapped and writable, and the
    // number of bytes that are written was checked against the length.
    let bytes = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, length as usize) };
    let count = count.min(bytes.len());
    bytes[..count].copy_from_slice(&digits[..count]);
    frame.rax = count as u64;
}

/// Reject a system call the kernel does not know.
fn unknown_syscall(number: u64) {
    unsafe {
        serial::write_str("Elvaris kernel: user: invalid system call: number=");
        serial::write_fmt(core::format_args!("{}", number));
        serial::write_newline();
    }

    if let Some(pid) = process::current_process() {
        if process::has_execution_context(pid)
            && process::find(pid).is_some_and(|process| process.parent.is_some())
        {
            process::finish(pid, ExitStatus::Rejected(crate::process::process::RejectInfo {
                reason: number,
            }));
            return;
        }
    }

    session::terminate(session::OUTCOME_REJECTED, number)
}

/// Reject a system call whose arguments the kernel cannot use.
fn invalid_argument(call: &str, reason: &str) -> ! {
    unsafe {
        serial::write_str("Elvaris kernel: user: invalid argument: ");
        serial::write_str(call);
        serial::write_str(": ");
        serial::write_str(reason);
        serial::write_newline();
    }

    session::terminate(session::OUTCOME_REJECTED, 0)
}

/// Reject a system call whose pointer does not belong to the user program.
fn report_pointer(call: &str, error: pointer::PointerError) {
    unsafe {
        serial::write_str("Elvaris kernel: user: invalid pointer: ");
        serial::write_str(call);
        serial::write_str(": ");
        serial::write_str(error.description());
        serial::write_newline();
    }
}

/// Report a program that could not be loaded.
fn report_load_error(call: &str, error: LoadError) {
    unsafe {
        serial::write_str("Elvaris kernel: user: ");
        serial::write_str(call);
        serial::write_str(": the program could not be loaded: ");
        { let description = load_error_description(error); serial::write_str(&description); }
        serial::write_newline();
    }
}

/// What the descriptor of the running program stands for.
fn fd_slot_of(fd: u64) -> Option<crate::process::process::FdSlot> {
    match process::current_process() {
        Some(pid) => process::fd_slot(pid, fd),
        // The program the kernel runs in its own context (the self test of
        // user mode) has no process table entry: its standard descriptors
        // are the console, and it has no other descriptor.
        None => (fd <= STDERR).then_some(crate::process::process::FdSlot::Console),
    }
}

/// The handle of the filesystem a file descriptor stands for.
fn handle_of(fd: u64) -> Option<FileHandle> {
    match fd_slot_of(fd)? {
        crate::process::process::FdSlot::File(handle) => Some(FileHandle(handle)),
        _ => None,
    }
}

fn close_untracked_handle(handle: FileHandle) {
    match storage::with_filesystem(|fs| fs.close(handle)) {
        Ok(Ok(())) => {}
        Ok(Err(error)) => unsafe {
            serial::write_str("Elvaris kernel: resource: rollback close failed: ");
            serial::write_str(error.description());
            serial::write_newline();
        },
        Err(_) => unsafe {
            serial::write_str("Elvaris kernel: resource: rollback close failed: filesystem unavailable\r\n");
        },
    }
}

/// The flags a program may ask for.
fn open_flags(flags: u64) -> Result<OpenFlags, u64> {
    let read = flags & 0x1 != 0;
    let write = flags & 0x2 != 0;
    let create = flags & 0x4 != 0;
    let truncate = flags & 0x8 != 0;
    let append = flags & 0x10 != 0;
    let exclusive = flags & 0x20 != 0;
    if flags & !0x3F != 0 {
        return Err(error::INVALID_ARGUMENT);
    }
    if !read && !write {
        return Err(error::INVALID_ARGUMENT);
    }
    Ok(OpenFlags {
        read,
        write,
        create,
        truncate,
        execute: false,
        append,
        exclusive,
    })
}

/// Read a text a program handed to the kernel.
fn read_text(address: u64, length: u64) -> Result<String, u64> {
    if length == 0 {
        return Ok(String::new());
    }
    if length > MAX_TEXT_LENGTH {
        return Err(error::INVALID_ARGUMENT);
    }
    if pointer::validate_access(address, length, false).is_err() {
        return Err(error::INVALID_ARGUMENT);
    }
    // SAFETY: the range is mapped and accessible from user mode, so the
    // kernel may read it.
    let bytes = unsafe { core::slice::from_raw_parts(address as *const u8, length as usize) };
    String::from_utf8(bytes.to_vec()).map_err(|_| error::INVALID_ARGUMENT)
}

/// The entries of a directory, in the form the `getdents` call writes them.
fn encode_entries(entries: &[crate::fs::DirEntry]) -> Vec<u8> {
    let mut records = Vec::new();
    for entry in entries {
        let name = entry.name.as_bytes();
        let length = name.len().min(255);
        records.push(match entry.file_type {
            FileType::Directory => b'd',
            FileType::File => b'f',
        });
        records.push(length as u8);
        records.extend_from_slice(&name[..length]);
    }
    records
}

/// The decimal representation of a number.
fn render_number(value: u64, buffer: &mut [u8]) -> usize {
    let mut digits = [0u8; 20];
    let mut count = 0;
    let mut rest = value;
    if rest == 0 {
        digits[0] = b'0';
        count = 1;
    } else {
        while rest > 0 {
            digits[count] = b'0' + (rest % 10) as u8;
            rest /= 10;
            count += 1;
        }
    }
    let count = count.min(buffer.len());
    for index in 0..count {
        buffer[index] = digits[count - 1 - index];
    }
    count
}

/// The exit status of a program that ended.
fn exit_status(outcome: session::Outcome) -> ExitStatus {
    match outcome {
        session::Outcome::Exited(code) => ExitStatus::Exited(code),
        session::Outcome::Faulted(vector) => {
            ExitStatus::Faulted(crate::process::process::FaultInfo {
                vector,
                error_code: 0,
                fault_address: 0,
                rip: 0,
                rsp: 0,
            })
        }
        session::Outcome::Rejected(reason) => {
            ExitStatus::Rejected(crate::process::process::RejectInfo { reason })
        }
        session::Outcome::Running => ExitStatus::Pending,
    }
}


// ---------------------------------------------------------------------------
// Files, directories and processes (the native ABI from version 1)
// ---------------------------------------------------------------------------

/// `seek(fd, offset, whence)`: move the position of a descriptor.
///
/// `whence` is 0 (from the start), 1 (from the position) or 2 (from the
/// end). A negative result is refused. Returns the new position.
fn seek(frame: &mut InterruptFrame) {
    let fd = frame.rdi;
    let offset = frame.rsi as i64;
    let whence = frame.rdx;
    let Some(handle) = handle_of(fd) else {
        frame.rax = failure(error::BAD_FILE_DESCRIPTOR);
        return;
    };
    let result = storage::with_filesystem(|fs| {
        let base = match whence {
            0 => Ok(0u64),
            1 => fs.position(handle),
            2 => fs.size_of(handle),
            _ => Err(FsError::InvalidArgument),
        }?;
        let position = (base as i128) + (offset as i128);
        if position < 0 || position > u64::MAX as i128 {
            return Err(FsError::InvalidArgument);
        }
        fs.seek(handle, position as u64)
    });
    frame.rax = match result {
        Ok(Ok(position)) => position,
        Ok(Err(error)) => failure(fs_error_code(error)),
        Err(_) => failure(error::NOT_MOUNTED),
    };
}

/// `mkdir(path, length, permissions)`: create a directory.
fn mkdir(frame: &mut InterruptFrame) {
    let Some(path) = text_argument(frame, "mkdir") else {
        return;
    };
    let permissions = permissions_of(frame.rdx);
    let result = storage::with_filesystem(|fs| fs.create_dir(&path, permissions));
    frame.rax = match result {
        Ok(Ok(())) => 0,
        Ok(Err(error)) => failure(fs_error_code(error)),
        Err(_) => failure(error::NOT_MOUNTED),
    };
}

/// `unlink(path, length)`: remove a file.
fn unlink(frame: &mut InterruptFrame) {
    remove(frame, "unlink", FileType::File);
}

/// `rmdir(path, length)`: remove an empty directory.
fn rmdir(frame: &mut InterruptFrame) {
    remove(frame, "rmdir", FileType::Directory);
}

/// The body of `unlink` and `rmdir`: the kind of the object decides.
fn remove(frame: &mut InterruptFrame, call: &'static str, kind: FileType) {
    let Some(path) = text_argument(frame, call) else {
        return;
    };
    let result = storage::with_filesystem(|fs| {
        let metadata = fs.stat(&path)?;
        match (kind, metadata.file_type) {
            (FileType::File, FileType::Directory) => Err(FsError::IsADirectory),
            (FileType::Directory, FileType::File) => Err(FsError::NotADirectory),
            _ => fs.delete(&path),
        }
    });
    frame.rax = match result {
        Ok(Ok(())) => 0,
        Ok(Err(error)) => failure(fs_error_code(error)),
        Err(_) => failure(error::NOT_MOUNTED),
    };
}

/// `rename(from, from_length, to, to_length)`: rename or move an object.
fn rename(frame: &mut InterruptFrame) {
    let from = match read_text(frame.rdi, frame.rsi) {
        Ok(from) => from,
        Err(code) => {
            frame.rax = failure(code);
            return;
        }
    };
    let to = match read_text(frame.rdx, frame.rcx) {
        Ok(to) => to,
        Err(code) => {
            frame.rax = failure(code);
            return;
        }
    };
    let result = storage::with_filesystem(|fs| fs.rename(&from, &to));
    frame.rax = match result {
        Ok(Ok(())) => 0,
        Ok(Err(error)) => failure(fs_error_code(error)),
        Err(_) => failure(error::NOT_MOUNTED),
    };
}

/// `chmod(path, length, permissions)`: change the permissions of an object.
///
/// Only the owner of the object, and the owner of the machine, may do it.
fn chmod(frame: &mut InterruptFrame) {
    let Some(path) = text_argument(frame, "chmod") else {
        return;
    };
    let permissions = permissions_of(frame.rdx);
    let result = storage::with_filesystem(|fs| fs.set_permissions(&path, permissions));
    frame.rax = match result {
        Ok(Ok(())) => 0,
        Ok(Err(error)) => failure(fs_error_code(error)),
        Err(_) => failure(error::NOT_MOUNTED),
    };
}

/// `chown(path, length, uid, gid)`: give an object to another user.
///
/// Only the owner of the machine may do it. A group of zero means the group
/// of the user.
fn chown(frame: &mut InterruptFrame) {
    let Some(path) = text_argument(frame, "chown") else {
        return;
    };
    if !is_root() {
        frame.rax = failure(error::PERMISSION_DENIED);
        return;
    }
    let uid = frame.rdx;
    let gid = if frame.rcx == 0 { frame.rdx } else { frame.rcx };
    if uid > u32::MAX as u64 || gid > u32::MAX as u64 {
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    let result =
        storage::with_filesystem(|fs| fs.set_owner(&path, uid as u32, gid as u32));
    frame.rax = match result {
        Ok(Ok(())) => 0,
        Ok(Err(error)) => failure(fs_error_code(error)),
        Err(_) => failure(error::NOT_MOUNTED),
    };
}

/// `truncate(path, length, size)`: cut a file, or grow it with zeros.
fn truncate(frame: &mut InterruptFrame) {
    let Some(path) = text_argument(frame, "truncate") else {
        return;
    };
    let size = frame.rdx;
    let flags = OpenFlags {
        write: true,
        ..OpenFlags::write()
    };
    let result = storage::with_filesystem(|fs| match fs.open(&path, flags) {
        Ok(handle) => {
            let result = fs.truncate(handle, size);
            let _ = fs.close(handle);
            result
        }
        Err(error) => Err(error),
    });
    frame.rax = match result {
        Ok(Ok(())) => 0,
        Ok(Err(error)) => failure(fs_error_code(error)),
        Err(_) => failure(error::NOT_MOUNTED),
    };
}

/// `dup(fd)`: duplicate a descriptor. The two descriptors share the
/// position in the file.
fn dup(frame: &mut InterruptFrame) {
    let fd = frame.rdi;
    let Some(pid) = process::current_process() else {
        frame.rax = failure(error::UNSUPPORTED);
        return;
    };
    let Some(slot) = process::fd_slot(pid, fd) else {
        frame.rax = failure(error::BAD_FILE_DESCRIPTOR);
        return;
    };
    let result = match slot {
        crate::process::process::FdSlot::Console => process::install_console_fd(pid)
            .map_err(|_| error::TOO_MANY_OPEN_FILES),
        crate::process::process::FdSlot::File(handle) => {
            let duplicated = match storage::with_filesystem(|fs| {
                fs.duplicate(FileHandle(handle))
            }) {
                Ok(Ok(handle)) => handle,
                Ok(Err(error)) => {
                    frame.rax = failure(fs_error_code(error));
                    return;
                }
                Err(_) => {
                    frame.rax = failure(error::NOT_MOUNTED);
                    return;
                }
            };
            match process::install_fd(pid, duplicated.raw()) {
                Ok(new_fd) => Ok(new_fd),
                Err(_) => {
                    close_untracked_handle(duplicated);
                    Err(error::TOO_MANY_OPEN_FILES)
                }
            }
        }
        crate::process::process::FdSlot::Closed => Err(error::BAD_FILE_DESCRIPTOR),
    };
    frame.rax = match result {
        Ok(fd) => fd,
        Err(code) => failure(code),
    };
}

/// `dup2(fd, new_fd)`: make `new_fd` stand for what `fd` stands for.
///
/// The descriptor is how the shell redirects the output of a program.
fn dup2(frame: &mut InterruptFrame) {
    let fd = frame.rdi;
    let new_fd = frame.rsi;
    let Some(pid) = process::current_process() else {
        frame.rax = failure(error::UNSUPPORTED);
        return;
    };
    if new_fd >= MAX_FDS as u64 {
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    let Some(slot) = process::fd_slot(pid, fd) else {
        frame.rax = failure(error::BAD_FILE_DESCRIPTOR);
        return;
    };
    if fd == new_fd {
        frame.rax = new_fd;
        return;
    }
    let result = match slot {
        crate::process::process::FdSlot::Console => process::set_fd(
            pid,
            new_fd,
            crate::process::process::FdSlot::Console,
            None,
        )
        .map(|change| {
            close_released(&change);
            new_fd
        })
        .map_err(fd_error_code),
        crate::process::process::FdSlot::File(handle) => {
            let duplicated = match storage::with_filesystem(|fs| {
                fs.duplicate(FileHandle(handle))
            }) {
                Ok(Ok(handle)) => handle,
                Ok(Err(error)) => {
                    frame.rax = failure(fs_error_code(error));
                    return;
                }
                Err(_) => {
                    frame.rax = failure(error::NOT_MOUNTED);
                    return;
                }
            };
            let result = process::set_fd(
                pid,
                new_fd,
                crate::process::process::FdSlot::File(duplicated.raw()),
                Some(duplicated.raw()),
            );
            match result {
                Ok(change) => {
                    close_released(&change);
                    Ok(new_fd)
                }
                Err(error) => {
                    close_untracked_handle(duplicated);
                    Err(fd_error_code(error))
                }
            }
        }
        crate::process::process::FdSlot::Closed => Err(error::BAD_FILE_DESCRIPTOR),
    };
    frame.rax = match result {
        Ok(fd) => fd,
        Err(code) => failure(code),
    };
}

/// `kill(pid)`: stop a process.
///
/// The owner of the machine may stop any process; a user may stop the
/// processes that have its identity. A process cannot stop itself.
fn kill(frame: &mut InterruptFrame) {
    let target = crate::process::process::ProcessId(frame.rdi);
    let Some(caller) = process::current_process() else {
        frame.rax = failure(error::UNSUPPORTED);
        return;
    };
    if target == caller {
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    let Some(victim) = process::find(target) else {
        frame.rax = failure(error::NOT_FOUND);
        return;
    };
    let root = is_root();
    if !root && process::current_identity().is_none_or(|(uid, _)| uid != victim.security.uid) {
        frame.rax = failure(error::PERMISSION_DENIED);
        return;
    }
    if matches!(
        victim.state,
        process::ProcessState::Exited | process::ProcessState::Faulted | process::ProcessState::Reaped
    ) {
        frame.rax = failure(error::NOT_FOUND);
        return;
    }
    unsafe {
        serial::write_str("Elvaris kernel: process: killed: pid=");
        serial::write_fmt(core::format_args!("{} name={}\r\n", target.0, victim.name));
    }
    process::terminate(target, ExitStatus::Killed);
    frame.rax = 0;
}

/// `dmesg(buffer, length)`: copy the newest bytes of the log of the kernel
/// into the buffer of the program.
fn dmesg(frame: &mut InterruptFrame) {
    let buffer = frame.rdi;
    let length = frame.rsi;
    if length == 0 || length > MAX_WRITE_LENGTH {
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    if let Err(error) = pointer::validate_access(buffer, length, true) {
        report_pointer("dmesg", error);
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    // SAFETY: the pages of the buffer are mapped and writable, and the
    // number of bytes that are written is the length of the buffer.
    let bytes = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, length as usize) };
    let count = serial::read_log(bytes);
    frame.rax = count as u64;
}

/// `proc_list(buffer, length)`: write the processes of the machine.
///
/// Every record is 64 bytes: the identifier of the process, the identifier
/// of its parent, the identifier of its user, its state, the length of its
/// name and the name (at most 31 bytes).
fn proc_list(frame: &mut InterruptFrame) {
    const RECORD: u64 = 64;
    const NAME_MAX: usize = 31;
    let buffer = frame.rdi;
    let length = frame.rsi;
    if length == 0 || length > MAX_WRITE_LENGTH {
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    if let Err(error) = pointer::validate_access(buffer, length, true) {
        report_pointer("proc_list", error);
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    let processes = match process::current_process() {
        Some(caller) => match process::inspect_all_for(caller) {
            Ok(processes) => processes,
            Err(_) => {
                frame.rax = failure(error::NOT_FOUND);
                return;
            }
        },
        None => process::inspect_all(),
    };
    // SAFETY: the pages of the buffer are mapped and writable, and the
    // number of bytes that are written never exceeds the length.
    let bytes = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, length as usize) };
    let mut written = 0usize;
    for process in processes.iter() {
        if written + RECORD as usize > bytes.len() {
            break;
        }
        let record = &mut bytes[written..written + RECORD as usize];
        record.fill(0);
        let name = process.name.as_bytes();
        let name_length = name.len().min(NAME_MAX);
        record[0..8].copy_from_slice(&process.pid.to_le_bytes());
        record[8..16].copy_from_slice(&process.parent.unwrap_or(0).to_le_bytes());
        record[16..24].copy_from_slice(&process.uid.to_le_bytes());
        record[24..32].copy_from_slice(&state_code(process.state).to_le_bytes());
        record[32] = name_length as u8;
        record[33..33 + name_length].copy_from_slice(&name[..name_length]);
        written += RECORD as usize;
    }
    frame.rax = written as u64;
}

/// The number of the state of a process, as `proc_list` reports it.
fn state_code(state: &str) -> u64 {
    match state {
        "created" => 0,
        "runnable" => 1,
        "running" => 2,
        "waiting" => 3,
        "exited" => 4,
        "faulted" => 5,
        "reaped" => 6,
        _ => 7,
    }
}

/// `memory_info(buffer, length)`: write the number of frames of the
/// machine: the total, the used and the free ones, as three numbers of 64
/// bits.
fn memory_info(frame: &mut InterruptFrame) {
    const SIZE: u64 = 24;
    let buffer = frame.rdi;
    let length = frame.rsi;
    if length < SIZE || length > MAX_WRITE_LENGTH {
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    if let Err(error) = pointer::validate_access(buffer, SIZE, true) {
        report_pointer("memory_info", error);
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    // SAFETY: the pages of the buffer are mapped and writable, and the
    // buffer holds at least the record.
    let bytes = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, SIZE as usize) };
    bytes[0..8].copy_from_slice(&sysinfo::total_frames().to_le_bytes());
    bytes[8..16].copy_from_slice(&sysinfo::used_frames().to_le_bytes());
    bytes[16..24].copy_from_slice(&sysinfo::free_frames().to_le_bytes());
    frame.rax = 0;
}

/// `sync()`: write the files of the machine back to their medium.
fn sync(frame: &mut InterruptFrame) {
    frame.rax = match storage::sync() {
        Ok(()) => 0,
        Err(error) => failure(fs_error_code(error)),
    };
}

/// `umount(path, length)`: write the files back and detach the data disk.
///
/// Only the owner of the machine may do it.
fn umount(frame: &mut InterruptFrame) {
    let Some(path) = text_argument(frame, "umount") else {
        return;
    };
    if !is_root() {
        frame.rax = failure(error::PERMISSION_DENIED);
        return;
    }
    if path != "/" && path != "data" && path != "/data" {
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    if process::open_handles_of_current().is_some_and(|count| count > 0) {
        frame.rax = failure(error::BUSY);
        return;
    }
    frame.rax = match storage::unmount_root() {
        Ok(()) => 0,
        Err(error) => failure(fs_error_code(error)),
    };
}

/// `mount(path, length)`: mount the data disk on the root.
///
/// Only the owner of the machine may do it.
fn mount(frame: &mut InterruptFrame) {
    let Some(path) = text_argument(frame, "mount") else {
        return;
    };
    if !is_root() {
        frame.rax = failure(error::PERMISSION_DENIED);
        return;
    }
    if path != "/" && path != "data" && path != "/data" {
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    if process::open_handles_of_current().is_some_and(|count| count > 0) {
        frame.rax = failure(error::BUSY);
        return;
    }
    frame.rax = match storage::mount_root() {
        Ok(()) => 0,
        Err(error) => failure(fs_error_code(error)),
    };
}

/// `mkfs()`: format the data disk and mount the root on it.
///
/// The old files of the disk are discarded. Only the owner of the machine
/// may do it.
fn mkfs(frame: &mut InterruptFrame) {
    if !is_root() {
        frame.rax = failure(error::PERMISSION_DENIED);
        return;
    }
    if process::open_handles_of_current().is_some_and(|count| count > 0) {
        frame.rax = failure(error::BUSY);
        return;
    }
    let now = crate::cpu::timer::timer_ticks();
    frame.rax = match storage::format_root(now) {
        Ok(()) => 0,
        Err(error) => failure(fs_error_code(error)),
    };
}

/// `setuid(uid, gid)`: give the running program another identity.
///
/// Only the owner of the machine may do it, and a program that gave up its
/// identity cannot get it back.
fn setuid(frame: &mut InterruptFrame) {
    let uid = frame.rdi;
    let gid = if frame.rsi == 0 { frame.rdi } else { frame.rsi };
    let Some(pid) = process::current_process() else {
        frame.rax = failure(error::UNSUPPORTED);
        return;
    };
    if !is_root() {
        frame.rax = failure(error::PERMISSION_DENIED);
        return;
    }
    if uid > u32::MAX as u64 || gid > u32::MAX as u64 {
        frame.rax = failure(error::INVALID_ARGUMENT);
        return;
    }
    if !process::set_identity(pid, uid, gid) {
        frame.rax = failure(error::NOT_FOUND);
        return;
    }
    frame.rax = 0;
}

/// Whether the program that is running now is the owner of the machine.
fn is_root() -> bool {
    process::current_identity().map_or(true, |(uid, _)| uid == crate::security::ROOT_UID)
}

/// The permissions of a mode: read (1), write (2) and execute (4), for
/// the user that calls.
fn permissions_of(mode: u64) -> crate::fs::Permissions {
    if mode & !0x7 != 0 {
        return crate::fs::Permissions::owner_only();
    }
    crate::fs::Permissions {
        owner: current_owner(),
        read: mode & 1 != 0,
        write: mode & 2 != 0,
        execute: mode & 4 != 0,
        world_read: false,
        world_write: false,
        world_execute: false,
    }
}

/// The owner of the objects that the program that runs now creates.
fn current_owner() -> crate::fs::Owner {
    match process::current_identity() {
        Some((0, _)) | None => crate::fs::Owner::System,
        Some((uid, _)) => crate::fs::Owner::User(uid),
    }
}

/// Read the path that a call takes as its first two arguments.
fn text_argument(frame: &mut InterruptFrame, call: &'static str) -> Option<alloc::string::String> {
    match read_text(frame.rdi, frame.rsi) {
        Ok(text) => {
            if text.is_empty() {
                frame.rax = failure(error::INVALID_ARGUMENT);
                return None;
            }
            let _ = call;
            Some(text)
        }
        Err(code) => {
            frame.rax = failure(code);
            None
        }
    }
}

/// Close the handles that a change of a descriptor released.
fn close_released(change: &process::FdChange) {
    for handle in change.handles() {
        close_untracked_handle(FileHandle(*handle));
    }
}

/// The error a change of a descriptor reports.
fn fd_error_code(error: process::FdError) -> u64 {
    match error {
        process::FdError::ProcessNotFound => error::NOT_FOUND,
        process::FdError::InvalidDescriptor => error::BAD_FILE_DESCRIPTOR,
        process::FdError::HandleLimit => error::TOO_MANY_OPEN_FILES,
        process::FdError::DuplicateHandle => error::INVALID_ARGUMENT,
    }
}

/// The number of the error the filesystem reports.
fn fs_error_code(error: FsError) -> u64 {
    match error {
        FsError::NotFound => error::NOT_FOUND,
        FsError::InvalidPath => error::INVALID_ARGUMENT,
        FsError::PermissionDenied => error::PERMISSION_DENIED,
        FsError::IoError => error::IO,
        FsError::AlreadyExists => error::ALREADY_EXISTS,
        FsError::NotADirectory => error::NOT_A_DIRECTORY,
        FsError::IsADirectory => error::IS_A_DIRECTORY,
        FsError::NotEmpty => error::NOT_EMPTY,
        FsError::TooManyOpenFiles => error::TOO_MANY_OPEN_FILES,
        FsError::InvalidArgument => error::INVALID_ARGUMENT,
        FsError::NotMounted => error::NOT_MOUNTED,
        FsError::Unsupported => error::UNSUPPORTED,
        FsError::NotFormatted | FsError::Corrupt => error::IO,
        FsError::ReadOnly => error::PERMISSION_DENIED,
        FsError::Full => error::NO_MEMORY,
    }
}

/// The number of the error the loader reports.
fn load_error_code(error: LoadError) -> u64 {
    match error {
        LoadError::NotFound => error::NOT_FOUND,
        LoadError::NotAFile => error::INVALID_ARGUMENT,
        LoadError::PermissionDenied => error::PERMISSION_DENIED,
        LoadError::IoError => error::IO,
        LoadError::InvalidImage(_) => error::INVALID_ARGUMENT,
        LoadError::ProgramTooLarge => error::INVALID_ARGUMENT,
        LoadError::ArgumentsTooLarge => error::INVALID_ARGUMENT,
        LoadError::OutOfMemory => error::NO_MEMORY,
        LoadError::CleanupFailed => error::IO,
        LoadError::Mapping(_) => error::IO,
        LoadError::InvalidPath => error::INVALID_ARGUMENT,
    }
}

/// A short description of the error the loader reports.
fn load_error_description(error: LoadError) -> alloc::string::String {
    exec::load_error_description(error)
}

/// The reason a system call was refused, for the diagnostics.
pub fn describe_failure(value: u64) -> &'static str {
    match value {
        error::NOT_FOUND => "the object does not exist",
        error::PERMISSION_DENIED => "the operation is not permitted",
        error::INVALID_ARGUMENT => "the arguments are not valid",
        error::IO => "the medium failed",
        error::ALREADY_EXISTS => "the object exists already",
        error::NOT_A_DIRECTORY => "the path does not name a directory",
        error::NOT_EMPTY => "the directory is not empty",
        error::TOO_MANY_OPEN_FILES => "there is no free file handle left",
        error::NOT_MOUNTED => "the filesystem is not mounted",
        error::UNSUPPORTED => "the operation is not supported",
        error::NO_MEMORY => "the kernel heap is full",
        _ => "the call failed",
    }
}

/// The call that made the kernel refuse a system call.
///
/// The function is the counterpart of [`handle`] for the tests: it reports
/// the call that was refused.
pub fn refused_call(call: &str) -> ! {
    invalid_argument(call, "the call was refused")
}

/// Native API version constants retained as compatibility exports.
pub use super::abi::{ABI_VERSION, NATIVE_API_MAJOR, NATIVE_API_MINOR, NATIVE_API_PATCH};
