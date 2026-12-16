//! `kill`: stop a process.
//!
//! Usage: `kill pid`. The owner of the machine may stop any process; a user
//! may stop the processes that have its identity.

#![no_std]
#![no_main]

use userland::{eprintln, errno, parse_number};

fn user_main(arguments: &[&str]) -> i32 {
    let mut status = 0;
    let mut any = false;
    for argument in arguments {
        let pid = match parse_number(argument) {
            Some(pid) if pid > 0 => pid,
            _ => {
                eprintln!("kill: {}: not a process number", argument);
                status = 2;
                continue;
            }
        };
        any = true;
        if let Err(error) = userland::kill(pid) {
            eprintln!("kill: {}: {}", pid, errno::text(error));
            status = 1;
        }
    }
    if !any {
        eprintln!("kill: usage: kill pid...");
        return 2;
    }
    status
}

userland::program!();
