//! The programs of the initial userland.
//!
//! The programs are machine code the kernel assembles itself. There is no
//! executable format yet: every program is a block of bytes with a fixed
//! entry convention, and the kernel builds the image of the program out of
//! it.
//!
//! # The programs
//!
//! | Path | Program |
//! |------|---------|
//! | `/bin/orphan-parent` | a parent that ends without waiting for its child |
//! | `/bin/orphan-child` | the orphaned child of the orphan test |
//! | `/bin/scheduler` | a scheduler and active-child wait test |
//! | `/bin/scheduler-child` | the long-running child of the scheduler test |
//! | `/bin/scheduler-fault` | a faulted-child wakeup and reap test |
//! | `/bin/scheduler-fault-child` | the faulting child of the scheduler test |
//!
//! The programs are installed into the filesystem of the machine when the
//! kernel starts, so that the shell finds them like any other program.

// The assembly programs below are kept for the scheduler tests. The
// programs of the userland (the init program, the shell, the utilities) are
// written in Rust and built by `build.rs`.
pub mod orphan;
pub mod scheduler;

use crate::fs::{FileSystem, FsError, MemFs, OpenFlags, Permissions};
use crate::user::image;

include!(concat!(env!("OUT_DIR"), "/programs.rs"));

/// The path of every assembly program of the initial filesystem.
pub const PATHS: [&str; 6] = [
    "/bin/orphan-parent",
    "/bin/orphan-child",
    "/bin/scheduler",
    "/bin/scheduler-child",
    "/bin/scheduler-fault",
    "/bin/scheduler-fault-child",
];

/// The machine code of every assembly program of the initial filesystem.
pub const PAYLOADS: [fn() -> &'static [u8]; 6] = [
    orphan::parent_payload,
    orphan::child_payload,
    scheduler::parent_payload,
    scheduler::child_payload,
    scheduler::fault_parent_payload,
    scheduler::fault_child_payload,
];

/// Install the programs into the filesystem.
///
/// The function creates the file of every program and writes its image into
/// it. The image is the header of the format and the machine code of the
/// program.
pub fn install(fs: &mut MemFs) -> Result<(), FsError> {
    for (path, payload) in PATHS.iter().zip(PAYLOADS.iter()) {
        install_program(fs, path, payload())?;
    }
    for (path, payload) in NATIVE {
        install_program(fs, path, payload)?;
    }
    Ok(())
}

/// Put a program into the filesystem.
///
/// The function writes the image of the program into a file of the
/// filesystem. The program starts at the beginning of the payload, so the
/// offset of the entry point is zero.
pub fn install_program(fs: &mut MemFs, path: &str, payload: &[u8]) -> Result<(), FsError> {
    let image = image::build(payload, 0);
    fs.create_file(path, Permissions::program())?;
    let handle = fs.open(path, OpenFlags::write())?;
    fs.write(handle, &image)?;
    fs.close(handle)?;
    Ok(())
}
