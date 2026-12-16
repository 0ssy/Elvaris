//! `mount`: mount the data disk on the root.
//!
//! Usage: `mount [path]`. The path is `/` or `data`. Only the owner of the
//! machine may do it. No file may be open on the filesystem that is
//! replaced.

#![no_std]
#![no_main]

use userland::{eprintln, errno, normalize};

fn user_main(arguments: &[&str]) -> i32 {
    let path = arguments.first().copied().unwrap_or("/");
    let result = normalize(path).and_then(|path| userland::mount(path.as_str()));
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("mount: {}: {}", path, errno::text(error));
            1
        }
    }
}

userland::program!();
