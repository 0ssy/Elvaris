//! `umount`: write the files back and detach the data disk.
//!
//! Usage: `umount [path]`. Only the owner of the machine may do it.

#![no_std]
#![no_main]

use userland::commands::{EXIT_USAGE, expect_at_most};
use userland::{eprintln, errno, normalize};

fn user_main(arguments: &[&str]) -> i32 {
    if expect_at_most(arguments, 1).is_err() {
        eprintln!("umount: usage: umount [path]");
        return EXIT_USAGE;
    }
    let path = arguments.first().copied().unwrap_or("/");
    let result = normalize(path).and_then(|path| userland::umount(path.as_str()));
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("umount: {}: {}", path, errno::text(error));
            1
        }
    }
}

userland::program!();
