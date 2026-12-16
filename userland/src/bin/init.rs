//! `init` is the first program of the machine. It starts the shell and
//! waits for it. When the shell ends, init ends with the exit code of the
//! shell, so the kernel knows that the session is over.
//!
//! The supervisor of the later phases replaces this simple start: it keeps
//! the system alive when the shell fails, offers a recovery mode, and
//! restarts programs that crash.

#![no_std]
#![no_main]

use userland::{eprintln, println};

fn user_main(_arguments: &[&str]) -> i32 {
    println!("init: starting the shell");
    match userland::run("/bin/sh", "") {
        Ok(code) => {
            if code != 0 {
                eprintln!("init: the shell ended with status {}", code);
            }
            code
        }
        Err(error) => {
            eprintln!("init: the shell could not start: {}", userland::errno::text(error));
            1
        }
    }
}

userland::program!();
