//! `init` is the first program of the machine. It starts the shell and
//! supervises it with a bounded restart policy. A clean shell exit ends the
//! interactive session; a failed shell is restarted for recovery.
//!
//! The policy is intentionally bounded. A permanently failing shell must not
//! create an infinite boot loop or consume the process/resource budget.

#![no_std]
#![no_main]

use userland::{eprintln, println};

const MAX_SHELL_RESTARTS: usize = 3;

fn user_main(_arguments: &[&str]) -> i32 {
    let mut restarts = 0;
    loop {
        println!("init: starting the shell");
        match userland::run("/bin/sh", "") {
            Ok(0) => return 0,
            Ok(code) => {
                if restarts >= MAX_SHELL_RESTARTS {
                    eprintln!("init: shell restart limit reached after status {}", code);
                    return code;
                }
                restarts += 1;
                eprintln!(
                    "init: shell ended with status {}; restarting ({}/{})",
                    code, restarts, MAX_SHELL_RESTARTS
                );
            }
            Err(error) => {
                if restarts >= MAX_SHELL_RESTARTS {
                    eprintln!(
                        "init: shell restart limit reached: {}",
                        userland::errno::text(error)
                    );
                    return 1;
                }
                restarts += 1;
                eprintln!(
                    "init: the shell could not start: {}; restarting ({}/{})",
                    userland::errno::text(error), restarts, MAX_SHELL_RESTARTS
                );
            }
        }
    }
}

userland::program!();
