//! `hello` prints a greeting. It shows that the kernel loads and runs a
//! program from the filesystem.

#![no_std]
#![no_main]

use userland::{print, println};

fn user_main(_arguments: &[&str]) -> i32 {
    print!("Hello from the Elvaris userland!\n");
    println!("pid {} runs as uid {}", userland::getpid(), userland::getuid());
    0
}

userland::program!();
