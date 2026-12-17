//! The runtime of the native user programs of Elvaris.
//!
//! A program is a `no_std` Rust program without a standard library. The
//! kernel starts it at `_start`, which the [`program`] macro defines. The
//! macro builds the argument list out of the memory the kernel filled and
//! calls the `user_main` function of the program.
//!
//! # System calls
//!
//! A system call is an `int 0x80` instruction with the number of the call
//! in `rax` and up to four arguments in `rdi`, `rsi`, `rdx` and `rcx`. The
//! kernel returns a result in `rax`; a failure is the two's complement of a
//! positive error number, so the program tells them apart by the sign.
//! This library hides that: every call returns a [`Result`] whose error is
//! the error number.
//!
//! The interface is documented in `docs/native-abi.md` and
//! `docs/file-descriptors.md`.

#![no_std]

use core::fmt::{self, Write};

/// The service manifest parser and the service lifecycle policy of init.
///
/// The file is shared with the kernel (`Kernel/src/service.rs`), which tests
/// it on the host, so the parser the tests exercise is the parser the
/// machine uses.
#[path = "../../Kernel/src/service.rs"]
pub mod service;

/// The parser of the command line of the shell.
///
/// The file is shared with the kernel (`Kernel/src/shell.rs`), which tests
/// it on the host, so the parser the tests exercise is the parser the
/// machine uses.
#[path = "../../Kernel/src/shell.rs"]
pub mod shell;

/// The option parsing and argument checks of the programs.
///
/// The file is shared with the kernel (`Kernel/src/commands.rs`), which
/// tests it on the host.
#[path = "../../Kernel/src/commands.rs"]
pub mod commands;

/// Parse a number written in decimal.
pub use commands::{parse_number, parse_octal};

/// The number of a system call.
pub mod sys {
    pub const WRITE: u64 = 1;
    pub const EXIT: u64 = 2;
    pub const OPEN: u64 = 3;
    pub const READ: u64 = 4;
    pub const GETDENTS: u64 = 5;
    pub const CLOSE: u64 = 6;
    pub const STAT: u64 = 7;
    pub const EXEC: u64 = 8;
    pub const MEMINFO: u64 = 9;
    pub const PROCS: u64 = 10;
    pub const SHUTDOWN: u64 = 11;
    pub const REBOOT: u64 = 12;
    pub const FORMAT_NUMBER: u64 = 13;
    pub const WAIT: u64 = 14;
    pub const GET_PID: u64 = 15;
    pub const GET_PPID: u64 = 16;
    pub const GET_UID: u64 = 17;
    pub const GET_GID: u64 = 18;
    pub const SPAWN: u64 = 19;
    pub const ABI_VERSION: u64 = 20;
    pub const SEEK: u64 = 21;
    pub const MKDIR: u64 = 22;
    pub const UNLINK: u64 = 23;
    pub const RMDIR: u64 = 24;
    pub const RENAME: u64 = 25;
    pub const CHMOD: u64 = 26;
    pub const CHOWN: u64 = 27;
    pub const DUP: u64 = 28;
    pub const DUP2: u64 = 29;
    pub const KILL: u64 = 30;
    pub const DMESG: u64 = 31;
    pub const PROC_LIST: u64 = 32;
    pub const MEMORY_INFO: u64 = 33;
    pub const TRUNCATE: u64 = 34;
    pub const UMOUNT: u64 = 35;
    pub const MOUNT: u64 = 36;
    pub const SYNC: u64 = 37;
    pub const MKFS: u64 = 38;
    pub const SETUID: u64 = 39;
    pub const WAIT_STATUS: u64 = 40;
    pub const SPAWN_STDIO: u64 = 41;
}

/// The error numbers of the kernel.
pub mod errno {
    pub const NOT_FOUND: u64 = 1;
    pub const PERMISSION_DENIED: u64 = 2;
    pub const INVALID_ARGUMENT: u64 = 3;
    pub const IO: u64 = 4;
    pub const ALREADY_EXISTS: u64 = 5;
    pub const NOT_A_DIRECTORY: u64 = 6;
    pub const NOT_EMPTY: u64 = 7;
    pub const TOO_MANY_OPEN_FILES: u64 = 8;
    pub const NOT_MOUNTED: u64 = 9;
    pub const UNSUPPORTED: u64 = 10;
    pub const NO_MEMORY: u64 = 11;
    pub const BUSY: u64 = 12;
    pub const IS_A_DIRECTORY: u64 = 13;
    pub const KILLED: u64 = 14;
    pub const BAD_FILE_DESCRIPTOR: u64 = 15;

    /// The text of an error number.
    pub fn text(code: u64) -> &'static str {
        match code {
            NOT_FOUND => "no such file or directory",
            PERMISSION_DENIED => "permission denied",
            INVALID_ARGUMENT => "invalid argument",
            IO => "input/output error",
            ALREADY_EXISTS => "file exists",
            NOT_A_DIRECTORY => "not a directory",
            NOT_EMPTY => "directory not empty",
            TOO_MANY_OPEN_FILES => "too many open files",
            NOT_MOUNTED => "the filesystem is not mounted",
            UNSUPPORTED => "operation not supported",
            NO_MEMORY => "out of memory",
            BUSY => "the resource is busy",
            IS_A_DIRECTORY => "is a directory",
            KILLED => "terminated",
            BAD_FILE_DESCRIPTOR => "bad file descriptor",
            _ => "unknown error",
        }
    }
}

/// The result of a system call.
pub type Result<T> = core::result::Result<T, u64>;

/// The descriptors the kernel gives every program.
pub const STDIN: u64 = 0;
pub const STDOUT: u64 = 1;
pub const STDERR: u64 = 2;

/// The open flags of [`open`].
pub mod flags {
    pub const READ: u64 = 0x1;
    pub const WRITE: u64 = 0x2;
    pub const CREATE: u64 = 0x4;
    pub const TRUNCATE: u64 = 0x8;
    pub const APPEND: u64 = 0x10;
    pub const EXCLUSIVE: u64 = 0x20;
}

/// The longest path this library builds.
pub const PATH_MAX: usize = 256;

/// The longest line a program reads from the console.
pub const LINE_MAX: usize = 256;

unsafe fn syscall4(number: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
    let result: u64;
    unsafe {
        core::arch::asm!(
            "int 0x80",
            inlateout("rax") number => result,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            in("rcx") d,
            options(nostack)
        );
    }
    result
}

/// Decode the result of a system call: a value or an error number.
fn decode(value: u64) -> Result<u64> {
    // The kernel returns -n for the error number n. Only small negative
    // numbers are errors.
    let code = value.wrapping_neg();
    if value >= u64::MAX - 64 && code != 0 {
        Err(code)
    } else {
        Ok(value)
    }
}

fn syscall(number: u64, a: u64, b: u64, c: u64, d: u64) -> Result<u64> {
    decode(unsafe { syscall4(number, a, b, c, d) })
}

// ---------------------------------------------------------------- output

/// A writer that sends its bytes to a descriptor.
pub struct Out {
    pub fd: u64,
}

impl Write for Out {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let mut offset = 0;
        while offset < text.len() {
            let end = (offset + 256).min(text.len());
            // Do not split a multi-byte character.
            let mut end = end;
            while end < text.len() && !text.is_char_boundary(end) {
                end -= 1;
            }
            match write(self.fd, &text.as_bytes()[offset..end]) {
                Ok(_) => offset = end,
                Err(_) => return Err(fmt::Error),
            }
        }
        Ok(())
    }
}

/// A line of text that a macro writes with one system call, so that the
/// output of a program does not interleave with the output of the kernel.
pub struct Line {
    fd: u64,
    bytes: [u8; 512],
    length: usize,
}

impl Line {
    pub const fn new(fd: u64) -> Self {
        Line { fd, bytes: [0; 512], length: 0 }
    }

    /// The text of the line (up to the newline that `println!` added).
    pub fn text(&self) -> &[u8] {
        &self.bytes[..self.length]
    }

    /// Write the line with one call and forget it.
    pub fn flush(&mut self) {
        let _ = write(self.fd, &self.bytes[..self.length]);
        self.length = 0;
    }
}

impl fmt::Write for Line {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let end = self.length + text.len();
        if end > self.bytes.len() {
            return Err(fmt::Error);
        }
        self.bytes[self.length..end].copy_from_slice(text.as_bytes());
        self.length = end;
        Ok(())
    }
}

/// Write to the standard output.
#[macro_export]
macro_rules! print {
    ($($argument:tt)*) => {
        {
            let mut line = $crate::Line::new($crate::STDOUT);
            let _ = core::fmt::Write::write_fmt(&mut line, format_args!($($argument)*));
            line.flush();
        }
    };
}

/// Write to the standard output, with a newline.
#[macro_export]
macro_rules! println {
    () => { $crate::print!("\n") };
    ($($argument:tt)*) => {
        {
            let mut line = $crate::Line::new($crate::STDOUT);
            let _ = core::fmt::Write::write_fmt(&mut line, format_args!($($argument)*));
            let _ = core::fmt::Write::write_str(&mut line, "\n");
            line.flush();
        }
    };
}

/// Write to the standard error.
#[macro_export]
macro_rules! eprintln {
    () => { $crate::eprint!("\n") };
    ($($argument:tt)*) => {
        {
            let mut line = $crate::Line::new($crate::STDERR);
            let _ = core::fmt::Write::write_fmt(&mut line, format_args!($($argument)*));
            let _ = core::fmt::Write::write_str(&mut line, "\n");
            line.flush();
        }
    };
}

/// Write to the standard error without a newline.
#[macro_export]
macro_rules! eprint {
    ($($argument:tt)*) => {
        {
            let mut line = $crate::Line::new($crate::STDERR);
            let _ = core::fmt::Write::write_fmt(&mut line, format_args!($($argument)*));
            line.flush();
        }
    };
}

/// Write a message of a failed system call to the standard error.
#[macro_export]
macro_rules! fail {
    ($program:literal, $what:literal, $error:expr) => {{
        let error: u64 = $error;
        $crate::eprintln!("{}: {}: {}", $program, $what, $crate::errno::text(error));
        error as i32
    }};
}

/// Print the exit code of a failed system call as an error code: 1.
#[macro_export]
macro_rules! failed {
    ($program:literal, $what:literal, $error:expr) => {{
        let error: u64 = $error;
        $crate::eprintln!("{}: {}: {}", $program, $what, $crate::errno::text(error));
        1i32
    }};
}

// ------------------------------------------------------------ system calls

pub fn write(fd: u64, bytes: &[u8]) -> Result<usize> {
    Ok(syscall(sys::WRITE, fd, bytes.as_ptr() as u64, bytes.len() as u64, 0)? as usize)
}

/// Read up to `bytes.len()` bytes. Reading the console (descriptor zero)
/// returns one line, without its newline, or zero for an empty line.
pub fn read(fd: u64, bytes: &mut [u8]) -> Result<usize> {
    Ok(syscall(sys::READ, fd, bytes.as_mut_ptr() as u64, bytes.len() as u64, 0)? as usize)
}

pub fn open(path: &str, flags: u64) -> Result<u64> {
    syscall(sys::OPEN, path.as_ptr() as u64, path.len() as u64, flags, 0)
}

pub fn close(fd: u64) -> Result<()> {
    syscall(sys::CLOSE, fd, 0, 0, 0).map(|_| ())
}

/// Move the position of a descriptor. `whence`: 0 start, 1 current, 2 end.
pub fn seek(fd: u64, offset: i64, whence: u64) -> Result<u64> {
    syscall(sys::SEEK, fd, offset as u64, whence, 0)
}

pub fn truncate(path: &str, length: u64) -> Result<()> {
    syscall(sys::TRUNCATE, path.as_ptr() as u64, path.len() as u64, length, 0).map(|_| ())
}

pub fn dup(fd: u64) -> Result<u64> {
    syscall(sys::DUP, fd, 0, 0, 0)
}

pub fn dup2(fd: u64, new_fd: u64) -> Result<u64> {
    syscall(sys::DUP2, fd, new_fd, 0, 0)
}

/// Read the names of the entries of a directory.
///
/// Every record is one byte of kind (`d` or `f`), one byte of name length
/// and the name. Returns the number of bytes written.
pub fn getdents(path: &str, bytes: &mut [u8]) -> Result<usize> {
    Ok(syscall(sys::GETDENTS, path.as_ptr() as u64, path.len() as u64, bytes.as_mut_ptr() as u64, bytes.len() as u64)? as usize)
}

/// The metadata of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    pub kind: u64,
    pub size: u64,
    pub owner: u64,
    pub permissions: u64,
}

impl Stat {
    pub fn is_directory(&self) -> bool {
        self.kind == 1
    }
    pub fn is_file(&self) -> bool {
        self.kind == 0
    }
}

pub fn stat(path: &str) -> Result<Stat> {
    let mut buffer = [0u8; 32];
    syscall(sys::STAT, path.as_ptr() as u64, path.len() as u64, buffer.as_mut_ptr() as u64, buffer.len() as u64)?;
    Ok(Stat {
        kind: u64::from_le_bytes(buffer[0..8].try_into().unwrap()),
        size: u64::from_le_bytes(buffer[8..16].try_into().unwrap()),
        owner: u64::from_le_bytes(buffer[16..24].try_into().unwrap()),
        permissions: u64::from_le_bytes(buffer[24..32].try_into().unwrap()),
    })
}

pub fn mkdir(path: &str, permissions: u64) -> Result<()> {
    syscall(sys::MKDIR, path.as_ptr() as u64, path.len() as u64, permissions, 0).map(|_| ())
}

pub fn unlink(path: &str) -> Result<()> {
    syscall(sys::UNLINK, path.as_ptr() as u64, path.len() as u64, 0, 0).map(|_| ())
}

pub fn rmdir(path: &str) -> Result<()> {
    syscall(sys::RMDIR, path.as_ptr() as u64, path.len() as u64, 0, 0).map(|_| ())
}

pub fn rename(from: &str, to: &str) -> Result<()> {
    syscall(
        sys::RENAME,
        from.as_ptr() as u64,
        from.len() as u64,
        to.as_ptr() as u64,
        to.len() as u64,
    )
    .map(|_| ())
}

/// `permissions` is a combination of read (1), write (2) and execute (4).
pub fn chmod(path: &str, permissions: u64) -> Result<()> {
    syscall(sys::CHMOD, path.as_ptr() as u64, path.len() as u64, permissions, 0).map(|_| ())
}

/// Give a file to another user. A group of zero means the group of the
/// user.
pub fn chown(path: &str, uid: u64, gid: u64) -> Result<()> {
    syscall(sys::CHOWN, path.as_ptr() as u64, path.len() as u64, uid, gid).map(|_| ())
}

/// Ask the kernel to print the process table on the serial console.
pub fn procs() -> Result<()> {
    syscall(sys::PROCS, 0, 0, 0, 0).map(|_| ())
}

pub fn getpid() -> u64 {
    syscall(sys::GET_PID, 0, 0, 0, 0).unwrap_or(0)
}

pub fn getppid() -> u64 {
    syscall(sys::GET_PPID, 0, 0, 0, 0).unwrap_or(0)
}

pub fn getuid() -> u64 {
    syscall(sys::GET_UID, 0, 0, 0, 0).unwrap_or(0)
}

pub fn getgid() -> u64 {
    syscall(sys::GET_GID, 0, 0, 0, 0).unwrap_or(0)
}

/// Start a program and return the process identifier of the child. The
/// child gets the arguments in the order of `arguments`.
pub fn spawn(path: &str, arguments: &str) -> Result<u64> {
    syscall(sys::SPAWN, path.as_ptr() as u64, path.len() as u64, arguments.as_ptr() as u64, arguments.len() as u64)
}

/// The descriptor of [`spawn_stdio`] that keeps the console.
pub const KEEP_CONSOLE: u64 = u64::MAX;

/// Start a program whose standard descriptors 0, 1 and 2 are `standard`
/// (or the console for [`KEEP_CONSOLE`]), and return the process
/// identifier of the child. The descriptors are the descriptors of the
/// caller; the child gets its own handles of the same files.
pub fn spawn_stdio(path: &str, arguments: &str, standard: [u64; 3]) -> Result<u64> {
    let mut record = [0u8; 24];
    for (index, value) in standard.iter().enumerate() {
        record[index * 8..index * 8 + 8].copy_from_slice(&value.to_le_bytes());
    }
    let result: u64;
    unsafe {
        core::arch::asm!(
            "int 0x80",
            inlateout("rax") sys::SPAWN_STDIO => result,
            in("rdi") path.as_ptr(),
            in("rsi") path.len(),
            in("rdx") arguments.as_ptr(),
            in("rcx") arguments.len(),
            in("r8") record.as_ptr(),
            options(nostack)
        );
    }
    decode(result)
}

/// Start a program, wait for it and return its exit code.
pub fn run(path: &str, arguments: &str) -> Result<i32> {
    let pid = spawn(path, arguments)?;
    wait_pid(pid)
}

/// Wait for a child. A pid of zero waits for any child.
pub fn wait_pid(pid: u64) -> Result<i32> {
    Ok(syscall(sys::WAIT, pid, 0, 0, 0)? as i32)
}

/// Wait for a child and learn which child exited. A pid of zero waits for
/// any child. Returns the pid of the child and its exit status, with the
/// meaning of [`wait_pid`].
pub fn wait_status(pid: u64) -> Result<(u64, i64)> {
    let mut record = [0u8; 16];
    syscall(sys::WAIT_STATUS, pid, record.as_mut_ptr() as u64, record.len() as u64, 0)?;
    let child = u64::from_le_bytes(record[0..8].try_into().unwrap());
    let status = i64::from_le_bytes(record[8..16].try_into().unwrap());
    Ok((child, status))
}

/// Request the termination of a process. The process is stopped at its
/// next system call.
pub fn kill(pid: u64) -> Result<()> {
    syscall(sys::KILL, pid, 0, 0, 0).map(|_| ())
}

pub fn dmesg(bytes: &mut [u8]) -> Result<usize> {
    Ok(syscall(sys::DMESG, bytes.as_mut_ptr() as u64, bytes.len() as u64, 0, 0)? as usize)
}

/// One process of the process list.
#[derive(Debug, Clone, Copy)]
pub struct Process {
    pub pid: u64,
    pub ppid: u64,
    pub uid: u64,
    pub state: u64,
    pub name_len: usize,
    pub name: [u8; 31],
}

impl Process {
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("?")
    }
    pub fn state_name(&self) -> &'static str {
        match self.state {
            0 => "created",
            1 => "runnable",
            2 => "running",
            3 => "waiting",
            4 => "exited",
            5 => "faulted",
            6 => "reaped",
            _ => "unknown",
        }
    }
}

/// Read the process list. Returns the number of records.
pub fn proc_list(list: &mut [Process]) -> Result<usize> {
    let mut buffer = [0u8; 64 * 16];
    let length = buffer.len().min(list.len() * 64);
    let count = syscall(sys::PROC_LIST, buffer.as_mut_ptr() as u64, length as u64, 0, 0)? as usize;
    let count = count / 64;
    for index in 0..count {
        let record = &buffer[index * 64..index * 64 + 64];
        let read = |offset: usize| u64::from_le_bytes(record[offset..offset + 8].try_into().unwrap());
        let name_len = (record[32] as usize).min(31);
        let mut name = [0u8; 31];
        name[..name_len].copy_from_slice(&record[33..33 + name_len]);
        list[index] = Process {
            pid: read(0),
            ppid: read(8),
            uid: read(16),
            state: read(24),
            name_len,
            name,
        };
    }
    Ok(count)
}

/// The memory of the machine, in frames of four kilobytes.
#[derive(Debug, Clone, Copy, Default)]
pub struct MemoryInfo {
    pub total: u64,
    pub used: u64,
    pub free: u64,
}

pub fn memory_info() -> Result<MemoryInfo> {
    let mut buffer = [0u8; 24];
    syscall(sys::MEMORY_INFO, buffer.as_mut_ptr() as u64, buffer.len() as u64, 0, 0)?;
    Ok(MemoryInfo {
        total: u64::from_le_bytes(buffer[0..8].try_into().unwrap()),
        used: u64::from_le_bytes(buffer[8..16].try_into().unwrap()),
        free: u64::from_le_bytes(buffer[16..24].try_into().unwrap()),
    })
}

/// Write the filesystem back into its disk.
pub fn sync() -> Result<()> {
    syscall(sys::SYNC, 0, 0, 0, 0).map(|_| ())
}

/// Format the data disk and mount the root on it. The old files of the
/// disk are lost. Only the owner of the machine may do it.
pub fn mkfs() -> Result<()> {
    syscall(sys::MKFS, 0, 0, 0, 0).map(|_| ())
}

/// Give the running program another identity. Only the owner of the
/// machine may do it. A group of zero means the group of the user.
pub fn setuid(uid: u64, gid: u64) -> Result<()> {
    syscall(sys::SETUID, uid, gid, 0, 0).map(|_| ())
}

/// Mount the data disk on the root again. Only the owner of the machine
/// may do it.
pub fn mount(path: &str) -> Result<()> {
    syscall(sys::MOUNT, path.as_ptr() as u64, path.len() as u64, 0, 0).map(|_| ())
}

/// Write the files back and detach the data disk. Only the owner of the
/// machine may do it.
pub fn umount(path: &str) -> Result<()> {
    syscall(sys::UMOUNT, path.as_ptr() as u64, path.len() as u64, 0, 0).map(|_| ())
}

pub fn shutdown() -> Result<()> {
    syscall(sys::SHUTDOWN, 0, 0, 0, 0).map(|_| ())
}

pub fn reboot() -> Result<()> {
    syscall(sys::REBOOT, 0, 0, 0, 0).map(|_| ())
}

/// End the program with an exit code.
pub fn exit(code: i32) -> ! {
    unsafe {
        syscall4(sys::EXIT, code as u64, 0, 0, 0);
    }
    loop {
        core::hint::spin_loop();
    }
}

/// Read one line from the console into `buffer`. The newline is not part
/// of the line. Returns the length of the line.
pub fn read_line(buffer: &mut [u8]) -> Result<usize> {
    let length = buffer.len().min(LINE_MAX);
    read(STDIN, &mut buffer[..length])
}

// -------------------------------------------------------------- paths

/// The current directory of the program, as an absolute path.
pub struct Cwd {
    bytes: [u8; PATH_MAX],
    length: usize,
}

static mut CURRENT_DIRECTORY: Cwd = Cwd { bytes: [0; PATH_MAX], length: 1 };

/// The current directory.
pub fn cwd() -> &'static str {
    unsafe {
        let cwd = &*core::ptr::addr_of!(CURRENT_DIRECTORY);
        core::str::from_utf8_unchecked(&cwd.bytes[..cwd.length])
    }
}

/// Change the current directory.
pub fn set_cwd(path: &str) -> Result<()> {
    let normalized = normalize(path)?;
    stat(normalized.as_str())?;
    unsafe {
        let cwd = &mut *core::ptr::addr_of_mut!(CURRENT_DIRECTORY);
        cwd.bytes[..normalized.len()].copy_from_slice(normalized.as_bytes());
        cwd.length = normalized.len();
    }
    Ok(())
}

/// Set the current directory at start, from the root.
pub fn init_cwd() {
    unsafe {
        let cwd = &mut *core::ptr::addr_of_mut!(CURRENT_DIRECTORY);
        cwd.bytes[0] = b'/';
        cwd.length = 1;
    }
}

/// A path of at most `PATH_MAX` bytes.
pub struct PathText {
    bytes: [u8; PATH_MAX],
    length: usize,
}

impl PathText {
    pub const fn empty() -> Self {
        PathText { bytes: [0; PATH_MAX], length: 0 }
    }

    pub fn from(text: &str) -> Self {
        let mut path = PathText::empty();
        path.push(text);
        path
    }

    pub fn push(&mut self, text: &str) {
        let count = text.len().min(PATH_MAX - self.length);
        self.bytes[self.length..self.length + count].copy_from_slice(&text.as_bytes()[..count]);
        self.length += count;
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.length]).unwrap_or("")
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }

    pub fn len(&self) -> usize {
        self.length
    }

    pub fn is_empty(&self) -> bool {
        self.length == 0
    }
}

/// Make an absolute, normalized path out of `path`, relative to the current
/// directory when it does not start with a separator. Components `.` and
/// `..` are resolved; the result never ends with a separator unless it is
/// the root.
pub fn normalize(path: &str) -> Result<PathText> {
    let mut out = PathText::empty();
    out.push("/");
    if !path.starts_with('/') {
        let current = cwd();
        out = PathText::empty();
        out.push(current);
    }
    let mut length = out.length;
    for component in path.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                let mut position = length;
                while position > 1 && out.bytes[position - 1] != b'/' {
                    position -= 1;
                }
                if position > 1 {
                    position -= 1;
                }
                length = position.max(1);
            }
            other => {
                let bytes = other.as_bytes();
                if length > 1 && out.bytes[length - 1] != b'/' {
                    if length + 1 + bytes.len() > PATH_MAX {
                        return Err(errno::INVALID_ARGUMENT);
                    }
                    out.bytes[length] = b'/';
                    length += 1;
                }
                if length + bytes.len() > PATH_MAX {
                    return Err(errno::INVALID_ARGUMENT);
                }
                out.bytes[length..length + bytes.len()].copy_from_slice(bytes);
                length += bytes.len();
            }
        }
    }
    out.length = length;
    Ok(out)
}

/// The name of the last component of a path.
pub fn base_name(path: &str) -> &str {
    match path.rfind('/') {
        Some(position) => &path[position + 1..],
        None => path,
    }
}

/// The directory part of a path, without the last component.
pub fn dir_name(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) => "/",
        Some(position) => &path[..position],
        None => ".",
    }
}

/// Copy every byte of `from` to `to`. Returns the number of bytes copied.
pub fn copy_between(from: u64, to: u64) -> Result<u64> {
    let mut buffer = [0u8; 1024];
    let mut total = 0u64;
    loop {
        let count = match read(from, &mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) => return Err(error),
        };
        let mut written = 0;
        while written < count {
            match write(to, &buffer[written..count]) {
                Ok(0) => return Err(errno::IO),
                Ok(n) => written += n,
                Err(error) => return Err(error),
            }
        }
        total += count as u64;
    }
    Ok(total)
}

/// Copy a file. Returns the number of bytes copied.
pub fn copy_file(from: &str, to: &str) -> Result<u64> {
    let from = normalize(from)?;
    let to = normalize(to)?;
    let (from, to) = (from.as_str(), to.as_str());
    let source = open(from, flags::READ)?;
    let destination = match open(to, flags::WRITE | flags::CREATE | flags::TRUNCATE) {
        Ok(fd) => fd,
        Err(error) => {
            let _ = close(source);
            return Err(error);
        }
    };
    let mut buffer = [0u8; 1024];
    let mut total = 0u64;
    loop {
        let count = match read(source, &mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) => {
                let _ = close(source);
                let _ = close(destination);
                return Err(error);
            }
        };
        let mut written = 0;
        while written < count {
            match write(destination, &buffer[written..count]) {
                Ok(0) => {
                    let _ = close(source);
                    let _ = close(destination);
                    return Err(errno::IO);
                }
                Ok(n) => written += n,
                Err(error) => {
                    let _ = close(source);
                    let _ = close(destination);
                    return Err(error);
                }
            }
        }
        total += count as u64;
    }
    let _ = close(source);
    close(destination)?;
    Ok(total)
}

// --------------------------------------------------------------- start

/// Define the entry point of a program.
///
/// The program provides `fn user_main(arguments: &[&str]) -> i32`; the
/// macro makes the program start there and end with the exit code it
/// returns.
#[macro_export]
macro_rules! program {
    () => {
        #[unsafe(link_section = ".text.start")]
        #[unsafe(no_mangle)]
        pub extern "C" fn _start(
            argc: u64,
            argv: *const *const u8,
            _block: u64,
            _block_length: u64,
        ) -> ! {
            let mut arguments: [&str; 32] = [""; 32];
            let count = (argc as usize).min(32);
            for index in 0..count {
                unsafe {
                    let text = *argv.add(index);
                    let mut length = 0usize;
                    while length < 255 && *text.add(length) != 0 {
                        length += 1;
                    }
                    arguments[index] = core::str::from_utf8_unchecked(core::slice::from_raw_parts(text, length));
                }
            }
            $crate::init_cwd();
            // The program sees its arguments without the path it was started
            // with, the way `main(argc, argv)` of a shell tool sees them.
            let code = user_main(&arguments[1.min(count)..count]);
            $crate::exit(code);
        }

        #[panic_handler]
        fn panic(info: &core::panic::PanicInfo) -> ! {
            $crate::eprintln!("panic: {}", info.message());
            $crate::exit(70);
        }
    };
}
